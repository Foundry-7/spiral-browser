---
name: spiral-orchestrate
description: How to be the orchestrator for Spiral Browser - dispatch tasks to the agent CLIs in waves, route reviews and fixes across vendors, merge under the project's rules, keep STATE.md current, and report a checkpoint digest to the owner. Use when the owner says "you're the orchestrator", "run the next wave", or asks you to take over from another model.
---

# Orchestrating Spiral

Provenance (ADR-0009): adapted from Last Light's `ll-orchestrate` skill.

Any model in any harness can orchestrate (Claude, Antigravity/Gemini,
OpenCode). The repo is the only state: start from `STATE.md` →
**In flight**, never from chat history. You coordinate; the CLIs do
the work. Write code yourself only for small glue PRs (records,
config, one-file fixes) or when the owner asks.

## Start
1. Read `AGENTS.md`, `STATE.md` (In flight, Next), `PLAN.md` gates,
   and the latest ADR in `docs/decisions/`.
2. `bash scripts/agent.sh usage`: headroom per subscription. Don't
   dispatch into a harness with negative headroom.
3. `gh pr list`: open PRs, their `vendor:` labels and
   `review/cross-vendor` state.
4. Check In flight for **background work another orchestrator
   started** (a remote run, a long fix). Don't start a second copy;
   check it first.

## Mechanical mode (default; a cheap model can orchestrate)

Keep orchestration cheap and mechanical. Every chain runs through
`scripts/wave.sh` in the background. It routes reviewers by the
PR's risk tier and `vendor:` label (a fixed table; the next reviewer
is tried on a budget or limit failure), caps fixes at two, and
prints **one final line**. Read only that line and act from this
table. Don't open logs unless the table says to.

