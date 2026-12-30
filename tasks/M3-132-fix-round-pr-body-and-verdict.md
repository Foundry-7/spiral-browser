---
id: M3-132
title: Fix rounds publish the PR body and read the on-head bot verdict
status: done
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
surface: `scripts/agent.sh fix` → `fix()` in `scripts/agent/agent.mjs`
fetches the PR's issue comments and feeds them to `fixInput()` →
`latestOpenRequest()` / `parseBotVerdict()` (on-head bot verdict), and
after the push calls `publishPrBody()` before `appendPrSection()` publishes
the runner verification and spend sections. Proved by the runner suite
(`scripts/agent-runner-loop.test.mjs`), with no network in tests. Desktop
sessions follow the same fix-round input path (`.agent/pr.md`, on-head
verdict).

## Result

Done. Changes:

- `scripts/agent/agent.mjs`: added `parseBotVerdict()` (same
  `spiral-review-meta` marker contract and pass→success mapping as the
  review workflow), extended `latestOpenRequest()`/`fixInput()` to merge
  on-head review verdicts and review-bot issue comments chronologically
  (later approval or bot pass supersedes; older head ignored; plain
  comments ignored), and fetched the PR's issue comments in `fix()` with
  `gh api --paginate --slurp` (read-only, also during `--dry-run`).
  Added `publishPrBody()` and made `appendPrSection()` report failures;
  `fix()` now publishes `.agent/pr.md` over the PR body after the push and
  before the verification/spend sections, and `run()` uses the same
  helpers. Updated the file header and dry-run/nothing-to-fix messages.
- `scripts/agent-runner-loop.test.mjs`: added tests for the bot-marker
  parser (mapping, malformed/non-bot rejection, final marker), on-head vs
  stale/superseded bot verdict input, and body replacement ordering before
  the appended sections (fake gh, no network), including failure reporting.
- `agents/skills/spiral-task-loop/SKILL.md`: documented the on-head bot
  verdict input and `.agent/pr.md` publishing in fix rounds.
- `CHANGELOG.md`: added the M3-132 Fixed entry.

Commands run and outcomes:

- `bash scripts/doctor.sh` — healthy.
- `node --test scripts/agent-runner.test.mjs scripts/agent-runner-loop.test.mjs`
  — 76 tests: 74 passed, 2 skipped (Windows-only), 0 failed.
- `just check` — first run failed on the unrelated flaky
  `renderer_lifetime::reload_after_stopping_click_preserves_history_and_initiator`
  test; `cargo test --locked -p spiral-browser --test renderer_lifetime
  reload_after_stopping_click_preserves_history_and_initiator` passed (1
  passed), and a full `just check` rerun finished `ALL GREEN` (fmt, clippy,
  workspace tests, build, orphan-exports, tool-coverage, doc-drift).

Leftovers: none.