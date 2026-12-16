// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  firstReviewOf,
  markShared,
  numstatDiff,
  pairSpendRows,
  runReviewStatus,
  spendLine,
  spendReport,
  windowDelta,
} from './agent/spend.mjs';

const RESET_5H = Date.parse('2026-12-05T12:00:00Z');
const RESET_WEEK = Date.parse('2026-12-10T00:00:00Z');
const RESET_MONTH = Date.parse('2027-01-04T00:00:00Z');

const reading = (five, week, month, resets = [RESET_5H, RESET_WEEK, RESET_MONTH]) => ({
  five_hour: { used: five, resetsAt: resets[0] },
  weekly: { used: week, resetsAt: resets[1] },
  monthly: { used: month, resetsAt: resets[2] },
});

describe('windowDelta', () => {
  it('subtracts a normal pair, per window, in points of percent', () => {
    const d = windowDelta(reading(30, 40, 10), reading(32, 41, 12));
    assert.deepEqual(d.five_hour, { delta: 2 });
    assert.deepEqual(d.weekly, { delta: 1 });
    assert.deepEqual(d.monthly, { delta: 2 });
  });

  it('never subtracts across a reset: a changed resetsAt is null with reason reset', () => {
    const after = {
      ...reading(5, 5, 5),
      weekly: { used: 5, resetsAt: RESET_WEEK + 7 * 86_400_000 },
    };
    assert.deepEqual(windowDelta(reading(30, 40, 10), after).weekly, {
      delta: null,
      reason: 'reset',
    });
  });

  it('records a missing reading for that window', () => {
    const before = reading(30, 40, 10);
    delete before.weekly;
    const after = reading(32, 41, 12);
    after.monthly = undefined;
    const d = windowDelta(before, after);
    assert.deepEqual(d.weekly, { delta: null, reason: 'missing' });
    assert.deepEqual(d.monthly, { delta: null, reason: 'missing' });
  });

  it('records a negative delta on the same window as a decrease, not a subtraction', () => {
    assert.deepEqual(windowDelta(reading(30, 40, 10), reading(28, 40, 10)).five_hour, {
      delta: null,
      reason: 'decreased',
    });
  });
});

describe('overlap and pairing', () => {
  const start = (id, at, timeout = 30) => ({
    kind: 'start',
    id,
    harness: 'opencode',
    started: at,
    timeout,
  });
  const end = (id, at, stopped, extra = {}) => ({
    kind: 'end',
    id,
    harness: 'opencode',
    cmd: 'run',
    started: at,
    ended: stopped,
    ...extra,
  });

  it('marks two overlapping rounds on one harness both shared, and back-to-back rounds not shared', () => {
    const overlapping = markShared(
      pairSpendRows([
        start('1', '2026-12-05T10:00:00Z'),
        end('1', '2026-12-05T10:00:00Z', '2026-12-05T10:20:00Z'),
        start('2', '2026-12-05T10:15:00Z'),
        end('2', '2026-12-05T10:15:00Z', '2026-12-05T10:35:00Z'),
      ]),
    );
    assert.deepEqual(
      overlapping.map((e) => e.shared),
      [true, true],
    );

    const backToBack = markShared(
      pairSpendRows([
        start('1', '2026-12-05T10:00:00Z'),
        end('1', '2026-12-05T10:00:00Z', '2026-12-05T10:20:00Z'),
        start('2', '2026-12-05T10:20:00Z'),
        end('2', '2026-12-05T10:20:00Z', '2026-12-05T10:40:00Z'),
      ]),
    );
    assert.deepEqual(
      backToBack.map((e) => e.shared),
      [false, false],
    );
  });

  it('a start with no end occupies its interval until started + timeout', () => {
    const marked = markShared(
      pairSpendRows([
        start('1', '2026-12-05T10:00:00Z'),
        end('1', '2026-12-05T10:00:00Z', '2026-12-05T10:20:00Z'),
        start('2', '2026-12-05T10:30:00Z', 30), // still running: 10:30-11:00
      ]),
    );
    assert.equal(marked.find((e) => e.id === '2').running, true);
    assert.deepEqual(marked.find((e) => e.id === '2').interval, {
      start: Date.parse('2026-12-05T10:30:00Z'),
      end: Date.parse('2026-12-05T11:00:00Z'),
    });
  });
});

const review = (id, head, outcome, at) => ({
  kind: 'end',
  id,
  date: at,
  ended: at,
  cmd: 'review',
  pr: 7,
  head,
  harness: 'opencode',
  model: 'glm-5.3',
  tier: 'review',
  outcome,
  delta: { five_hour: { delta: 1 } },
  diff: { files: 1, lines: 20 },
});
const change = (id, head, model, at) => ({
  kind: 'end',
  id,
  date: at,
  ended: at,
  cmd: id.startsWith('fix') ? 'fix' : 'run',
  pr: 7,
  head,
  harness: 'opencode',
  model,
  tier: 'standard',
  outcome: 'done/pass',
  delta: { five_hour: { delta: 2 } },
  diff: { files: 2, lines: 100 },
});

