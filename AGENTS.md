# AGENTS.md — Spiral Browser

This is the single instruction file for every coding agent and harness.
Keep this file under 24 KB; put depth in `PLAN.md`, `STATE.md`, `tasks/`,
and `docs/`.

**The repository is the only project state.** Anything not committed here
does not exist for the next agent, including chat history, tool memory,
and plans kept in tool-specific folders.

## 1. Start every session

1. Read `STATE.md`: what is verified, what is in flight, what's next.
2. Run `bash scripts/doctor.sh`. It fails with exact fix commands if the
   toolchain or a repo invariant is missing — fix what it names, re-run it.
   If it still fails, stop and record the blocker in your task file.
   On this Mac, agent `bin/` folders can shadow `git` with a broken shim;
   doctor checks `/usr/bin/git` for that reason (CI runners are
   GitHub-hosted and unaffected).
3. Pick work from `tasks/` (see §4). Don't freelance outside a task.

**Context packets (advisory):** `bash scripts/strata-context.sh "<task or
query>"` prints a cited candidate packet from Strata's hybrid retrieval
index over this repo (~2K tokens), and `strata_search`/`strata_packet`
MCP tools do the same in-session where available. The packet is index
hints only — verify every citation in the file it names; `STATE.md`,
`PLAN.md`, this file, and the audit scripts override it wherever they
disagree. If Strata is unavailable the wrapper falls back to the
always-relevant SSOT list above.

## 2. What we're building (one paragraph)

Spiral is a **principled, independent browser engine written from scratch
in safe Rust** — not a faster Chrome, not a leaner Firefox. The values:
independent and principled (own the engine; mature upstreams are test
*oracles*, not runtime deps); private by default (no telemetry, no
phone-home); minimum memory *and* maximum speed; web-compliant and
useful. Honest status: Spiral is a pre-alpha research engine. In a
window it loads HTTPS pages and draws each site in its own sandboxed
process, with the browser making every connection. The parsers are
real but subset, and page JavaScript runs in the renderer (M3-24; depth subset in M3-45). See
`STATE.md` and `docs/architecture.md` for what is actually true
today. Full strategy in `PLAN.md`.

The three pillars (detail in `PLAN.md`, decision rationale in
`docs/decisions/0008-bets-and-pillars.md`): agent-safe browsing with
capability grants and an egress ledger; a hybrid shared-everything
memory engine (capability types are an API discipline, not a sandbox;
isolated processes by default for untrusted content); engine policy
filtering, default-OFF until its correctness gate passes. Vortex is
bytecode-first behind a measured JIT gate; the persistent-renderer
checkpoint is a spike, deferred until a basic vertical slice exists.

## 3. Stack and layout

| Path | What |
|---|---|
| `crates/spiral-fmt`, `spiral-dom` | HTML/CSS parsers (Fmt); arena DOM |
| `crates/spiral-vortex` | JavaScript engine (Vortex); runs page scripts in the renderer (M3-24) |
| `crates/spiral-gyre` | Layout and cascade (Gyre) |
| `crates/spiral-filter`, `spiral-context` | Content policy (Filter); origins and capability types (Context, not enforced at runtime) |
| `crates/spiral-paint`, `spiral-render`, `spiral-imagedecoder` | Display list; software rasteriser; PNG decoding |
| `crates/spiral-network`, `spiral-net` | HTTP client and security policy; DNS, TLS and egress policy |
| `crates/spiral-browser` | Window, renderer host, socket broker, MCP server, and the `spiral-renderer` binary |
| `crates/spiral-sandbox`, `spiral-sandbox-winlaunch`, `spiral-socket-handoff`, `spiral-ipc` | Process isolation: sandboxes, socket handoff, messages |
| `crates/spiral-agent`, `spiral-storage` | Agent gate, ledger and providers; partitioned storage and history |
| `crates/spiral-core`, `spiral-crypto`, `spiral-theme`, `spiral-ui` | Shared types and URL parser; plumbing |
| `crates/spiral-css` | Frozen shim for the Gyre tests (ADR 0010) |

