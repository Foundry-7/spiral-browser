# Spiral Browser — Contributing Guide

> The workflow contract is [`AGENTS.md`](AGENTS.md). This file is the
> human-friendly entry point; where the two disagree, `AGENTS.md` wins.
> The June 2026 packet workflow this file used to describe is archived
> under `archive/2026-06-pre-consolidation/`.

## The shape of the work

Spiral is built around in-house engines that bear the Spiral brand:
Fmt (HTML/CSS parsers, `spiral-fmt`), Vortex (JavaScript,
`spiral-vortex`), Gyre (layout, `spiral-gyre`), Filter (content policy,
`spiral-filter`), and Context (capability types, `spiral-context`).
Everything else is plumbing. Current reality per crate — including
known stubs — is in [`docs/architecture.md`](docs/architecture.md);
strategy in [`PLAN.md`](PLAN.md); live status in [`STATE.md`](STATE.md).

## Landing a change (the task loop)

Work is organised as tasks in [`tasks/`](tasks/): one task = one
branch (`task/<id>`) = one worktree = one agent.

1. Pick a `tasks/*.md` file with `status: todo` whose `depends_on` are
   all `done`. Don't freelance outside a task.
2. Claim it: check no `task/<id>` branch or PR exists, set
   `status: claimed` + `branch:` in the task file, push the branch,
   open a draft PR. First branch pushed wins.
3. Work in `../spiral-wt/<id>`, touching only the task's `owns:` paths.
4. Verify: every `accept:` command passes and `just check` is green.
   Never claim a check you didn't run.
5. Record outcomes in the task's Result section. Don't edit `STATE.md`
   in a task PR — the orchestrator updates it once per wave.
6. A different-maker model reviews the PR and posts the
   `review/cross-vendor` status; the owner merges when required checks
   (`check`, `deny`, `review/cross-vendor`) are green.

## Local setup

```bash
bash scripts/doctor.sh   # environment + repo invariants; fix what it names
just check               # fmt + clippy + test + build + audits (the CI gate)
just test-fast spiral-fmt parse   # one crate mid-task
```

Requirements: Rust stable (pinned by `rust-toolchain.toml`), `just`,
`gh`. On the owner's Mac, agent `bin/` folders can shadow `git` with a
broken shim — doctor checks for this.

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
- Compliance/performance claims need a harness number (WPT/Test262/
  benches). No invented targets.
- Commits: `type(scope): description` (`feat`, `fix`, `refactor`,
  `test`, `docs`, `chore` × crate short-name or `workflow`).

## Security reports

See [`SECURITY.md`](SECURITY.md). Do not open public issues for
vulnerabilities.