describe('spend report', () => {
  const reviews = [
    review('r1', 'A', 'changes', '2026-12-05T10:30:00Z'),
    review('r2', 'B', 'approve', '2026-12-05T12:30:00Z'),
  ];
  const run = change('run1', 'A', 'model-a', '2026-12-05T10:10:00Z');
  const fix = change('fix1', 'B', 'model-b', '2026-12-05T12:10:00Z');

  it('matches the first review of a pushed head by pr + head: the run failed its first review, the fix passed', () => {
    assert.equal(firstReviewOf(run, reviews).id, 'r1');
    assert.equal(runReviewStatus(run, reviews), 'failed');
    assert.equal(runReviewStatus(fix, reviews), 'approved');
    assert.equal(runReviewStatus({ ...run, head: 'C' }, reviews), 'unreviewed');
  });

  it('ignores a review with no verdict: a later approval on the same head counts, none alone is unreviewed', () => {
    const none = review('r0', 'A', 'none', '2026-12-05T09:30:00Z');
    const approve = review('r3', 'A', 'approve', '2026-12-05T10:30:00Z');
    assert.equal(firstReviewOf(run, [none, approve]).id, 'r3');
    assert.equal(runReviewStatus(run, [none, approve]), 'approved');
    assert.equal(runReviewStatus(run, [none]), 'unreviewed');
  });

  it('groups by harness, model and tier, counting unreviewed runs separately from passes', () => {
    const report = spendReport([run, fix, ...reviews]);
    const a = report.groups.find((g) => g.model === 'model-a');
    assert.deepEqual([a.runN, a.approved, a.failedFirst, a.unreviewed], [1, 0, 1, 0]);
    const b = report.groups.find((g) => g.model === 'model-b');
    assert.deepEqual([b.runN, b.approved, b.failedFirst, b.unreviewed], [1, 1, 0, 0]);
    const r = report.groups.find((g) => g.tier === 'review');
    assert.deepEqual([r.reviewN, r.changes, r.reviewChangeShare], [2, 1, 0.5]);
    const unreviewed = spendReport([{ ...run, id: 'run2', head: 'C' }]).groups.find(
      (g) => g.model === 'model-a',
    );
    assert.deepEqual([unreviewed.unreviewed, unreviewed.approvedShare], [1, null]);
  });

  it('excludes shared rows from the averages and counts them separately', () => {
    const rows = [
      change('one', 'A', 'm', '2026-12-05T10:00:00Z'),
      { ...change('two', 'A', 'm', '2026-12-05T10:05:00Z'), delta: { five_hour: { delta: 50 } } },
      { ...change('three', 'A', 'm', '2026-12-05T11:00:00Z'), delta: { five_hour: { delta: 4 } } },
    ];
    // one and two overlap (share the harness/model/tier and their times intersect); three is alone.
    rows[0].started = '2026-12-05T10:00:00Z';
    rows[0].ended = '2026-12-05T10:10:00Z';
    rows[1].started = '2026-12-05T10:05:00Z';
    rows[1].ended = '2026-12-05T10:15:00Z';
    rows[2].started = '2026-12-05T11:00:00Z';
    rows[2].ended = '2026-12-05T11:10:00Z';
    const g = spendReport(rows).groups.find((x) => x.model === 'm');
    assert.deepEqual([g.runN, g.runAvg, g.runMedian, g.sharedRuns], [1, 4, 4, 2]);
  });

  it('renders a one-line Spend: summary with a null reason', () => {
    const line = spendLine({
      harness: 'opencode',
      model: 'glm-5.3',
      tier: 'standard',
      minutes: 12.5,
      delta: { five_hour: { delta: 2 }, weekly: { delta: null, reason: 'reset' } },
      diff: { files: 3, lines: 40 },
      cmd: 'run',
      outcome: 'done/pass',
    });
    assert.match(
      line,
      /^Spend: opencode\/glm-5\.3 \(standard\) 12\.5 min · 5h \+2 · week null\(reset\)/,
    );
  });
});

describe('numstatDiff', () => {
  it('counts changed files and added plus removed lines, treating binary rows as files', () => {
    assert.deepEqual(numstatDiff('10\t2\tsrc/a.ts\n-\t-\timg.png\n3\t0\tb.ts\n'), {
      files: 3,
      lines: 15,
    });
  });
});