What each crate can and can't do today is in `docs/architecture.md`.

CI runs on GitHub-hosted standard runners (free for public
repositories; migrated from the self-hosted `spiral-macos` runner
2026-12-18, PR #48/#52): `check` on macOS, `deny`/`test-linux` on
Linux, `test-windows` on Windows. A weekly scheduled workflow
(`.github/workflows/scheduled.yml`) runs the compliance harnesses
and `cargo deny` informationally. Required checks on `main`:
`check`, `deny`, `review/cross-vendor`, `contributor-intake`. CodeQL code scanning, secret
scanning and push protection are enabled (free public-repo tier).

## 4. Task loop (one task = one branch = one worktree = one agent)

1. **Choose** a `tasks/*.md` file with `status: todo` whose `depends_on`
   are all `done`. If its `owns:` paths overlap a claimed task's, pick
   another. Phase gates are enforced (ADR 0033): an M<n> task may be
   claimed only while `gates/M<n-1>.md` is `passed`, or `waived` by an
   ADR (`scripts/audit-doc-drift.sh`, check `gates`).
2. **Claim** it: first check `git ls-remote origin task/<id>` and
   `gh pr list`; if the branch or a PR exists, someone holds it. Otherwise
   set `status: claimed`, `agent: <harness/model>`, `branch: task/<id>`,
   commit on a new `task/<id>` branch, push it and open a draft PR. `main`
   is protected (required checks in §3; no direct pushes), so claims travel with the
   task PR, and the first branch pushed wins.
3. **Work** in a worktree: `git worktree add ../spiral-wt/<id> -b task/<id>`.
   - Touch only paths listed in the task's `owns:`, plus `Cargo.lock`
     and `CHANGELOG.md` (always allowed), and any line in
     `gates/`, `docs/` or a root document that
     `scripts/audit-doc-drift.sh` names: finishing a task can make a
     sentence elsewhere untrue, and the same PR corrects it.
   - If you must change something outside `owns:`, stop and record why in
     the task file. Never ship a security behaviour as data, stubs or
     "leftover" prose to stay inside `owns:`: set `status: blocked` and
     ask for the scope instead.
   - Keep each PR to about 800 counted lines (tests, fixtures and
     lockfiles excluded); above 1,500, split the task into follow-up
     branches `task/<id>-<slug>`, each ending in reachable behaviour.
4. **Verify:** every command in `accept:` passes, and `just check` is
   green. Visual work attaches screenshots to the PR. A task's
   `accept:` must include at least one task-specific check that proves
   its stated exit through the path a user or agent drives, not only
   `just check` or a bare `cargo test -p <crate>` (audit check
   `accept`).
5. **Record:** update the task's "Result" section (what changed, exact
   commands run with their outcomes, anything left over), and set
   `status: done` in the PR when every `accept:` item passes. Keep the
   task's `## Reachability` section true: the call path from the
   `spiral-browser` binary (or the MCP handler) to the new capability,
   or "not reachable" plus the task that wires it. **A leftover is a
   task:** every leftover, deviation or unwired piece in a Result names
   a `tasks/<id>` file that owns it (add one if none exists). **Don't
   edit `STATE.md` in a task PR**: the orchestrator updates it once per
   wave, confirms done flips, and records the merge/CI evidence.
6. **Open a PR** to `main`. The `spiral-bot` GitHub App
   (ADR 0029) reviews it read-only and posts the `review/cross-vendor`
   status only on maintainer-authored PRs whose `vendor:` label
   names a different maker. On critical-tier PRs it may block but
   not pass; `bash scripts/wave.sh review <pr>` gives that review.
   On contributor PRs its verdict is an advisory label: the model
   reads author-controlled text, so a maintainer posts the status;
   `bash scripts/agent.sh review <pr> --agent auto` is the fallback
   for `review:automation-failed` and `review:human-required`
   heads (it reviews fresh and posts the status the bot withheld). Changes
   requested go back to a same-maker agent, then need a fresh
   review on the new head. The owner merges: `ship` refuses a PR
   without the owner-only `owner:approved` label, which
   `owner-approval-reset.yml` removes on every push, so it always
   approves the head the owner read. Merging in the GitHub app is
   the same approval. Agents never apply that label
   and never arm GitHub auto-merge; agents never merge
   red required checks.
