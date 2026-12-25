// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
// Subscription usage for the headless runner: read how much of each subscription's rolling windows is used,
// and pick the agent with the most headroom so no single subscription is drained (agents/toolchain.toml [budget]).
//
// Sources (all read-only; keys never leave this machine except to their own provider):
//   claude-code  `claude -p` stream-json emits a rate_limit_event with five_hour / seven_day utilization. One tiny
//                Haiku probe, cached for CACHE_MIN minutes in ~/.ll-agent/usage.json (shared with Last Light: same
//                subscriptions, so one probe serves both repos).
//   codex-cli    ~/.codex/sessions/**/*.jsonl events carry rate_limits (primary = 5 h, secondary = weekly). Free; the
//                Codex desktop app writes the same logs, so the owner's own use counts.
//   opencode     GET https://opencode.ai/inference/go/v1/usage with the Go key from opencode's auth.json in the default data dir.
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';

const CACHE_MIN = 10;
const CACHE = join(homedir(), '.ll-agent', 'usage.json');
const DAY_MS = 86_400_000;
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** A window whose reset time has passed is empty again. */
const win = (used, resetsAt, now) => ({ used: resetsAt && resetsAt <= now ? 0 : used, resetsAt });

/** A monthly window's start and length in days: from the previous reset when known, else one calendar month. */
export function monthWindow(resetsAt, prevResetsAt) {
  const reset = Number(resetsAt);
  let start;
  if (Number.isFinite(prevResetsAt) && prevResetsAt < reset) start = Number(prevResetsAt);
  else {
    const r = new Date(reset);
    const y = r.getUTCFullYear();
    const m = r.getUTCMonth();
    // One calendar month back, clamped to the previous month's length: a 31st reset must not overflow into March.
    const prevLastDay = new Date(Date.UTC(y, m, 0)).getUTCDate();
    start = Date.UTC(y, m - 1, Math.min(r.getUTCDate(), prevLastDay));
  }
  return { start, days: Math.max(1, Math.round((reset - start) / DAY_MS)) };
}

/** Allowed use of a monthly window: paced by completed days plus `pace_float_days`, or the flat cap when untimed/off. */
export function monthlyAllowance(h, usage, now = Date.now()) {
  const cap = h?.budget_monthly;
  const w = usage?.monthly;
  if (cap === undefined) return undefined;
  if (!h?.pace_monthly || !w?.resetsAt) return cap;
  const { start, days } = monthWindow(w.resetsAt, w.prevResetsAt);
  const elapsed = Math.max(0, Math.min(days, Math.floor((now - start) / DAY_MS)));
  const pace = Number(h.pace_float_days ?? 2);
  return cap * Math.min(1, (elapsed + pace) / days);
}

/** The two dates in the paced-month summary: use falls under the allowance, and a light run/review fits. */
export function monthlyDates(h, usage, need = 5) {
  const cap = h?.budget_monthly;
  const w = usage?.monthly;
  if (cap === undefined || !w?.resetsAt) return undefined;
  const { start, days } = monthWindow(w.resetsAt, w.prevResetsAt);
  const pace = Number(h.pace_float_days ?? 2);
  const at = (target) =>
    Math.min(w.resetsAt, start + Math.max(0, Math.ceil((target / cap) * days - pace)) * DAY_MS);
  return { under: at(w.used), dispatch: at(w.used + need) };
}

/** Codex: the last `rate_limits` object in a session-log line (JSONL event). */
export function parseCodexRateLimits(line, now = Date.now()) {
  const find = (o) => {
    if (!o || typeof o !== 'object') return undefined;
    if (o.rate_limits?.primary) return o.rate_limits;
    for (const v of Object.values(o)) {
      const r = find(v);
      if (r) return r;
    }
    return undefined;
  };
  let rl;
  try {
    rl = find(JSON.parse(line));
  } catch {
    return undefined;
  }
  if (!rl) return undefined;
  const w = (x) => x && win(x.used_percent, x.resets_at * 1000, now);
  return { five_hour: w(rl.primary), weekly: w(rl.secondary), plan: rl.plan_type };
}

/** Claude: the rate_limit_event in `claude -p --output-format stream-json --verbose` output. */
export function parseClaudeRateEvent(text, now = Date.now()) {
  for (const line of text.split(/\r?\n/).reverse()) {
    if (!line.includes('"rate_limit_event"')) continue;
    try {
      const w = JSON.parse(line).rate_limit_info?.unifiedWindows;
      if (!w) continue;
      const f = (x) => x && win(Math.round(x.utilization * 100), x.resetsAt * 1000, now);
      return { five_hour: f(w.five_hour), weekly: f(w.seven_day) };
    } catch {
      /* not JSON */
    }
  }
  return undefined;
}

