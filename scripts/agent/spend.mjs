// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
// Spend logging for the headless runner (M0-06e): measure the subscription points a run, fix or review used,
// record one JSON line per round in ../spiral-wt/_logs/spend.jsonl, and report the tiers by cost and review pass rate.
//
// A round reads the harness usage before launch and after the CLI exits (usage.mjs, forced fresh for Claude). The
// delta is only taken from a comparable pair: both readings present and the same reset time. A window that reset
// between the readings, a missing reading or a negative delta is recorded as null with a reason, never subtracted
// across a reset.
//
// Overlap: a `start` row is appended before launch and the full row after exit, sharing an `id`; rows are paired by
// that id. A start without an end counts as running until started + timeout, so an abandoned round still occupies
// its interval. A paired row is `shared` when another round on the same harness overlaps it; shared rows are
// excluded from the averages and counted separately.

export const SPEND_WINDOWS = ['five_hour', 'weekly', 'monthly'];

const DAY_MS = 86_400_000;

const isNum = (v) => typeof v === 'number' && Number.isFinite(v);
const timeOf = (row) => {
  for (const key of ['ended', 'date', 'started']) {
    const t = Date.parse(row?.[key] ?? '');
    if (Number.isFinite(t)) return t;
  }
  return 0;
};

/** Per-window delta between two usage readings: `{ [window]: { delta, reason? } }`. */
export function windowDelta(before, after) {
  const out = {};
  for (const k of SPEND_WINDOWS) {
    const b = before?.[k];
    const a = after?.[k];
    if (!b || !a || b.resetsAt == null || a.resetsAt == null) {
      out[k] = { delta: null, reason: 'missing' };
    } else if (b.resetsAt !== a.resetsAt) {
      out[k] = { delta: null, reason: 'reset' };
    } else {
      const d = a.used - b.used;
      out[k] = d < 0 ? { delta: null, reason: 'decreased' } : { delta: d };
    }
  }
  return out;
}

/** Pair `start` and end rows by id into logical rounds. A start with no end runs until started + timeout. */
export function pairSpendRows(rows) {
  const byId = new Map();
  const out = [];
  for (const r of rows ?? []) {
    if (!r || typeof r !== 'object') continue;
    const id = r.id ?? `${r.harness}:${r.started ?? r.date ?? ''}:${r.cmd ?? ''}`;
    let e = byId.get(id);
    if (!e) {
      e = { id };
      byId.set(id, e);
      out.push(e);
    }
    if (r.kind === 'start') {
      e.start = e.start ?? r;
      if (e.harness === undefined) e.harness = r.harness;
      if (e.started === undefined) e.started = r.started;
      if (e.timeout === undefined) e.timeout = r.timeout;
    } else {
      Object.assign(e, r);
      e.full = true;
    }
  }
  for (const e of out) {
    const start = Date.parse(e.started ?? e.date ?? '') || 0;
    const end = e.ended
      ? Date.parse(e.ended)
      : start + Math.max(0, Number(e.timeout ?? 0)) * 60_000;
    e.interval = { start, end: Math.max(start, end) };
    e.running = !e.ended;
  }
  return out;
}

/** Mark each logical round `shared` when another round on the same harness overlaps its interval. */
export function markShared(entries) {
  for (const e of entries ?? []) {
    e.shared = (entries ?? []).some(
      (o) =>
        o !== e &&
        o.harness === e.harness &&
        o.interval &&
        e.interval &&
        o.interval.start < e.interval.end &&
        e.interval.start < o.interval.end,
    );
  }
  return entries ?? [];
}

/** Representative delta for a row: the biggest window consumption (the binding cost). null when none is numeric. */
export function rowDelta(row) {
  const vals = SPEND_WINDOWS.map((k) => row?.delta?.[k]?.delta).filter(isNum);
  return vals.length ? Math.max(...vals) : null;
}

function median(xs) {
  if (!xs.length) return null;
  const s = [...xs].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
}

