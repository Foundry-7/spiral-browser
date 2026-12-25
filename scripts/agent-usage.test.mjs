// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  choose,
  headroom,
  monthlyAllowance,
  monthWindow,
  parseClaudeRateEvent,
  parseCodexRateLimits,
  parseGoUsage,
  readUsage,
  summary,
} from './agent/usage.mjs';

const NOW = Date.parse('2026-12-05T04:00:00Z');
const later = Math.floor(NOW / 1000) + 3600;
const earlier = Math.floor(NOW / 1000) - 3600;

describe('usage parsers', () => {
  it('reads Codex rate_limits from a session-log event (primary = 5 h, secondary = weekly)', () => {
    const line = JSON.stringify({
      type: 'event_msg',
      payload: {
        type: 'token_count',
        rate_limits: {
          primary: { used_percent: 78, window_minutes: 300, resets_at: later },
          secondary: { used_percent: 61, window_minutes: 10080, resets_at: later },
          plan_type: 'plus',
        },
      },
    });
    assert.partialDeepStrictEqual(parseCodexRateLimits(line, NOW), {
      five_hour: { used: 78 },
      weekly: { used: 61 },
      plan: 'plus',
    });
  });

  it('treats a window whose reset time has passed as empty', () => {
    const line = JSON.stringify({
      rate_limits: { primary: { used_percent: 90, resets_at: earlier } },
    });
    assert.equal(parseCodexRateLimits(line, NOW).five_hour.used, 0);
  });

  it('reads the Claude rate_limit_event (utilization 0..1)', () => {
    const out = [
      '{"type":"system"}',
      JSON.stringify({
        type: 'rate_limit_event',
        rate_limit_info: {
          unifiedWindows: {
            five_hour: { utilization: 0.39, resetsAt: later },
            seven_day: { utilization: 0.46, resetsAt: later },
          },
        },
      }),
    ].join('\n');
    assert.partialDeepStrictEqual(parseClaudeRateEvent(out, NOW), {
      five_hour: { used: 39 },
      weekly: { used: 46 },
    });
  });

  it('reads OpenCode Go usage; rate-limited counts as full', () => {
    const r = parseGoUsage(
      {
        usage: {
          rolling: { status: 'rate-limited', percent: 40, resetsAt: '2026-12-05T06:00:00Z' },
          weekly: { status: 'ok', percent: 12, resetsAt: '2026-12-07T00:00:00Z' },
          monthly: { status: 'ok', percent: 3, resetsAt: '2027-01-04T00:00:00Z' },
        },
      },
      NOW,
    );
    assert.deepEqual([r.five_hour.used, r.weekly.used, r.monthly.used], [100, 12, 3]);
  });

  it('returns undefined for unrelated input', () => {
    assert.equal(parseCodexRateLimits('not json'), undefined);
    assert.equal(parseClaudeRateEvent('{"type":"result"}'), undefined);
    assert.equal(parseGoUsage({}), undefined);
  });
});

