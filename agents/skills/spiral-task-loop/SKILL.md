---
name: spiral-task-loop
description: How to pick, claim, do and hand in one Spiral task (tasks/*.md) - worktree per task, owns/accept rules, PR and cross-vendor review. Use at the start of any implementation work in this repo.
---

# Spiral task loop

Provenance (ADR-0009): adapted from Last Light's `ll-task-loop` skill.

One task = one branch = one worktree = one agent. AGENTS.md § 4 is
the rule; this is the procedure.

## 1. Start
```
bash scripts/doctor.sh                 # must pass
git fetch && git switch main && git pull
```
Read `STATE.md`, then pick a `tasks/*.md` with `status: todo`, all
`depends_on` done, and `owns:` that don't overlap a claimed task's.

**Optional Strata packet:** `bash scripts/strata-context.sh "<task>"`
(or the `strata_search`/`strata_packet` MCP tools in-session) returns a
cited candidate packet from hybrid retrieval over the tracked tree.
Use it to target reading; never as authority — open every cited file,
and let `STATE.md`/`AGENTS.md`/the audits override the packet. On
Strata failure it falls back to the SSOT list; `--rerank` trades MRR
for recall on code-locating queries.

## Model choice: cheapest that fits (saves the owner's subscription usage)
Use the tier's model from `agents/toolchain.toml` `[harnesses]`
(`model_light` … `model_review`); the runner does this automatically,
and in a desktop app pick it in the model menu. Our task files carry
no `effort:` field today — the runner defaults to `standard`; treat
effort as the dispatcher's `--effort` choice for the wave, not a
frontmatter field.

| Tier | Claude | Antigravity (`agy`, effort in the slug) | OpenCode (OpenRouter) |
|---|---|---|---|
| light (docs, small tests, constants) | Haiku 5.5 | gemini-4-hydrogen-low | DeepSeek V4.1 Flash (OpenRouter) |
| standard (most tasks) | Sonnet 5.6 | gemini-4-hydrogen-medium | DeepSeek V4.1 Flash (OpenRouter; trial since 2026-12-29) |
| heavy (contracts, hard bugs) | Opus 5.6 | gemini-4-neon-high | Ember 1.1 (named heavy only; auto excludes heavy) |
| review | Sonnet 5.6 | gemini-4-hydrogen-high (docs: -low; critical: -xhigh) | Ember 1.1 (OpenRouter) |

Codex is retired (ChatGPT lapsed, December 2026); its entry stays in
the toml as `available = false`.

Escalate one tier only after a real failure at the lower tier, and
say so in Result. Escalation across makers is close-and-redispatch:
close the PR (main still reads `todo`), remove the leftover worktree
(`git worktree remove --force ../spiral-wt/<id>`), delete the task
branch (local and remote), then redispatch by name at the higher
tier (`bash scripts/agent.sh run <id> --agent opencode --effort
heavy`; `--agent auto` excludes heavy by design). A fix round cannot
switch maker, because it enforces the PR's `vendor:` label. The
worktree removal and branch deletion happen only as part of the
owner-approved escalation decision (AGENTS.md §6 ask-first covers
branch deletion); stash or push anything uncommitted worth keeping
first.

**Which subscription:** spread work so no subscription runs dry.
`bash scripts/agent.sh usage` shows each one's 5-hour/weekly(/monthly)
use against its headless cap in toolchain `[budget]` (the rest is
kept for the owner's desktop-app use). OpenRouter models are pay-as-you-go (no subscription windows): an all-OpenRouter `opencode` config counts as unlimited for auto-routing (owner-directed 2026-12-25; its `budget_*` caps set the synthetic headroom ceiling, so lowering them throttles auto-picks), while a mixed config with any `opencode-go` model reports real Go headroom.
`--agent auto` picks the one with the most headroom (cheapest first
among near ties); a named agent over its cap is refused unless
`--ignore-budget`. `bash scripts/agent.sh spend` reports measured
points and the first-review pass rate per harness/model/tier, so
trim tiers from data.

**Headless hand-in:** under `bash scripts/agent.sh run` don't commit,
push or use `gh`. Write `.agent/commit.md` (first line
`type(scope): summary`, at most 100 characters, no full stop, then a
body) and `.agent/pr.md` (PR description). The runner checks your
changes stay inside `owns:`, commits and pushes, then **verifies
itself**: every `accept` command runs in the worktree by the runner,
outside any sandbox, the outcomes are appended to the PR body, a
failed round is recorded per head under `../spiral-wt/_verify/`
(it feeds the next `fix`), and the PR goes ready only when the task
says `status: done` **and** they all pass — and only while the live
head is still the verified one. `--no-verify-run` skips that. Never
claim a check you did not run anyway: the runner re-runs them.

**Fix round:** a REQUEST CHANGES review, a blocking review-bot
verdict comment, red CI or failed runner verification on your PR
comes back as
`bash scripts/agent.sh fix <pr> --agent auto`: the runner collects
the open review comment (the latest REQUEST CHANGES or bot verdict
issue comment on the PR's current head, using the review workflow's
`spiral-review-meta` contract; a later approval on that head or a
newer head supersedes it), the failed
CI log and any runner verification failure recorded for that head
(`../spiral-wt/_verify/`) into `.agent/fix.md` in a worktree on the
PR branch (`../spiral-wt/<task-id>`, reused only when clean —
untracked files included, even under a `status.showUntrackedFiles=no`
config — and not diverged from the snapshot; uncommitted or unpushed
local work is refused into safety, not destroyed). The task's
`owns:`/`accept:` come from the trusted file on `origin/main`, never
from the PR: a PR that changes them is refused until main carries
the owner-approved update, so a PR cannot widen its own permissions.
The harness's model maker matches the PR's `vendor:` label, so the
later review stays cross-vendor. Same rules for the fixing agent:
read `.agent/fix.md`, fix every blocking item, stay in `owns:`,
update Result (not STATE.md), write `.agent/commit.md` and, when the
PR description should change, `.agent/pr.md`, no git or
gh. The runner then commits, confirms a ready PR back to draft
before publishing anything (nothing is pushed unless the PR says
draft), pushes to the branch ref (only if the remote is still at the
snapshot head), publishes `.agent/pr.md` over the PR body when it
exists (before its own appended sections) and re-verifies; readiness
returns only for a `status: done` hand-in whose verification passes
**on that exact head**. The new head needs a fresh
`review <pr> --agent auto`.

## 2. Claim
Set `status: claimed`, `agent: <harness>/<model>`, `branch: task/<id>`.
`main` is protected (required checks `check`, `deny`,
`review/cross-vendor`; no direct pushes), so check
`git ls-remote origin task/<id>` and `gh pr list` first, then push
the branch and open a draft PR: the first branch pushed wins. The
claim lands with the task's PR (the draft PR is what shows you hold
it).

## 3. Work in a worktree
```
git worktree add ../spiral-wt/<id> -b task/<id> origin/main
cd ../spiral-wt/<id>        # dependencies fetch on first cargo build
```
- Touch only paths in `owns:` (plus `Cargo.lock` and `CHANGELOG.md`, always allowed). Needing more? Write why in the task file before doing it; never ship a security behaviour as data or a stub to stay in scope: set `status: blocked` and ask.
- Aim for about 800 counted lines per PR; above 1,500, split into follow-up branches `task/<id>-<slug>`, each ending in reachable behaviour.
- Serialised contracts: `crates/spiral-core` public types and the
  `IPCMessage` enum are one-task-at-a-time (postcard framing breaks
  silently otherwise).
- Owner-gated actions (installs, spending, accounts, publishing,
  deleting data): stop, set `status: blocked`, write the request
  under **Result**.

## 4. Verify
```
<every command in accept:>
just check                          # fmt + clippy + test + build + audits (the CI gate)
```
Visual changes: attach screenshots to the PR.

## 5. Record (same commit)
- Task file: `status: done`, and a **Result** section with what
  changed, the exact commands run and their outcomes, decisions,
  and leftovers. Never claim a check you did not run.
- Keep `## Reachability` true (the call path from the binary or the
  MCP handler to what you built, or "not reachable" plus the task
  that wires it). Every leftover names the `tasks/<id>` that owns
  it; create the task file in the same PR if none exists (ADR 0033).
- Decisions with cross-cutting effect: a new ADR under
  `docs/decisions/` (numbering in its README), linked from the task.

## 6. PR and review
```
git push -u origin task/<id>
gh pr create --base main --title "<id>: <title>" --body "<summary, verification, gaps>" --label vendor:<maker>
```
`vendor:<maker>` is the maker of **the model you are running**
(anthropic, openai, zhipu, google, deepseek, …; see `[model_makers]`
in `agents/toolchain.toml`), not the app. Desktop-app sessions label
their PRs the same way; the runner does it for headless runs.

Ask a reviewer whose model has a different maker to review with
`spiral-review`: in a desktop app ("review PR #<n> with the
spiral-review skill"), or headless with
`bash scripts/agent.sh review <pr> --agent <claude|antigravity|opencode>`,
which refuses a same-maker reviewer. `scripts/wave.sh review <n>`
picks the reviewer for you, by risk tier and maker (`reviewers_for`
in that script is the routing table; `spiral-review` explains the
tiers). A PR with no `vendor:` label is not reviewed there, and the
review bot will not pass it. Green CI plus an approving cross-vendor review on the current
head makes the PR ready for the owner; the owner applies
`owner:approved` and the orchestrator then merges with
`bash scripts/agent.sh ship <pr>`. Never apply that label yourself
and never arm GitHub auto-merge. Every new head, including an
update from main, needs a fresh (cheap) review first and a fresh
owner approval (the label is removed on every push).

## Done means
The `accept:` commands pass, CI `check` is green, Result is filled
(no `STATE.md` edit: the orchestrator does it per wave), the PR is
open with evidence, and the review was requested.