function stats(items) {
  const deltas = items.map(rowDelta).filter(isNum);
  const total = deltas.reduce((s, v) => s + v, 0);
  const lines = items.reduce((s, e) => s + (isNum(e.diff?.lines) ? e.diff.lines : 0), 0);
  return {
    n: items.length,
    avg: deltas.length ? total / deltas.length : null,
    median: median(deltas),
    per100: lines > 0 && deltas.length ? (total / lines) * 100 : null,
  };
}

/**
 * The first review of a run's or fix's pushed head, matched by `pr` + `head`; undefined when unreviewed. A review
 * that produced no verdict (`outcome: 'none'`, e.g. a CLI timeout) is not a review of the head: it does not hide a
 * later approve or changes verdict, so skipping it keeps a timed-out review from reporting the run as a failure.
 */
export function firstReviewOf(row, reviews) {
  let best;
  for (const r of reviews ?? []) {
    if (r?.cmd !== 'review') continue;
    if (r.outcome !== 'approve' && r.outcome !== 'changes') continue;
    if (String(r.pr) !== String(row?.pr) || r.head !== row?.head) continue;
    if (!best || timeOf(r) < timeOf(best)) best = r;
  }
  return best;
}

/** 'approved' | 'failed' | 'unreviewed' for a run/fix row, from the first review of its pushed head. */
export function runReviewStatus(row, reviews) {
  const first = firstReviewOf(row, reviews);
  if (!first) return 'unreviewed';
  return first.outcome === 'approve' ? 'approved' : 'failed';
}

/**
 * Group full rows by harness, model and tier. Unshared rows feed the averages and shares; shared rows are counted
 * separately and excluded. Runs/fixes report the first review of their pushed head (unreviewed is never a pass);
 * reviews report the share requesting changes.
 */
export function spendReport(rows) {
  const entries = markShared(pairSpendRows(rows));
  const full = entries.filter((e) => e.full);
  const reviews = full.filter((e) => e.cmd === 'review');
  const groups = new Map();

  for (const e of full) {
    const key = `${e.harness}\0${e.model}\0${e.tier}`;
    let g = groups.get(key);
    if (!g) {
      g = {
        harness: e.harness,
        model: e.model,
        tier: e.tier,
        runs: [],
        reviewRows: [],
        sharedRuns: 0,
        sharedReviews: 0,
        approved: 0,
        failedFirst: 0,
        unreviewed: 0,
        changes: 0,
      };
      groups.set(key, g);
    }
    if (e.cmd === 'review') {
      if (e.shared) g.sharedReviews++;
      else {
        g.reviewRows.push(e);
        if (e.outcome === 'changes') g.changes++;
      }
    } else if (e.cmd === 'run' || e.cmd === 'fix') {
      if (e.shared) g.sharedRuns++;
      else {
        g.runs.push(e);
        const status = runReviewStatus(e, reviews);
        if (status === 'approved') g.approved++;
        else if (status === 'failed') g.failedFirst++;
        else g.unreviewed++;
      }
    }
  }

  const out = [...groups.values()].map((g) => {
    const runStats = stats(g.runs);
    const reviewStats = stats(g.reviewRows);
    const reviewed = g.approved + g.failedFirst;
    return {
      harness: g.harness,
      model: g.model,
      tier: g.tier,
      runN: runStats.n,
      runAvg: runStats.avg,
      runMedian: runStats.median,
      runPer100: runStats.per100,
      reviewN: reviewStats.n,
      reviewAvg: reviewStats.avg,
      reviewMedian: reviewStats.median,
      reviewPer100: reviewStats.per100,
      approved: g.approved,
      failedFirst: g.failedFirst,
      unreviewed: g.unreviewed,
      reviewed,
      approvedShare: reviewed ? g.approved / reviewed : null,
      changes: g.changes,
      reviewChangeShare: reviewStats.n ? g.changes / reviewStats.n : null,
      sharedRuns: g.sharedRuns,
      sharedReviews: g.sharedReviews,
    };
  });
  out.sort((a, b) =>
    `${a.harness}/${a.model}/${a.tier}`.localeCompare(`${b.harness}/${b.model}/${b.tier}`),
  );
  return { entries, groups: out };
}

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const fmtDate = (ms) => {
  const d = new Date(ms);
  return `${d.getUTCDate()} ${MONTHS[d.getUTCMonth()]}`;
};
const fmt = (v) => (isNum(v) ? Number(v.toFixed(2)).toString() : '-');

