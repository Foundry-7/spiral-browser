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
| standard (most tasks) | Sonnet 5.5 | gemini-4-hydrogen-medium | Ember 1.1 (OpenRouter) |
| heavy (contracts, hard bugs) | Opus 5.5 | gemini-4-hydrogen-high (escalate to gemini-4-neon-high by --model) | Ember 1.1 (named heavy only; auto excludes heavy) |
| review | Sonnet 5.5 | gemini-4-hydrogen-medium (docs: -low; critical: -xhigh) | Ember 1.1 (OpenRouter) |

Codex is retired (ChatGPT lapsed, December 2026); its entry stays in
the toml as `available = false`.

Escalate one tier only after a real failure at the lower tier, and
say so in Result.

**Which subscription:** spread work so no subscription runs dry.
`bash scripts/agent.sh usage` shows each one's 5-hour/weekly(/monthly)
use against its headless cap in toolchain `[budget]` (the rest is
kept for the owner's desktop-app use). OpenRouter models are pay-as-you-go (no subscription windows): `usage` still reports Go headroom for the subscription this Mac also carries, but it no longer gates OpenRouter runs (auto fails closed on unknown; named runs warn and proceed).
`--agent auto` picks the one with the most headroom (cheapest first
among near ties); a named agent over its cap is refused unless
`--ignore-budget`. `bash scripts/agent.sh spend` reports measured
points and the first-review pass rate per harness/model/tier, so
trim tiers from data.

**Local Qwen Tier-0 — carefully scoped dispatches only** (added
2026-12-18 after capability evals; see evidence below). Local
Qwen4-35B-A3B Q2 (`litert/qwen4-q2` via LiteRT-LM) is free and
private, but slow per turn (thinking budget 768, output budgets
need ≥4K tokens) with a single-threaded server. It earns its
keep **only** when the prompt does the thinking up front:

Gate first, every time: `litert-qwen4 doctor` (server up,
`iogpu.wired_limit_mb=12288`) **and** confirm no other session is
using the server (`litert-qwen4 status` + no other `opencode run`
against litert). Two sessions sharing it starve each other. If
unhealthy, skip the tier — never debug the server mid-wave.

Suitable shapes (pick these for Tier-0):
- Mechanical fixer iterations: root cause already diagnosed,
  exact file + line anchor + exact change (or a failing test that
  names the gap) given in the prompt.
- Reviewer first-pass on a **small** diff, with the diff embedded
  in the prompt (not "go explore the repo").
- Template-bound additions (test from an existing pattern,
  rename, docs replacement with both texts supplied).

Unsuitable — send straight to Ember/DeepSeek: open-ended
exploration or root-cause hunts across multiple/large files,
implementation tasks, synthesis-heavy reviews, anything needing
multi-step chains or judgement calls. Measured 2026-12-18:
a scoped review over `compiler.rs` + the 5,153-line
`interpreter.rs` used the full 20 min exploring and produced
**no report**; a symptom-only fixer run likewise timed out;
an exact-instruction one-line edit + named test passed in
~7 min with a byte-correct diff.

Prompt spec (all required, or don't dispatch Tier-0):
1. Exact files and line anchors to touch/read — at most 2 files,
   and flag any file over ~1,000 lines with the specific range.
2. The exact change, or the diff/text to embed. Never "find the
   bug" without a symptom, a failing example, or a named suspect.
3. Forbidden actions: no commits, pushes, `gh`, or edits outside
   the named files.
4. The exact verification command(s) to run, verbatim.
5. Output cap: a short structured report (≤600 words: root
   cause / files changed / test output), no essays.
6. `--timeout-min` sized to the job (10 micro, 20 ceiling) and
   one attempt only: on timeout, no-edit, or no-verdict,
   escalate the same unit to the paid tier once. Never retry the
   same prompt at Tier-0; record the outcome in Result/spend.

Dispatch (always through the wrapper so spend logging and the
health gate apply; it unsets the desktop app's managed config,
which otherwise breaks headless runs):
```
env -u OPENCODE_CONFIG bin/spiral-dispatch-local.sh \
  --dir <worktree> --prompt-file <file> \
  --tier review --cmd review --timeout-min 20
```
Timeouts kill only the client; the server may keep generating
the orphaned request and wedge the tier — check
`litert-qwen4 status` before the next dispatch and restart
(`litert-qwen4 restart`) only when idle.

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

**Fix round:** a REQUEST CHANGES review, red CI or failed runner
verification on your PR comes back as
`bash scripts/agent.sh fix <pr> --agent auto`: the runner collects
the open review comment (the latest REQUEST CHANGES on the PR's
current head; an approval or a newer head supersedes it), the failed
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
update Result (not STATE.md), write `.agent/commit.md`, no git or
gh. The runner then commits, confirms a ready PR back to draft
before publishing anything (nothing is pushed unless the PR says
draft), pushes to the branch ref (only if the remote is still at the
snapshot head) and re-verifies; readiness returns only for a
`status: done` hand-in whose verification passes **on that exact
head**. The new head needs a fresh `review <pr> --agent auto`.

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
- Touch only paths in `owns:`. Needing more? Write why in the task file before doing it.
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
which refuses a same-maker reviewer. Reviewer choice
(`scripts/wave.sh`): Anthropic PRs get Ember 1.1 via OpenRouter
first, then DeepSeek Flash, GLM 5.3 Flash, then Gemini via agy
(Claude never reviews Anthropic PRs); DeepSeek PRs get Ember 1.1,
then Claude, then agy; Gemini PRs get Ember 1.1, then DeepSeek
Flash, then Claude. No LongCat; GLM 5.3 Flash is fallback only. Green CI plus an approving cross-vendor review on the current
head means the orchestrator merges with
`bash scripts/agent.sh ship <pr>` (or GitHub auto-merge, same
gates); every new head, including an update from main, needs a fresh
(cheap) review first.

## Done means
The `accept:` commands pass, CI `check` is green, Result is filled
(no `STATE.md` edit: the orchestrator does it per wave), the PR is
open with evidence, and the review was requested.
