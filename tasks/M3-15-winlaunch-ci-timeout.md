---
id: M3-15
title: Winlaunch CI timeout — helper hangs before ready signal on windows-latest
status: done
branch: task/M3-15-winlaunch-ci-timeout
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on: []
owns:
  - crates/spiral-sandbox/src/confinement/spawn.rs
  - crates/spiral-sandbox-winlaunch/src/main.rs
  - crates/spiral-sandbox-winlaunch/tests/winlaunch_spawn.rs
  - tasks/M3-15-winlaunch-ci-timeout.md
  - CHANGELOG.md
accept:
  - "bash scripts/doctor.sh"
  - "just check"
  - "cargo check --locked --target x86_64-pc-windows-msvc -p spiral-sandbox -p spiral-sandbox-winlaunch --all-targets"
  - "CI test-windows job on this PR succeeds (the 4 winlaunch_spawn tests pass)"
---

# M3-15 — Winlaunch CI timeout (windows-latest)

The four `winlaunch_spawn` integration tests
(`crates/spiral-sandbox-winlaunch/tests/winlaunch_spawn.rs`) pass
in ~3s on a native Windows desktop (M2-13 record) but time out
deterministically on GitHub `windows-latest`: the winlaunch
helper never writes its ready file, `spawn_confined` hits its
120s deadline (`spawn.rs`), kills the helper and fails closed.
Reproduced identically on PR #99 branch runs 50613951158 and
50612959347, on `main` run 50614965180, and on its rerun
(attempt 2, 2026-12-20). Everything else in the workspace
passes on Windows. PR #99 merged anyway because
`test-windows` is informational, not a required check
(`ci.yml`).

Root-cause candidates, in order: (1) parallel DACL-write
contention — each spawn uses a fresh AppContainer SID, so the
already-granted fast path never hits and every spawn rewrites
~15 ACLs (`SetNamedSecurityInfoW`) on shared Temp/`D:\a`
ancestors, four helpers at once; (2) AppContainer profile
creation or `CreateProcessAsUserW` stalling on the Server
edition runner. The helper already has trace points
(`SPIRAL_WINLAUNCH_DEBUG`, incl. per-`grant_acl` start lines),
but the parent discards helper stderr on the timeout path, so
CI logs never showed where it hung.

Scope, in order:

1. **Preserve diagnostics:** on the 120s timeout path in
   `spawn.rs`, drain the helper's stderr after killing it and
   include its tail in the typed `Error::Sandbox`, matching the
   other failure paths.
2. **Trace in CI:** set `SPIRAL_WINLAUNCH_DEBUG=1` in the
   integration test's `init()` so helper trace lines reach the
   CI log (forwarded after ready, and now surfaced on timeout).
3. **Serialise the integration tests:** one spawn at a time
   via a static lock in `run_probe`, removing the parallel
   DACL-write contention hypothesis. Test-only change.
4. **Pinpoint then fix:** read the trace from this PR's CI
   `test-windows` job; the last trace line names the stage.
   Apply the targeted fix inside `owns:` (grant scope in
   `main.rs` is the expected landing spot if a specific
   `grant_acl` call is the hang) and re-verify in CI.

Out of scope: changing the per-spawn-profile security design
(ADR 0028) beyond what the trace indicts; making
`test-windows` a required check (owner settings call, recorded
in the Result either way).

## Result

Claimed 2026-12-20. Worktree `spiral-wt/M3-15-winlaunch-timeout`
in the pillar repo (the common-store repo whose other task
worktrees live in `spiral-wt/`); the session's own clone at
`~/Spiral Browser` carries unrelated uncommitted edits and is
left untouched.

Trace evidence (PR #101 CI run 50618378379, first fix commit):
serialising the tests moved the result from 0/4 to 2/4 —
`writes_inside_but_not_outside` and `cannot_reach_loopback`
pass, `cannot_exec_when_forbidden` and `is_really_an_appcontainer`
still time out. Both failing helpers' surfaced stderr ends at
`grant_acl start C:\`: they hang inside the drive-root
traverse grant (the first ancestor chain), while passing
spawns clear it only after ~90s. ACL contention was not the
cause (grants themselves are the stall, at the root only).
`ancestors_of` now stops before the drive/filesystem root —
Everyone-traversable by default, so the best-effort write
there never added anything.

Scope widening recorded per AGENTS.md §4.3: `CHANGELOG.md`
joined `owns:` after the PR template checklist required an
`[Unreleased]` entry; one Fixed bullet, no other change.

Commands run, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo check --locked --target x86_64-pc-windows-msvc -p spiral-sandbox -p spiral-sandbox-winlaunch --all-targets` — clean (both fix commits).
- `cargo clippy --locked --target x86_64-pc-windows-msvc -p spiral-sandbox -p spiral-sandbox-winlaunch --all-targets -- -D warnings` — clean.
- `just check` — ALL GREEN on Mac (fmt, clippy `-D warnings`, full tests, build, orphan-exports + tool-coverage, doc-drift 0 findings), after each fix commit.
- CI run 50618378379 (head `27a6923`): `check`/`deny`/`test-linux`/CodeQL/intake pass; `test-windows` FAIL — 2 passed, 2 failed (505.60s), the trace evidence above.
- CI run 50620440048 (head `f3e6b66`, root-skip fix): **all jobs pass**, incl. `test-windows` (10m24s): `confined_child_is_really_an_appcontainer ... ok`, `cannot_exec_when_forbidden ... ok`, `cannot_reach_loopback ... ok`, `writes_inside_but_not_outside ... ok` (binary 11:50:40–11:51:17, ~37s serialised).

Left open, no silent drops: making `test-windows` a required
check is an owner settings call (it is informational today,
`ci.yml`); the serialised spawn lock and always-on helper
trace in the integration tests stay — both are cheap and the
trace is what localised this. `STATE.md` untouched per
AGENTS.md §4.5 (orchestrator wave update).