/** OpenCode Go: {usage: {rolling, weekly, monthly: {status, percent, resetsAt}}}. */
export function parseGoUsage(json, now = Date.now()) {
  const u = json?.usage;
  if (!u?.rolling) return undefined;
  const f = (x) =>
    x && win(x.status === 'rate-limited' ? 100 : x.percent, Date.parse(x.resetsAt), now);
  return { five_hour: f(u.rolling), weekly: f(u.weekly), monthly: f(u.monthly) };
}

/** The agy usage group a model slug draws on: Claude slugs have their own quota, everything else is Gemini's. */
export const agyGroupFor = (model) =>
  String(model ?? '').startsWith('claude-') ? 'Claude and GPT models' : 'Gemini Models';

/**
 * Antigravity CLI: `agy usage --json` -> command.data.groups[].buckets[] of {window: '5h'|'weekly',
 * remaining_fraction, reset_time}. Groups have separate quotas, so only the model's group counts.
 */
export function parseAgyUsage(json, group, now = Date.now()) {
  const buckets = json?.command?.data?.groups?.find((g) => g.name === group)?.buckets;
  if (!Array.isArray(buckets)) return undefined;
  const f = (window) => {
    const b = buckets.find((x) => x.window === window);
    if (!b || typeof b.remaining_fraction !== 'number') return undefined;
    const used = Math.round((1 - b.remaining_fraction) * 1000) / 10;
    return win(used, b.reset_time ? Date.parse(b.reset_time) : undefined, now);
  };
  const usage = { five_hour: f('5h'), weekly: f('weekly') };
  return usage.five_hour || usage.weekly ? usage : undefined;
}

/**
 * Headroom = the smallest gap, over all windows, between the harness's allowed use and current use.
 * Caps (budget_five_hour / budget_weekly / budget_monthly, percent) leave the rest of each window to the owner;
 * a paced monthly window allows only its day-scaled share (see monthlyAllowance).
 */
export function headroom(usage, h, now = Date.now()) {
  if (!usage) return undefined;
  const caps = {
    five_hour: h.budget_five_hour,
    weekly: h.budget_weekly,
    monthly: monthlyAllowance(h, usage, now),
  };
  const gaps = Object.entries(caps)
    .filter(([k, cap]) => cap !== undefined && usage[k])
    .map(([k, cap]) => cap - usage[k].used);
  return gaps.length ? Math.min(...gaps) : undefined;
}

/**
 * Pick from candidates [{name, headroom}]: only those with headroom >= need; the most headroom wins, and
 * among those within `near` points of the best, the earliest in `prefer` (cheapest subscription first).
 */
export function choose(cands, need, prefer = [], near = 10) {
  const ok = cands.filter((c) => c.headroom !== undefined && c.headroom >= need);
  if (!ok.length) return undefined;
  const best = Math.max(...ok.map((c) => c.headroom));
  const rank = (n) => (prefer.includes(n) ? prefer.indexOf(n) : prefer.length);
  return ok.filter((c) => c.headroom >= best - near).sort((a, b) => rank(a.name) - rank(b.name))[0];
}

function cache(name, value) {
  let all = {};
  try {
    all = JSON.parse(readFileSync(CACHE, 'utf8'));
  } catch {
    /* no cache yet */
  }
  if (value === undefined) {
    const c = all[name];
    return c && Date.now() - c.at < CACHE_MIN * 60_000 ? c.usage : undefined;
  }
  mkdirSync(join(homedir(), '.ll-agent'), { recursive: true });
  all[name] = { at: Date.now(), usage: value };
  writeFileSync(CACHE, JSON.stringify(all, null, 2));
  return value;
}

function newestFiles(dir, n) {
  const out = [];
  const walk = (d) => {
    for (const e of readdirSync(d, { withFileTypes: true })) {
      const p = join(d, e.name);
      if (e.isDirectory()) walk(p);
      else if (e.name.endsWith('.jsonl')) out.push([statSync(p).mtimeMs, p]);
    }
  };
  if (existsSync(dir)) walk(dir);
  return out
    .sort((a, b) => b[0] - a[0])
    .slice(0, n)
    .map(([, p]) => p);
}

function readCodex() {
  for (const f of newestFiles(join(homedir(), '.codex', 'sessions'), 30)) {
    const lines = readFileSync(f, 'utf8').split('\n').reverse();
    for (const l of lines) {
      if (!l.includes('"rate_limits"')) continue;
      const u = parseCodexRateLimits(l);
      if (u) return u;
    }
  }
  return undefined;
}

function readClaude(env, isWin, fresh = false) {
  if (!fresh) {
    const hit = cache('claude-code');
    if (hit) return hit;
  }
  const args = ['-p', 'ok', '--model', 'claude-haiku-5-5']; // one word: survives cmd.exe
  args.push('--output-format', 'stream-json', '--verbose');
  const r = spawnSync('claude', args, {
    cwd: tmpdir(),
    env,
    encoding: 'utf8',
    shell: isWin,
    timeout: 120_000,
  });
  const u = parseClaudeRateEvent(`${r.stdout ?? ''}`);
  return u ? cache('claude-code', u) : undefined;
}