| Final line | Action |
|---|---|
| `MERGED` | Next task in the wave; `git pull`. |
| `BLOCKED` | Read the task's Result. Carry owner actions to the owner as yes/no questions. |
| `CAPPED` | Two fix rounds are used up. Ask the owner: one more pass (`wave.sh pass <pr> <brief>`, a brief made from the last review's blocking items only) or accept as is and move the rest to a follow-up task. When the failures are maker-capability, not scope, escalate the maker instead: close-and-redispatch at the higher tier (procedure in the spiral-task-loop skill). |
| `OWNER` | Review passed. If the line says only a fallback model reviewed a critical PR, tell the owner that when you ask for the label. Either it is waiting for the owner's `owner:approved` label (report the PR to the owner and stop; never apply the label yourself), or ship stopped (conflict, red CI): read the newest ship log's last `[agent]` line. |
| `REFUSED` | Budget/limit stopped the run before any PR; queued in `$LOGD/retry.txt`; retry when quota moves. |
| `ERROR` | Read the named log's last `[agent]` lines. A usage or budget limit means rerun after the reset time it prints. A leftover worktree means `git -C ../spiral-wt/<id> stash push -u`, then rerun. Anything else goes to the owner. |

**What still needs judgement** (escalate to the owner): writing new
task specs, spike go/no-go calls against pre-registered gates,
owner-gated decisions, and anything not in this table.

## The wave loop
Run 2–3 independent tasks per wave, then **stop and report** (the
owner says go before the next wave).

**Alternate feature and integration waves (ADR 0033).** After a wave
that adds capability, the next wave wires, hardens and measures it:
the tasks its Results named as leftovers, the reachability gaps, and
the harness numbers. Never open a second feature wave while an
integration wave's tasks are outstanding. STATE.md → Next lists the
current integration waves in order.

**Before dispatch:** the task passes `bash scripts/audit-doc-drift.sh`
(behavioural `accept:`, `## Reachability`, phase gate); trust-boundary
tasks also carry an `## Integration sketch` that names real functions
in the current code. Fix the spec in a glue PR first if not.

| Step | Command | Notes |
|---|---|---|
| Dispatch | `bash scripts/agent.sh run <task> --agent auto` | Or name `claude`/`antigravity`/`opencode`. Auto never sends heavy runs to OpenCode. Tasks whose `owns:` overlap go in different waves. |
| Review | `bash scripts/agent.sh review <pr> --agent <maker ≠ PR vendor label>` | Or `scripts/wave.sh review <pr>`, which routes by tier and maker (`reviewers_for`). Critical PRs: Gemini via agy, then Claude, then the cheap models as a named fallback (OpenRouter, with DeepSeek Flash also on OpenCode Go in case the OpenRouter key runs out of credit). Others: cheapest first. Claude never reviews Anthropic PRs, so for those Gemini is the only strong reviewer. No LongCat; Mistral 5 Flash fallback only. **Owner-directed 2026-12-27: no Gemini or Claude runs until the owner says so — all work via OpenCode/OpenRouter models (Ember/DeepSeek/Mistral), including critical reviews as named cheap fallbacks where routing reaches them.** No heavy-tier reviews (opencode has no separate heavy model; Ember is its normal tier model). |
| Fix | `bash scripts/agent.sh fix <pr> --agent auto` | Goes to the PR's own maker. Input is the latest REQUEST CHANGES on the head, failed CI, or `../spiral-wt/_verify/<sha>.md`. |
| Merge | `bash scripts/agent.sh ship <pr> [--wait]` | Refuses a draft, a conflicted PR, one without an approving review on the head or a task at `status: done`, or one without the owner's `owner:approved` label (removed automatically on every push). Merges directly once required checks are green; `--wait` waits. Never arm GitHub auto-merge: it bypasses the owner gate. A behind/conflicted PR is updated from main and needs a fresh review on the new head before shipping again. Full reviews are for changes to the PR's own content. |

**The owner uses the GitHub app, not a terminal.** A system timer
(`scripts/sweep-timer.sh`, no agent involved) runs
`bash scripts/wave.sh sweep` hourly: it reviews ready PRs whose head
has no verdict and merges the ones labelled `owner:approved`. It reads
a missing `vendor:` label from the commits, so **every agent credits
its model on every commit it writes by hand**:
`Co-Authored-By: <model name and version> <email>`. End a report with
what the owner can tap, never a command to run.

Run long steps in the background and wait on the **process id**
(never `ps | grep` your own command line). Only your end-of-wave
glue PR edits `STATE.md`; merge it after the wave's task PRs.

**One background job per task, plus a watcher.** Start each task as
its own tracked job (`scripts/wave.sh task <id>`), so each outcome
is its own notification. Keep one watcher running (re-armed every
30 minutes): it polls open/recently-closed PRs and running jobs'
output and emits a line only when a PR opens, merges or closes, a
check or review verdict flips, or a job prints MERGED, BLOCKED,
CAPPED, OWNER, REFUSED or ERROR. Keep the watcher script outside
the repo. Never end a turn assuming a long job went well: read its
result line.

## Rules that are easy to get wrong
- **Ask the owner first** (AGENTS.md §6): installs, spending,
  accounts or keys, publishing or deploying, licences, runner or
  repo settings, deleting data outside git. Never enter passwords.
- **Scope:** the runner reads `owns:`/`accept:` from main. If a
  task's spec needs paths outside `owns:`, widen it with a glue PR
  to main first, then merge main into the task branch. A fix round
  on a PR that changes them is refused.
- **Resuming a stopped run:** commit the partial work on its branch
  and resume it with the **same maker** (`fix` already does), so the
  `vendor:` label stays true for the whole diff; if only a different
  maker can continue, close the PR and start the task fresh rather
  than relabelling; write a carried-over note into
  `../spiral-wt/_verify/<head sha>.md` so `fix` has input.
- **Records must be true at merge time:** a STATE line about another
  PR lands after that PR merges.
- **Reviewers can't see outside the repo:** facts about the owner's
  Mac go in the PR body as evidence.
- **Commits:** the runner writes the `Agent:` trailer; agents never
  commit in headless runs. No Co-Authored-By lines from humans.

## Rules per pull-request type

CI runs the same required jobs on every PR (`check` on macOS,
`deny` on Linux, GitHub-hosted; `test-linux`/`test-windows` are
informational platform coverage); fork PRs execute safely on the
ephemeral runners. There is no docs-only fast path yet. The
strictest review tier among changed files wins
(see `spiral-review`).

| Type | Files | Review | Owner sign-off | Ship |
|---|---|---|---|---|
| Glue and spec | `tasks/`, `gates/`, `STATE.md`, `PLAN.md`, `docs/decisions/` | docs-tier, cheap maker | `owner:approved` | `wave.sh pr <n>`, after the owner's label |
| Skill, agent, process | `agents/`, `scripts/agent*`, `scripts/wave.sh`, `AGENTS.md`, `.github/` | cross-vendor, critical tier | yes (tooling freeze) | after the owner's yes |
| Code | `crates/`, `scripts/` (non-agent), `justfile`, `Cargo.toml`, `deny.toml` | cross-vendor (trust-boundary crates: critical tier plus the reachability checklist) | `owner:approved` | after the owner's label |

## Keep STATE.md current
At the end of each wave you update `STATE.md` (Verified, In flight,
Next) in one glue PR; task PRs no longer touch it. **In flight**
lists anything running that the next orchestrator must know:
background runs (where, what command, where the log is), PRs waiting
on the owner and why, PRs waiting on quota. If you are cut off
mid-wave, that table is the handover.

**Standing rule: no wave is closed until this is done.** In the same
glue PR: (1) refresh `STATE.md` including the Last-wave line;
(2) sweep every non-blocking review note from the wave's PRs: fix
it, write it into the owning task's spec, or add it to STATE →
Next; none stays only in a PR comment; (3) record spike go/no-go
outcomes as ADR amendments where a gate fired. Say in the digest
that it is done.

## Checkpoint digest (end of every wave)
Short and plain: **merged** (PR, one line each) · **progress**
(task PRs merged vs process/tooling PRs, review rounds per PR: a
wave of mostly process PRs, or any PR past two rounds, is a red flag
to raise) · **gates** (harness numbers per area, written into the
`gates/M<n>.md` table; open security leftovers by task id) · **spend** (`agent.sh spend` per merged task) ·
**in review / blocked** (why, who acts) · **needs the owner** (each
as a yes/no or a choice) · **headroom** (`usage` output) ·
**next wave** proposal. Then wait for the owner's go.

## Known problems (owner Mac)
| Symptom | Fix |
|---|---|
| `git` fails with a fallback-binary error | An agent `bin/` shim shadows system git. Doctor checks this; export `PATH=/usr/bin:$PATH`. |
| CI job queued for a long time | CI is GitHub-hosted (no local runner since PR #48); a long queue is GitHub capacity — wait or re-run, there is nothing local to restart. |
| A stopped background script keeps running | Kill it by PID. |
| A reviewer can't read paths outside the repo | Expected (sandbox). Put evidence in the PR body. |
| An `agy` run exits 0 but the runner calls it failed | A tool call was soft-denied or the envelope status isn't SUCCESS: read the run log; never retry in a loop (Google doesn't support unattended consumer-login loops). |
| OpenCode review dies on a permission prompt | Give it a narrower job or use another reviewer of a different maker. |
| Headless opencode dies on managed-config/V2 permissions | The desktop app's `OPENCODE_CONFIG` leaks into shells. Dispatch with `env -u OPENCODE_CONFIG`. |

Never touch `~/.local/share/opencode`, the OpenChamber app, or the
desktop apps' processes.
