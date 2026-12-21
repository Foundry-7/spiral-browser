// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
// `agent.mjs ship <pr>`: merge a reviewed headless-runner PR under Spiral's merge gates (AGENTS.md
// section 4), so any orchestrator (any vendor) applies the same rules. It never reviews or fixes; run
// `review` / `fix` first. Ported via Miton from Last Light's ship.mjs without its design/ sign-off gate.
//
// Rules (AGENTS.md section 4):
// - the review/cross-vendor status on the head must be success;
// - a task/<id> PR's task file on the head must say `status: done`;
// - a draft PR is not merged: draft means the runner's verification has not passed on this head;
// - a PR that conflicts with main is not merged;
// - the owner's `owner:approved` label must be on the PR (design audit 2026-12-21, P1): review and CI
//   prove the change, the owner owns the merge. owner-approval-reset.yml removes the label on every push,
//   so it always approves the current head. Agents never apply this label (AGENTS.md section 4);
//   OWNER_LABEL is exported so tooling and tests can check that;
// - when the branch is behind main it is updated from main, and then it needs a fresh review on the new head
//   (ship never posts review statuses itself; run review again, then ship again).
import { spawnSync } from 'node:child_process';
import { setTimeout as delay } from 'node:timers/promises';
import { ROOT, toolEnv } from './env.mjs';

const log = (msg) => console.log(`[ship] ${msg}`);

