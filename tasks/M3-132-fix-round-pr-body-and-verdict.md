---
id: M3-132
title: Fix rounds publish the PR body and read the on-head bot verdict
status: claimed
branch: task/M3-132
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on: []
owns:
  - scripts/agent/agent.mjs
  - scripts/agent-runner.test.mjs
  - scripts/agent-runner-loop.test.mjs
  - agents/skills/spiral-task-loop/SKILL.md
  - tasks/M3-132-fix-round-pr-body-and-verdict.md
  - CHANGELOG.md
accept:
  - "node --test scripts/agent-runner.test.mjs scripts/agent-runner-loop.test.mjs"
  - "just check"
---

# M3-132 — Fix rounds publish the PR body and read the on-head bot verdict

Found on 2026-12-29 (M3-106 PR #221 and M3-69 PR #223). Two gaps in
`scripts/agent.sh fix`:

1. The `run` hand-in replaces the PR body from `.agent/pr.md`, but the
   `fix` flow writes that file nowhere and drops the worktree; both PRs
   kept the claim stub ("In progress") and were reviewed as
   handoff-incomplete even though the agents wrote proper bodies.
2. `fix` collects input from pull-request reviews, failed CI and
   `_verify/<sha>.md`; the review bot posts its verdict as an issue
   comment plus a `review/cross-vendor` status, so a bot-blocked PR gave
   `fix` "nothing to fix" unless an operator copied the verdict into
   `_verify/<sha>.md` by hand.

## Goal

1. A successful fix hand-in publishes `.agent/pr.md` over the PR body
   before the runner appends its verification and spend sections, and
   only when that file exists.
2. Fix input includes the latest review-bot verdict issue comment on the
   PR's current head when there is no newer open REQUEST CHANGES review
   on that head, parsed with the same verdict extraction as the review
   runner; a later approval on the head supersedes it, an older head's
   comment does not count.
3. Dispatcher suite tests cover both paths (body replacement ordering
   with the appended sections; bot-comment input on-head versus stale or
   superseded), with no network in tests.

## Integration sketch

Tooling only (no binary path): `scripts/agent.sh fix` → `fix()` hand-in
in `scripts/agent/agent.mjs` → `gh pr edit --body-file` for the body and
`fixInput()` for the on-head bot verdict. Both the desktop orchestration
and `scripts/wave.sh` call this runner unchanged. The changes are
tooling-freeze (owner-gated) and carry no secrets.

## Reachability

Not a binary capability; the dispatcher call path above is the reachable
surface, proved by the runner suite. Desktop sessions follow the same
fix-round input path (`.agent/pr.md`, on-head verdict).

## Result

_Not started._