describe('budget', () => {
  const h = { budget_five_hour: 60, budget_weekly: 70 };
  it('headroom is the smallest gap between cap and use over all windows', () => {
    assert.equal(headroom({ five_hour: { used: 43 }, weekly: { used: 46 } }, h), 17);
    assert.equal(headroom({ five_hour: { used: 78 }, weekly: { used: 61 } }, h), -18);
    assert.equal(headroom(undefined, h), undefined);
  });

  it('picks the most headroom, cheapest first among near ties, never an over-budget or unknown one', () => {
    const prefer = ['opencode', 'codex-cli', 'claude-code'];
    const c = (name, headroom) => ({ name, headroom });
    assert.equal(
      choose([c('claude-code', 17), c('codex-cli', -18), c('opencode', 80)], 10, prefer).name,
      'opencode',
    );
    assert.equal(
      choose([c('claude-code', 50), c('codex-cli', 45), c('opencode', 20)], 10, prefer, 10).name,
      'codex-cli',
    );
    assert.equal(choose([c('claude-code', 4), c('opencode', undefined)], 5, prefer), undefined);
  });

  it('an all-OpenRouter opencode harness reads as unlimited: defined usage, full-cap headroom, honest summary', async () => {
    const h = {
      name: 'opencode',
      budget_five_hour: 80,
      budget_weekly: 90,
      budget_monthly: 85,
      model_light: 'openrouter/~deepseek/deepseek-flash-latest',
      model_standard: 'openrouter/meta/muse-ember-1.1',
      model_review: 'openrouter/meta/muse-ember-1.1',
    };
    const u = await readUsage(h);
    assert.ok(u, 'synthetic usage is defined, so auto-routing can pick opencode');
    assert.equal(headroom(u, h), 80);
    assert.match(summary(u, h), /OpenRouter unlimited/);
    // And auto-pick prefers it over a subscription harness with less headroom.
    const picked = choose(
      [
        { name: 'antigravity-cli', headroom: 53 },
        { name: 'opencode', headroom: headroom(u, h) },
      ],
      10,
      ['opencode', 'antigravity-cli'],
      15,
    );
    assert.equal(picked.name, 'opencode');
    // A mixed config (a Go model hiding in model_review_docs or model_review_critical) is NOT
    // unlimited: the predicate must scan every model_* field, not just the common five.
    for (const field of ['model_review_docs', 'model_review_critical']) {
      const mixed = { ...h, [field]: 'opencode-go/deepseek-v4.1-flash' };
      assert.equal(summary(undefined, mixed), 'usage unknown');
    }
    assert.match(summary(u, { ...h, model_review_docs: 'openrouter/~deepseek/deepseek-flash-latest' }), /unlimited/);
  });

  it('summary shows each window against its cap and the reset time when over', () => {
    const s = summary(
      { five_hour: { used: 78, resetsAt: NOW }, weekly: { used: 46, resetsAt: NOW } },
      h,
    );
    assert.match(s, /^5h 78% \(cap 60, resets .+\) · week 46% \(cap 70\)$/);
  });
});

describe('paced monthly window (OpenCode Go)', () => {
  const RESET = Date.parse('2027-01-04T00:00:00Z'); // the real Go reset, one day into the month on 5 Dec
  const at = (iso) => Date.parse(iso);
  const h = {
    budget_five_hour: 80,
    budget_weekly: 80,
    budget_monthly: 85,
    pace_monthly: true,
    pace_float_days: 2,
  };
  const usage = (used, resetsAt = RESET) => ({ monthly: { used, resetsAt } });

  it('derives a 31-day window from the calendar month and allows pace_float_days on the first day', () => {
    assert.deepEqual(monthWindow(RESET), { start: Date.UTC(2026, 11, 4), days: 31 });
    assert.ok(
      Math.abs(monthlyAllowance(h, usage(24), at('2026-12-04T12:00:00Z')) - (85 * 2) / 31) < 0.005,
    );
  });

  it('clamps a month-end reset to the previous month length instead of overflowing', () => {
    assert.deepEqual(monthWindow(Date.parse('2027-03-31T00:00:00Z')), {
      start: Date.UTC(2027, 1, 28),
      days: 31,
    });
  });

  it('grows with completed days mid-window', () => {
    assert.ok(
      Math.abs(monthlyAllowance(h, usage(24), at('2026-12-19T00:00:00Z')) - (85 * 17) / 31) < 0.005,
    );
  });

  it('reaches the full cap on the last day', () => {
    assert.equal(monthlyAllowance(h, usage(24), at('2027-01-03T12:00:00Z')), 85);
  });

  it('falls back to the flat cap with no resetsAt or when pacing is off', () => {
    assert.equal(monthlyAllowance(h, { monthly: { used: 24 } }, NOW), 85);
    assert.equal(monthlyAllowance({ ...h, pace_monthly: false }, usage(24), NOW), 85);
  });

  it('headroom uses the paced allowance, so the monthly window can bind first', () => {
    const u = {
      five_hour: { used: 10 },
      weekly: { used: 20 },
      monthly: { used: 24, resetsAt: RESET },
    };
    assert.ok(Math.abs(headroom(u, h, at('2026-12-04T12:00:00Z')) - ((85 * 2) / 31 - 24)) < 0.005);
  });

  it('summary shows the paced allowance and both dates in the required form', () => {
    const s = summary(usage(24), h, { now: at('2026-12-05T00:00:00Z'), need: 5 });
    assert.match(
      s,
      /^month 24% \(paced 8\.2 of cap 85; under pace 11 Dec; light run from \d+ Dec\)$/,
    );
  });
});
