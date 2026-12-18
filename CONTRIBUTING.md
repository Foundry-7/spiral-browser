# Spiral Browser — Contributing Guide

> The workflow contract is [`AGENTS.md`](AGENTS.md). This file is the
> human-friendly entry point; where the two disagree, `AGENTS.md` wins.
> The June 2026 packet workflow this file used to describe is archived
> under `archive/2026-06-pre-consolidation/`.

## The shape of the work

Spiral is a principled, independent browser engine in safe Rust
(ethos and the three pillars are in [`PLAN.md`](PLAN.md) — read them
before proposing engine work; pillars are claimed only as far as
harness measurements support them). Custom engines bear the Spiral
brand: Fmt (HTML/CSS parsers, `spiral-fmt`), Vortex (JavaScript,
`spiral-vortex`), Gyre (layout, `spiral-gyre`), Filter (content
policy, `spiral-filter`), and Context (capability types,
`spiral-context` — internal discipline only, not a security boundary,
per ADR 0008). Everything else — including the origin-partitioned
storage suite (`spiral-storage`) — is plumbing, and should stay boring
and small. Current reality per crate, including known stubs, is in
[`docs/architecture.md`](docs/architecture.md); live status in
[`STATE.md`](STATE.md).

## Landing a change (the task loop)

Engine work is organised as tasks in [`tasks/`](tasks/): one task =
one branch (`task/<id>`) = one worktree = one agent.

1. Pick a `tasks/*.md` file with `status: todo` whose `depends_on` are
   all `done`, and whose `owns:` paths don't overlap a claimed task.
2. Claim it: check no `task/<id>` branch or PR exists, set
   `status: claimed` + `branch:` + `agent:` in the task file, push the
   branch, open a draft PR. First branch pushed wins.
3. Work in `../spiral-wt/<id>`, touching only the task's `owns:` paths.
   If you must go outside them, stop and record why in the task file.
4. Verify: every `accept:` command passes and `just check` is green.
   Never claim a check you didn't run.
5. Record outcomes in the task's Result section (exact commands and
   outcomes). Don't edit `STATE.md` in a task PR — the orchestrator
   updates it once per wave.
6. A different maker's model reviews the PR and posts the
   `review/cross-vendor` status on the exact head;
   `bash scripts/agent.sh review <pr> --agent auto` runs that review
   headlessly and posts the verdict for you (the PR needs a
   `vendor:<maker>` label so the runner can pick a different maker).
   Every new head — including an update from `main` — needs a fresh
   review; a cheap reviewer suffices for update-only heads.
7. Merge only when the required checks (`check`, `deny`,
   `review/cross-vendor`) are green:
   `bash scripts/agent.sh ship <pr> --wait` re-runs every gate against
   the live head and merges the exact reviewed commit. Agents never
   merge red required checks; nobody force-pushes `main`.

**Non-task track.** Maintenance that is not engine work — CI and
tooling fixes, documentation refreshes, dependency bumps (including
Dependabot PRs, which sometimes need a code fix commit when an API
moves) — lands the same way minus the task file: a plain branch
(e.g. `docs/<topic>`, `orchestrator/<topic>`), the same required
checks, and the same cross-vendor review. If a change turns out to
need engine behaviour, stop and pick up or file a task instead.

## Local setup

```bash
bash scripts/doctor.sh   # environment + repo invariants; fix what it names
just check               # fmt + clippy + test + build + audits (the CI gate)
just test-fast spiral-fmt parse   # one crate mid-task
```

Requirements: Rust stable (pinned by `rust-toolchain.toml`), `just`,
`gh`. The headless agent runner (`scripts/agent.sh`) additionally
needs `node`; building and testing the browser does not. Doctor also
checks that `git` resolves to the system binary rather than an agent
`bin/` shim ahead of it on `PATH`.

CI runs on GitHub-hosted standard runners (free for public
repositories): `check` on macOS, `deny`/`test-linux` on Linux,
`test-windows` on Windows. Fork PRs run safely on the ephemeral VMs.
See `.github/workflows/ci.yml`.

## Code conventions

- AU English in code, docs, and commits. `snake_case` / `PascalCase`.
- Prefer `?` over `.unwrap()` in library code.
- No `unsafe` in engine crates. Never hand-roll cryptography.
- A `pub` symbol needs a consumer outside its crate, not just a test
  that names it.
- Compliance/performance/memory/security claims need a harness number
  (WPT/Test262/benches) with method and date attached. No invented
  targets; vendor numbers are labelled as vendor numbers. Novelty
  claims ("first", "no shipped browser does this") must be scoped and
  dated against prior art (ADR 0008) — when in doubt, downgrade the
  claim.
- Dependencies point down-only toward `spiral-core` (with
  `spiral-dom` beneath the engines). An upward edge needs an ADR in
  `docs/decisions/` first.
- Commits: `type(scope): description` (`feat`, `fix`, `refactor`,
  `test`, `docs`, `chore` × crate short-name or `workflow`).

## Security reports

See [`SECURITY.md`](SECURITY.md). Do not open public issues for
vulnerabilities.