function run(cmd, args, { check = true } = {}) {
  const r = spawnSync(cmd, args, {
    cwd: ROOT,
    env: toolEnv(),
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  if (check && r.status !== 0)
    throw new Error(
      `${cmd} ${args.join(' ')} failed (${r.status}): ${(r.stderr || r.stdout || '').trim()}`,
    );
  return { ok: r.status === 0, out: (r.stdout ?? '').trim() };
}
const gh = (args, opts) => run('gh', args, opts).out;
const git = (args, opts) => run('git', args, opts);

/** The label only the owner applies; it approves the current head (see the header). */
export const OWNER_LABEL = 'owner:approved';

/** Reasons this PR may not merge yet (empty = may merge). Pure, so it is unit-tested. */
export function shipBlockers({
  labels,
  files,
  fileRows,
  changedFiles,
  baseRefName,
  headRefName,
  taskStatus,
  reviewState,
  isDraft,
  mergeStateStatus,
}) {
  const blockers = [];
  if (isDraft)
    blockers.push(
      'the PR is a draft: runner verification has not passed on this head (the runner marks it ready; for a hand-made PR, mark it ready by hand after its checks)',
    );
  if (mergeStateStatus === 'DIRTY')
    blockers.push(
      'it conflicts with main: merge main into the branch by hand and resolve the conflicts, then review again',
    );
  if (!Array.isArray(labels) || !labels.includes(OWNER_LABEL))
    blockers.push(
      `the owner has not approved this head: waiting for the ${OWNER_LABEL} label (owner only; it is removed on every push)`,
    );
  if (reviewState !== 'success')
    blockers.push(
      `review/cross-vendor on the head is ${reviewState ?? 'missing'}; run: agent.mjs review <pr> --agent auto`,
    );
  if (/^task\//.test(headRefName ?? '') && taskStatus !== 'done')
    blockers.push(`the task file on the head says status: ${taskStatus ?? 'unknown'}, not done`);
  if (baseRefName !== undefined && baseRefName !== 'main')
    blockers.push(`it targets ${baseRefName}, not main; ship only merges into main`);
  const rows = fileRows ?? files?.length ?? 0;
  if (!Array.isArray(files) || (changedFiles !== undefined && rows !== changedFiles))
    blockers.push(
      `could not list every changed file (${rows} of ${changedFiles ?? '?'}), so the PR cannot be checked in full`,
    );
  return blockers;
}

function view(pr) {
  return JSON.parse(
    gh([
      'pr',
      'view',
      String(pr),
      '--json',
      'number,state,isDraft,baseRefName,headRefName,headRefOid,mergeStateStatus,changedFiles,labels',
    ]),
  );
}

function reviewState(sha) {
  const s = JSON.parse(gh(['api', `repos/{owner}/{repo}/commits/${sha}/status`]));
  return (s.statuses ?? []).find((x) => x.context === 'review/cross-vendor')?.state;
}

/** Task id from a task/<id> branch name. Follow-up branches append a
 * slug after the id (`task/M2-13-windows` implements task `M2-13`),
 * so the id is the leading `letters[digits]-digits` segment. */
export function taskIdFromBranch(headRefName) {
  const branch = headRefName.replace(/^task\//, '');
  return /^([A-Za-z]+\d*-\d+)/.exec(branch)?.[1] ?? branch;
}

function taskStatus(headRefName, headSha) {
  const id = taskIdFromBranch(headRefName);
  git(['fetch', '-q', 'origin', headRefName]);
  const file = git(['ls-tree', '--name-only', headSha, 'tasks/'])
    .out.split('\n')
    .find((f) => f.startsWith(`tasks/${id}-`) || f === `tasks/${id}.md`);
  if (!file) return undefined;
  const text = git(['show', `${headSha}:${file}`]).out;
  return /^status:\s*(\S+)/m.exec(text)?.[1];
}

/** Every changed file row, paginated (gh pr view --json files stops at 100), as [path, previous path or '']. */
function changedRows(pr) {
  const q = '.[] | [.filename, (.previous_filename // "")] | @tsv';
  const r = run(
    'gh',
    ['api', '--paginate', `repos/{owner}/{repo}/pulls/${pr}/files?per_page=100`, '-q', q],
    {
      check: false,
    },
  );
  return r.ok
    ? r.out
        .split('\n')
        .filter(Boolean)
        .map((l) => l.split('\t'))
    : undefined;
}

/** Paths a PR touches: both ends of a rename count (pure). */
export const touchedPaths = (rows) =>
  rows ? rows.flatMap(([path, prev]) => (prev ? [path, prev] : [path])) : undefined;

/** Update a behind branch from main; the new head then needs a fresh review before it can ship. */
async function updateFromMain(pr, info) {
  gh(['pr', 'update-branch', String(pr)]);
  let next = info;
  for (let i = 0; i < 30 && next.headRefOid === info.headRefOid; i++) {
    await delay(2000);
    next = view(pr);
  }
  if (next.headRefOid === info.headRefOid) throw new Error('update-branch did not move the head');
  log(
    `updated from main to ${next.headRefOid.slice(0, 7)}; run: node scripts/agent/agent.mjs review ${pr} --agent auto, then ship again`,
  );
  process.exitCode = 2;
}

/** Run every gate against the PR as it is now; returns the checked view, or undefined (and exit 2) when blocked. */
function gate(pr) {
  const info = view(pr);
  if (info.state !== 'OPEN') throw new Error(`#${pr} is ${info.state}`);
  const rows = changedRows(pr);
  const blockers = shipBlockers({
    labels: (info.labels ?? []).map((label) => label.name),
    files: touchedPaths(rows),
    fileRows: rows?.length,
    changedFiles: info.changedFiles,
    baseRefName: info.baseRefName,
    headRefName: info.headRefName,
    taskStatus: /^task\//.test(info.headRefName)
      ? taskStatus(info.headRefName, info.headRefOid)
      : undefined,
    reviewState: reviewState(info.headRefOid),
    isDraft: info.isDraft,
    mergeStateStatus: info.mergeStateStatus,
  });
  if (!blockers.length) return info;
  for (const b of blockers) log(`blocked: ${b}`);
  process.exitCode = 2;
  return undefined;
}

/** What to do for a gated PR in this merge state (pure): merge now, update from main, or wait for checks. */
export function nextStep(mergeStateStatus) {
  if (mergeStateStatus === 'CLEAN') return 'merge';
  if (mergeStateStatus === 'BEHIND') return 'update';
  return 'wait'; // BLOCKED/UNSTABLE/UNKNOWN: checks still running (DIRTY is a gate blocker)
}

/**
 * Merge now, bound to the exact head that passed the gates. --match-head-commit keeps a queued
 * GitHub auto-merge from merging a later push that never passed these gates.
 */
function mergeAt(pr, info) {
  gh([
    'pr',
    'merge',
    String(pr),
    '--merge',
    '--delete-branch',
    '--match-head-commit',
    info.headRefOid,
  ]);
  log(`#${pr} merged (merge commit) at ${info.headRefOid.slice(0, 7)}`);
}

export async function ship(pr, { wait = false, dryRun = false } = {}) {
  if (view(pr).state === 'MERGED') return log(`#${pr} is already merged`);
  const first = gate(pr);
  if (!first) return;
  for (let i = 0; ; i++) {
    const info = i === 0 ? first : gate(pr); // every attempt re-runs every gate on the live head
    if (!info) return;
    if (info.headRefOid !== first.headRefOid) {
      log(
        `head moved to ${info.headRefOid.slice(0, 7)} while waiting; stopping (review the new head, then ship again)`,
      );
      process.exitCode = 2;
      return;
    }
    const step = nextStep(info.mergeStateStatus);
    if (dryRun)
      return log(
        `#${pr} passes the gates; next: ${step} (dry run: no remote changes; local git fetches only)`,
      );
    if (step === 'merge') return mergeAt(pr, info);
    if (step === 'update') return updateFromMain(pr, info);
    if (!wait || i >= 60) {
      log(
        `#${pr} required checks are not green yet (${info.mergeStateStatus}); rerun ship${wait ? '' : ', or pass --wait'}`,
      );
      process.exitCode = 3;
      return;
    }
    await delay(20_000);
  }
}
