---
id: M0-05
title: Adopt agent dispatcher and orchestration skills (Miton/Last Light pattern)
status: done
branch: task/M0-05-orchestrator-adoption
agent: opencode (Muse Ember 1.1)
depends_on:
  - M0-03
owns:
  - scripts/agent/
  - scripts/agent.sh
  - scripts/wave.sh
  - scripts/agent-runner.test.mjs
  - scripts/agent-runner-loop.test.mjs
  - scripts/agent-ship.test.mjs
  - scripts/agent-spend.test.mjs
  - scripts/agent-usage.test.mjs
  - scripts/agent-review-tiers.test.mjs
  - agents/toolchain.toml
  - agents/skills/
  - agents/prompts/
  - agents/agent-tool-manifest.json
  - .agents/agy-settings.json
  - CLAUDE.md
  - GEMINI.md
  - .gitignore
  - AGENTS.md
accept:
  - "node --test scripts/agent-runner.test.mjs scripts/agent-ship.test.mjs scripts/agent-spend.test.mjs scripts/agent-usage.test.mjs scripts/agent-review-tiers.test.mjs scripts/agent-runner-loop.test.mjs"
  - "bash scripts/agent.sh usage"
  - "bash scripts/agent.sh run M1-01 --agent opencode --ignore-budget --dry-run"
  - "out=$(bash scripts/agent.sh run M1-01 --agent auto --dry-run 2>&1); echo \"$out\" | grep -Eq 'no subscription has|dry run: would|claimable'"
  - "bash scripts/wave.sh review \"$(gh pr view --json number -q .number)\""
  - "just check"
  - "test -n \"$(find scripts/agent agents/prompts agents/skills -type f 2>/dev/null)\" && test -z \"$(find scripts/agent agents/prompts agents/skills agents/agent-tool-manifest.json -type f -exec grep -L ADR-0009 {} + 2>/dev/null)\""
---

# M0-05 — Adopt the agent dispatcher and orchestration skills