/** One-line `Spend:` summary for a PR body (run/fix) or a review comment (review). */
export function spendLine(row) {
  const label = { five_hour: '5h', weekly: 'week', monthly: 'month' };
  const delta = SPEND_WINDOWS.map((k) => {
    const w = row?.delta?.[k];
    if (!w) return `${label[k]} ?`;
    return w.delta == null ? `${label[k]} null(${w.reason})` : `${label[k]} +${w.delta}`;
  }).join(' · ');
  const files = row?.diff ? `${row.diff.files} files ${row.diff.lines} lines` : 'diff ?';
  return `Spend: ${row?.harness ?? '?'}/${row?.model ?? '?'} (${row?.tier ?? '?'}) ${row?.minutes ?? '?'} min · ${delta} · ${files} · ${row?.cmd ?? '?'} ${row?.outcome ?? '?'}${row?.shared ? ' · shared' : ''}`;
}

const pad = (s, n) =>
  String(s ?? '')
    .padEnd(n)
    .slice(0, n);

/** Render the spend report as plain-text tables (runs/fixes, then reviews), shared rows counted separately. */
export function renderSpendReport(report) {
  const lines = [];
  const runs = report.groups.filter((g) => g.runN || g.sharedRuns);
  const revs = report.groups.filter((g) => g.reviewN || g.sharedReviews);

  lines.push('Runs and fixes (shared rows excluded from averages)');
  lines.push(
    `${pad('harness', 12)} ${pad('model', 30)} ${pad('tier', 9)} ${pad('n', 4)} ${pad('avgΔ', 7)} ${pad('medianΔ', 8)} ${pad('Δ/100ln', 8)} ${pad('1st review', 20)} shared`,
  );
  for (const g of runs) {
    const first =
      g.reviewed || g.unreviewed ? `${g.approved}/${g.reviewed} (${g.unreviewed} unreviewed)` : '-';
    lines.push(
      `${pad(g.harness, 12)} ${pad(g.model, 30)} ${pad(g.tier, 9)} ${pad(g.runN, 4)} ${pad(fmt(g.runAvg), 7)} ${pad(fmt(g.runMedian), 8)} ${pad(fmt(g.runPer100), 8)} ${pad(first, 20)} ${g.sharedRuns}`,
    );
  }
  if (!runs.length) lines.push('(none)');

  lines.push('');
  lines.push('Reviews (shared rows excluded from averages)');
  lines.push(
    `${pad('harness', 12)} ${pad('model', 30)} ${pad('tier', 9)} ${pad('n', 4)} ${pad('avgΔ', 7)} ${pad('medianΔ', 8)} ${pad('Δ/100ln', 8)} ${pad('changes', 14)} shared`,
  );
  for (const g of revs) {
    const changes = g.reviewN
      ? `${g.changes}/${g.reviewN} (${fmt(g.reviewChangeShare * 100)}%)`
      : '-';
    lines.push(
      `${pad(g.harness, 12)} ${pad(g.model, 30)} ${pad(g.tier, 9)} ${pad(g.reviewN, 4)} ${pad(fmt(g.reviewAvg), 7)} ${pad(fmt(g.reviewMedian), 8)} ${pad(fmt(g.reviewPer100), 8)} ${pad(changes, 14)} ${g.sharedReviews}`,
    );
  }
  if (!revs.length) lines.push('(none)');
  return lines.join('\n');
}

/** Git `--numstat` output -> { files, lines } (binary '-' rows count as a file, zero lines). */
export function numstatDiff(text) {
  let files = 0;
  let lines = 0;
  for (const raw of String(text ?? '').split(/\r?\n/)) {
    const m = /^(-|\d+)\t(-|\d+)\t/.exec(raw);
    if (!m) continue;
    files++;
    if (m[1] !== '-') lines += Number(m[1]);
    if (m[2] !== '-') lines += Number(m[2]);
  }
  return { files, lines };
}

// Exported for tests and for callers that build month windows themselves.
export { DAY_MS, fmtDate, median, timeOf };