/** Antigravity usage: a local, free call (no model turn), so it needs no cache. */
function readAgy(h, env, isWin) {
  const r = spawnSync('agy', ['usage', '--json'], {
    cwd: tmpdir(),
    env: { ...env, ...(h.env ?? {}) },
    encoding: 'utf8',
    shell: isWin,
    timeout: 30_000,
  });
  try {
    return parseAgyUsage(JSON.parse(r.stdout ?? ''), agyGroupFor(h.model));
  } catch {
    return undefined;
  }
}

async function readGo(h) {
  const dataHome = (h.env ?? {}).XDG_DATA_HOME ?? join(homedir(), '.local', 'share');
  let key;
  try {
    key = JSON.parse(readFileSync(join(dataHome, 'opencode', 'auth.json'), 'utf8'))['opencode-go']
      ?.key;
  } catch {
    key = undefined;
  }
  // Spiral adaptation: the owner's Mac may carry the Go key in the environment instead of the CLI
  // auth file (desktop-app sessions inject OPENCODE_API_KEY); env-sourced keys are a supported
  // opencode auth source, so fall back to them before giving up.
  if (!key) { const srcEnv = { ...process.env, ...(h.env ?? {}) }; key = srcEnv.OPENCODE_GO_API_KEY ?? srcEnv.OPENCODE_API_KEY; }
  if (!key) return undefined;
  try {
    const r = await fetch('https://opencode.ai/inference/go/v1/usage', {
      headers: { Authorization: `Bearer ${key}` },
      signal: AbortSignal.timeout(15_000),
    });
    return r.ok ? parseGoUsage(await r.json()) : undefined;
  } catch {
    return undefined;
  }
}

/** True when every configured opencode model is an OpenRouter slug: pay-as-you-go, no subscription
 * windows to read. The owner directed (2026-12-25) that OpenRouter count as unlimited for auto-routing,
 * so these harnesses report synthetic zero usage and full-cap headroom instead of unknown. */
function openRouterOnly(h) {
  const models = Object.entries(h)
    .filter(([k]) => k === 'model' || k.startsWith('model_'))
    .map(([, v]) => v)
    .filter(Boolean);
  return models.length > 0 && models.every((m) => String(m).startsWith('openrouter/'));
}

/** Usage for one harness (h from agent.mjs harness()), or undefined if it can't be read. `fresh` skips the cache
 * (the spend logger needs both readings from the same round, not a 10-minute-old probe). */
export async function readUsage(h, { env, isWin } = {}, { fresh = false } = {}) {
  if (h.name === 'codex-cli') return readCodex();
  if (h.name === 'claude-code') return readClaude({ ...env, ...(h.env ?? {}) }, isWin, fresh);
  if (h.name === 'opencode') {
    if (openRouterOnly(h)) {
      const zero = win(0, undefined, Date.now());
      return { five_hour: zero, weekly: zero, monthly: zero };
    }
    return readGo(h);
  }
  if (h.name === 'antigravity-cli') return readAgy(h, env, isWin);
  return undefined;
}

const fmtDay = (ms) => {
  const d = new Date(ms);
  return `${d.getUTCDate()} ${MONTHS[d.getUTCMonth()]}`;
};

/** One-line summary: `5h 78% (cap 60, resets 16:30) · week 46% (cap 80)`; reset times shown for windows at or over
 * cap. A paced monthly window shows `month 24% (paced 8.2 of cap 85; under pace 11 Dec; light run from 13 Dec)`. */
export function summary(usage, h, { now = Date.now(), need = 5 } = {}) {
  if (h?.name === 'opencode' && openRouterOnly(h)) return 'OpenRouter unlimited (pay-as-you-go)';
  if (!usage) return 'usage unknown';
  const parts = [
    ['5h', 'five_hour', h.budget_five_hour],
    ['week', 'weekly', h.budget_weekly],
    ['month', 'monthly', h.budget_monthly],
  ]
    .filter(([, k]) => usage[k])
    .map(([l, k, cap]) => {
      const w = usage[k];
      if (k === 'monthly' && h.pace_monthly && cap !== undefined && w.resetsAt) {
        const allowed = monthlyAllowance(h, usage, now);
        const dates = monthlyDates(h, usage, need);
        return `month ${w.used}% (paced ${allowed.toFixed(1)} of cap ${cap}; under pace ${fmtDay(dates.under)}; light run from ${fmtDay(dates.dispatch)})`;
      }
      const over = cap !== undefined && w.used >= cap && w.resetsAt;
      const at = over
        ? `, resets ${new Date(w.resetsAt).toLocaleString('en-AU', { weekday: 'short', hour: '2-digit', minute: '2-digit' })}`
        : '';
      return `${l} ${w.used}%${cap !== undefined ? ` (cap ${cap}${at})` : ''}`;
    });
  return parts.join(' · ');
}