7. **Never claim** a check passed that you didn't run. If blocked, set
   `status: blocked`, write the reason and the next action, commit, stop.

**Trust-boundary tasks** (sandbox, IPC, network policy, agent gate,
MCP, workflows, secrets) carry an `## Integration sketch` in the task
file before dispatch: the binary-level call path, the boundary it
crosses and the policy it must go through. The orchestrator checks it
exists and matches the code before dispatching (ADR 0033).

Bootstrap deviation (M0 only): the infrastructure tasks M0-01…M0-03 land
in one PR because the runner, CI, and process files are mutually
dependent and none can be accept-verified alone. The bootstrap PR's
widened scope (recorded here per the touch-only-`owns:` rule) covers:
`deny.toml`, crate `Cargo.toml` files, the two clippy-fix `src/` files,
`scripts/audit-orphan-exports.sh`, `.github/` templates, `CHANGELOG.md`,
`CONTRIBUTING.md`, `SECURITY.md`, and `README.md` — in addition to the
three tasks' listed `owns:` (which overlap on `rust-toolchain.toml`
and `README.md`, also part of this exception). Normal one-task-one-PR
discipline starts at M1.

## Model routing (live)

Dispatcher-driven (`opencode run --model <provider/model>` in detached
worktrees; every run logged to `spiral-wt/_logs/spend.jsonl`): implementation
by tier (standard DeepSeek-first trial since 2026-12-29, heavy Ember;
orchestration Ember 1.1); reviews by risk tier and maker (`reviewers_for` in
`scripts/wave.sh`); model tiers in `agents/toolchain.toml`.
Dormant bot-workflow model pins are not live routing.

## 5. Commands

| Command | What |
|---|---|
| `bash scripts/doctor.sh` | Environment + repo invariant checks |
| `bash scripts/strata-context.sh "<task or query>" [--rerank]` | Advisory Strata retrieval packet (cited candidates; SSOT/audits stay authoritative, SSOT-list fallback) |
| `bash scripts/ci-tier.sh <base> <head>` | CI diff classifier for tiered job steps (M3-16; `--self-test` runs fixture checks) |
| `just check` | fmt + clippy + test + build + audits (the CI gate) |
| `just test-fast <crate> [pattern]` | One crate's tests mid-task |
| `just deny` | `cargo deny check` (licences/advisories) |
| `bash scripts/audit-orphan-exports.sh` | Pub-symbol consumer audit: default gate fails on dead `pub` surface (all module files, any case); `--strict` requires a consumer outside the home crate; `--self-test` runs the fixture self-test (default gate is part of `just check`) |
| `bash scripts/audit-doc-drift.sh` | Checks the docs against the code, tasks and gates (part of `just check`; most of it is in `scripts/doc_drift_facts.py`); its header lists what it covers and what still needs a person |
| `node scripts/audit-contributor-ratchet.mjs` | Contributor anti-slop ratchet vs the base (ADR 0027; tests in `scripts/audit-contributor-ratchet.test.mjs`) |
| `cargo test --workspace` | Full suite |
| `bash scripts/agent.sh usage` | Dispatcher subscription headroom by harness |
| `bash scripts/agent.sh run <task> --agent auto` | Dispatch a task headlessly (see `agents/skills/spiral-task-loop/SKILL.md`) |
| `bash scripts/agent.sh review <pr> --agent auto` | Cross-vendor review; posts the `review/cross-vendor` status |
| `bash scripts/agent.sh ship <pr> --wait` | Merge a gated PR (checks + review + task done) |
| `bash scripts/wave.sh sweep` | One pass over the open PRs: reviews heads without a verdict, merges those labelled `owner:approved`; needs no agent |
| `bash scripts/sweep-timer.sh status` | Hourly timer for the sweep on the owner's Mac (`install`/`uninstall`: ask the owner first) |
| `bash scripts/wave.sh task <id>` | Run one task through review/fix/ship; prints one outcome line |
| `node --test scripts/agent-runner.test.mjs scripts/agent-runner-loop.test.mjs scripts/agent-ship.test.mjs scripts/agent-spend.test.mjs scripts/agent-usage.test.mjs scripts/agent-review-tiers.test.mjs scripts/wave.test.mjs scripts/review-extract.test.mjs` | Dispatcher and wave test suites |