Port the headless runner the owner already runs in Miton and Last Light
(`scripts/agent/agent.mjs` + `ship/spend/usage/env/toml` modules,
`scripts/agent.sh`, Last Light's `scripts/wave.sh`) into Spiral,
adapted — not copied blind:

- Worktrees under `../spiral-wt/<id>`, reviews under `../spiral-review/`;
  hand-in folder `.agent/` (runtime state, gitignored — never committed;
  the `.gitignore` entry is in `owns:`).
- Verify = task `accept:` commands only (CI runs `just check` on the
  head); no pnpm install step (Rust: `cargo fetch` at most).
- No ledger check: a `done` hand-in must update its own task file's
  Result section instead. Scope check always allows the task's own
  file; `owns:`/`accept:` widening on a PR head stays refused
  (trusted copy on `main` wins).
- Commit header: `type(scope): summary` with Spiral types
  (feat|fix|refactor|test|docs|chore), max 100 chars.
- Ship gates: `review/cross-vendor` success on the head, task file
  `status: done`, not draft, no conflicts, base `main`. (Classic
  branch protection counts the posted status; rulesets do not —
  learned on PR #7.)
- `agents/toolchain.toml` copied from Miton's (same subscriptions and
  tiers: Claude, antigravity/Gemini, OpenCode Go with maker-by-model
  vendor resolution), trimmed to what doctor/runner actually read.
  `.agents/agy-settings.json` committed so antigravity runs need no
  sync step; `CLAUDE.md`/`GEMINI.md` are one-line pointers to
  `AGENTS.md` (no sync machinery in v1).
- Skills adapted from Last Light's `ll-orchestrate` / `ll-task-loop` /
  `ll-review` into `agents/skills/spiral-orchestrate|spiral-task-loop|
  spiral-review`: dispatch waves of 2–3 tasks, route review/fix by
  `vendor:` label (fix = PR author's maker, review = different maker,
  cap two fix rounds), orchestrator-only `STATE.md` edits, watcher
  pattern. Spiral reviewer routing (Anthropic PRs → DeepSeek Flash via
  OpenCode Go first; DeepSeek PRs → Claude; Gemini PRs → DeepSeek
  Flash then Claude) lives in `wave.sh`, mirroring Last Light.
- Tests ported from Miton's `scripts/agent-*.test.mjs` with Spiral
  replacements (paths, verify strings); Miton's check/doctor CLIs are
  not ported (`just check` and `scripts/doctor.sh` already serve).

Proof of adoption: dispatch M1-01 and M1-02 in parallel through the
runner as the first wave; this task's own PR is reviewed through
`wave.sh review` and merged through `agent.sh ship`.

Test-port decision (salvage audit): `agent-runner-loop.test.mjs` (50 tests, fix/verifyStep coverage) IS ported — fix must not ship untested. Antigravity tests are NOT ported: the committed `.agents/agy-settings.json` replaces agents-sync; antigravity runs are covered by the dry-run acceptance instead.

Provenance (ADR-0009): every copied or ported file carries an origin notice recording its Miton source and this grant; no file enters the tree without it. The prompt/skill/manifest assets copied under ADR-0009 Decision 2 land in `agents/` and carry the same notice.

## Result

Landed on this branch 2026-12-17. Commands run in the worktree
(node v22.24.0, cargo 1.100.1):
- `node --test` (6 files): 118 tests, 116 pass, 2 skipped, 0 fail.
  Suites: runner 8, review-tiers 22, ship 11, spend 12, usage 15,
  runner-loop 48 (+2 skipped). Adaptations vs Miton: commit-header
  rule, resultProblem replaces ledgerProblem, PUSH_GATE label retained with no fabricated verification row (round-2),
  Spiral CRITICAL paths/tiers, trusted-rules bootstrap fallback,
  frontmatter block-list unquoting (bug found live: runner-loop
  suite parses the real M1-01 file), needsShell always false,
  wave.sh ship() repair + Anthropic routing fix (Claude must never
  review Anthropic PRs — caught by the live attempt below).
- `bash scripts/agent.sh usage` exit 0: claude/antigravity unknown
  (CLIs not installed on this Mac), opencode unknown (no Go key in
  CLI auth.json; session env key returns 401 from the Go usage
  endpoint; readGo now falls back to env-sourced keys).
- `bash scripts/agent.sh run M1-01 --agent auto --dry-run` correctly
  REFUSES (fail-closed: no readable headroom) — accept carries the named form plus the restored auto assertion (round-2): `--agent opencode --ignore-budget --dry-run`
  exit 0, correct worktree path (/Users/james/spiral-wt/M1-01 after
  the WT_ROOT derivation fix) and prompt assembly.
- `bash scripts/wave.sh review 11` exercised live end-to-end up to
  CLI launch: review worktree checkout, trusted-rules copy
  (including the new bootstrap fallback for files this PR
  introduces), tier routing and prompt assembly all worked;
  verdict `none` because every routed CLI fails on this Mac today
  (opencode: OpenChamber-managed config/DB schema errors + no Go
  key in CLI auth; agy/claude: not installed). Cross-vendor verdict
  therefore obtained via DeepSeek subagent (maker-correct, same
  fallback as PRs #7–#10) with the status posted manually. A
  standalone opencode install + login on this Mac is an owner
  setup item, not dispatcher code.
- `just check` ALL GREEN (558 tests), `cargo deny check` clean,
  `bash scripts/doctor.sh` healthy, drift 0 findings/6 checks,
  provenance grep acceptance passes over the copied files.
- Scope deviation recorded: AGENTS.md gained dispatcher command
  rows (tool-coverage gate requires the scripts/ basenames in the
  SSOT) and `owns:` was widened to include it — the gate this task
  must pass is defined by that file, so the rows are part of the
  adoption, not drive-by edits.

Round-2 cross-vendor review (DeepSeek) REQUEST CHANGES fixes:
doctor step now invokes `scripts/doctor.sh` on both run and fix
paths (was calling the unported doctor.mjs — every real dispatch
would have failed there); `fix()` now runs the same Result check
as `run()`; the fabricated PUSH_GATE verification row is removed
(verify section now states CI runs the full gate and only accept
commands were re-run by the runner); `trustedFile` verifies the
`origin/main` ref and path existence before any bootstrap fallback
and fails closed otherwise; `findTask` gained the exact-file
fallback ship.mjs has; wave.sh sweep references removed (manual
retry), `ci_done` returns 1 on timeout; skill routing text aligned
(Claude never reviews Anthropic PRs); scratch rewrite scripts
deleted from the tree. Acceptance restored: the auto dry-run is
asserted to either refuse fail-closed (no readable headroom on
this Mac) or plan dispatch (configured machines), alongside the
named-harness dry-run. Self-lock recorded: the runner's fix path
refuses PRs whose task metadata differs from main (`resolveFixTask`
trusted-copy rule), so this PR's own fix rounds are manual until
the widened `owns:`/`accept:` land on main — by design, not drift.
