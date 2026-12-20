---
id: M3-16
title: Tiered CI — path-aware fast paths for docs/script PRs, scoped platform jobs
status: claimed
branch: task/M3-16-ci-tiered-paths
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on: []
owns:
  - .github/workflows/ci.yml
  - scripts/ci-tier.sh
  - AGENTS.md
  - CHANGELOG.md
  - tasks/M3-16-ci-tiered-paths.md
accept:
  - "bash scripts/ci-tier.sh --self-test"
  - "actionlint .github/workflows/ci.yml"
  - "bash scripts/doctor.sh"
  - "just check"
  - "CI on this PR: changes job classifies full (base has no classifier yet — by design); tiering takes effect from the next PR after merge, verified there"
---

# M3-16 — Tiered CI fast paths

Every PR currently runs the full workspace suite on every
platform: the required macOS `check` job plus `test-linux` and
`test-windows` (~10–13 min each in wall-clock). For a
docs-only ticket PR or a workflow/script chore PR (e.g. #102,
a shell script and markdown, whose Rust tree was identical to
already-green `main` after merging main in) that proves
nothing new — the Rust tree did not change. The always-run
design was deliberate (path-filtered required checks can
deadlock branch protection), so this task keeps every job
always reporting under its existing name and makes the heavy
*steps* conditional instead.

Design: `scripts/ci-tier.sh` classifies the diff
(`git diff --name-only <base> <head>`) into

- `tier=full|script|docs` — `docs` when every changed file is
  markdown or under `docs/`/`tasks/`; `script` when no Rust
  or manifest file changed; `full` otherwise (unknown paths
  classify conservatively as `full`).
- `rust=true|false` — any `crates/`, `tests/`, `benches/`,
  `Cargo.toml`/`Cargo.lock`, `deny.toml`, `rust-toolchain.toml`.
- `manifests=true|false` — `Cargo.toml`/`Cargo.lock`/`deny.toml`
  (gates the `deny` job's install + check).
- `windows_full` / `linux_full` — platform-relevant Rust paths
  (sandbox applicators + IPC + browser shell, network/DNS for
  Linux, or `ci.yml` itself). Non-relevant Rust diffs run a
  targeted `cargo check` on that platform instead of the full
  test suite; non-Rust diffs run the job's audits only.

Job behaviour by tier:

- `check` (required): `full` = today's steps unchanged.
  `script` = audits + the node dispatcher test suites.
  `docs` = audits only. Toolchain/cache steps run only when
  `rust=true`. The job always reports as `check`.
- `deny` (required): install + `cargo deny check` only when
  `manifests=true`; otherwise a notice step. Always reports.
- `test-linux` / `test-windows` (informational): audits
  always; full `cargo test --workspace` only when the
  platform flag is set; targeted `cargo check` when Rust
  changed but the platform flag is not.

`workflow_dispatch` and unresolvable bases classify as
`full` (fail toward more testing, never less). Pushes to
`main` diff `before..after`.

The classifier runs from the **base** ref on PRs (`git show
<base>:scripts/ci-tier.sh`), never the head copy: a PR head
must not be able to edit the classifier to skip its own
required `check` suite. Where the base has no classifier yet
(this PR), PRs classify `full`; pushes to `main` (trusted,
post-merge) may use the head copy. Tiering therefore takes
effect from the first PR after this one merges.

Out of scope: making the platform jobs required checks (owner
settings call); caching changes; splitting `check` into
separate required contexts.

`AGENTS.md` joined `owns:` for the §5 command-table row (the
tool-coverage audit requires every `scripts/` tool to be
named there), recorded here per AGENTS.md §4.3. Note PR #102
also adds a §5 row (strata-context) from a stale base —
whoever merges second resolves a trivial table conflict.

## Result

Claimed 2026-12-20, based on `main` @ `aaa817f` (post-#101).
Worktree `spiral-wt/M3-16-ci-tiered` in the pillar repo.
