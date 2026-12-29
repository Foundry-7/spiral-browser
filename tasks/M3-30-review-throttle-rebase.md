---
id: M3-30
title: Review bot throttle must not orphan statuses on rebased heads
status: claimed
branch: task/M3-30
agent: opencode/openrouter/mistralai/mistral-5-flash
depends_on:
  - M3-17
owns:
  - .github/workflows/pr-review.yml
  - .github/scripts/pr-checks.cjs
  - .github/scripts/pr-checks.test.cjs
  - .github/scripts/review-throttle.cjs
  - docs/decisions/0029-github-app-review-bot.md
  - tasks/M3-30-review-throttle-rebase.md
  - CHANGELOG.md
accept:
  - "node --test .github/scripts/pr-checks.test.cjs"
  - "python3 -c \"import yaml; yaml.safe_load(open('.github/workflows/pr-review.yml'))\""
  - "just check"
---

# M3-30 — Review bot throttle must not orphan statuses on rebased heads

Found on PR #120 (2026-12-21, wave I-2). The bot posted a Merge
verdict on head `516a786` at 04:18:38Z. When fixture-stack base
#118 merged, GitHub auto-rebased the stack: force-push at
04:20:50Z rewrote the head to `deaa443` with an identical tree.
The `synchronize` run fired correctly but the 15-minute throttle
(`pr-review.yml`, "Throttle push-burst reviews") skipped it —
last review was 134s old — skipping the model *and* the status
post. `review/cross-vendor` is a per-SHA commit status, so the
rebased head had none, and no retry is scheduled: the PR stayed
blocked until a maintainer commented `/review` manually.

## Goal

A `synchronize` event must always leave the *current* head with a
correct `review/cross-vendor` status (for maintainer PRs):

1. **Tree unchanged** (rebase/rewrite only): reuse the last bot
   verdict — post the same verdict's status (and labels) on the
   new SHA without a model run. Zero model cost, no orphan.
2. **Tree changed**: always review, regardless of the previous
   review's age. Push bursts are already handled by the
   workflow's concurrency group (`cancel-in-progress` on
   `pull_request_target`), so only the latest push's run
   completes; a completed review on a superseded head is wasted
   spend, but a missing status on the current head is a stuck PR.
3. **Same head SHA** as the last review (duplicate events):
   skip is correct as today.

Extract the decision into a pure function
(`.github/scripts/review-throttle.cjs`, or extend
`pr-checks.cjs`) with unit tests in
`.github/scripts/pr-checks.test.cjs`: inputs are event
name/action, last bot meta comment (`head`, `verdict`,
`created_at` from the `spiral-review-meta` marker), current and
last-reviewed tree SHAs (`commits/<sha>` → `.commit.tree.sha`),
and now; output is `review | reuse | skip` plus the verdict to
reuse. Wire the workflow's throttle + verify/enforce steps to
it, including the reuse path posting status/labels with no model
run.

## Integration sketch

`pr-review.yml` (`pull_request_target` synchronize) → gate →
throttle decision (script) → either reuse step (posts previous
verdict status on the new SHA) or the existing model review →
verify/enforce posts `review/cross-vendor`. Boundary: review
policy itself — **owner-gated**: the bot skips this PR as
`review:human-required`; the owner reviews and posts the status
to merge. Coordinate with M3-23 (same file, key isolation):
whoever lands second rebases; do not fold the two changes
together.

## Reachability

Workflow-only, no binary path: push/rebase on a ready PR branch
→ `pr-review` synchronize → `Decide review throttle`
(`.github/scripts/review-throttle.cjs`, reading the latest bot marker and
both commit tree SHAs) → either the existing model review or the unchanged-
tree reuse comment → `Verify and enforce review verdict` → the verdict
label and permitted `review/cross-vendor` status on the current head SHA.
The reuse branch does not install or invoke OpenCode. Live proof required in
the Result: on a scratch or stacked PR, (a) force-push a rebase with an
identical tree within 15 minutes of a bot verdict → status appears on the
new SHA with the model step skipped in the job log; (b) push a tree-changing
commit within 15 minutes → model runs and posts. Screenshots are not
applicable; link the runs.

## Out of scope

- Key isolation / proxy (M3-23).
- Local `scripts/agent.sh review` tiers and budgets.
- Changing the throttle window length as such (the decision
  structure is the fix).

## Result

_Not started._