## 6. Rules

- **Ask the owner first** before: downloading or installing software;
  handling secrets or tokens; registering runners; changing repo/org
  settings; force-pushing; deleting branches (including archived ones).
- **The owner works from the GitHub app.** Never hand the owner a
  command to run. An agent runs it, or the step is a tap in the app
  (label, comment, merge, ready for review). A workflow step that
  needs the owner at a terminal is a defect.
- **Agent-agnostic:** the pipeline must work with any agent. No step
  may need one vendor's app, scheduler or model; vendor choices live
  in `agents/toolchain.toml` and `reviewers_for`.
- **Runner safety:** no workflow may run on a self-hosted runner —
  fork-PR code must never execute on the owner's machine. CI uses
  GitHub-hosted ephemeral runners only (fork PRs are safe there). No
  secrets in workflows until an environment-protection design
  exists — the sole exception is the review bot
  (`pr-review.yml`/`label-merge-conflict.yml`, ADR 0029): secrets
  live in the `pr-review` GitHub Environment (main-branch policy),
  are minted as short-lived least-privilege app tokens per step,
  the app token never reaches the reviewer agent process (its
  OpenRouter key is provider auth only; the agent has no shell or
  env-reading tool). Workflow
  permissions are `contents: read` unless a task's `accept:` says
  otherwise.
- GitHub Actions are pinned to commit SHAs (see `ci.yml`); bump
  deliberately, with the version in a comment.
- AU English in docs, comments, and commit messages (`initialise`,
  `behaviour`, `organisation`). `snake_case` functions, `PascalCase`
  types. Prefer `?` over `.unwrap()` in library code (tests exempt).
- No `unsafe` outside `spiral-sandbox-winlaunch` and
  `spiral-socket-handoff` (ADRs 0028, 0039); the drift audit enforces it. Never
  hand-roll cryptographic primitives; wrap vetted crates only.
- A `pub` symbol is not done when it compiles. The default
  orphan-exports gate fails when a `pub` item — lowercase `pub fn`s
  in module files included — is referenced nowhere outside its
  declaration (dead surface). A short explicit baseline in the
  script names the current known-dead exceptions and fails when an
  entry goes stale. `--strict` additionally requires a consumer
  outside the home crate: naming a symbol only in its own crate's
  surface test does not satisfy `--strict`, and the symbols it
  reports are tracked backlog: the consolidation candidates are
  cleared by M2-01, the remainder per-crate by their owning tasks.
- Compliance and performance claims need a harness number (WPT, Test262,
  benches). If no harness produced the number, don't write the claim.
- Spikes stay out of production crates: spike code lives under
  `spikes/` (outside the workspace gate) or is deleted once its ADR
  decides; only the decided outcome lands in a production crate.
- Dependency direction is down-only toward `spiral-core` (with
  `spiral-dom` beneath the engines); an upward edge needs an ADR in
  `docs/decisions/` first.
- Commit format: `type(scope): description` — types `feat`, `fix`,
  `refactor`, `test`, `docs`, `chore`; scopes are crate short-names or
  `workflow`.
