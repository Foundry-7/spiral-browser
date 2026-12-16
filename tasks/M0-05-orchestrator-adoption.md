---
id: M0-05
title: Adopt agent dispatcher and orchestration skills (Miton/Last Light pattern)
status: claimed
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
accept:
  - "node --test scripts/agent-runner.test.mjs scripts/agent-ship.test.mjs scripts/agent-spend.test.mjs scripts/agent-usage.test.mjs scripts/agent-review-tiers.test.mjs scripts/agent-runner-loop.test.mjs"
  - "bash scripts/agent.sh usage"
  - "bash scripts/agent.sh run M1-01 --agent opencode --ignore-budget --dry-run"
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
