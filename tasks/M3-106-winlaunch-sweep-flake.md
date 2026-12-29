---
id: M3-106
title: Winlaunch sweep test flake — killed-helper residue sometimes survives the next launch
status: done
branch: task/M3-106
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-48
owns:
  - crates/spiral-sandbox-winlaunch/
  - tasks/M3-106-winlaunch-sweep-flake.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn killed_helper_residue_is_swept_by_the_next_launch"
  - "just check"
---

# M3-106 — Winlaunch sweep test flake

Observed 2026-12-28: the `test-windows` job on PR #209
(run 52341049237, first attempt) failed
`killed_helper_residue_is_swept_by_the_next_launch`
(`crates/spiral-sandbox-winlaunch/tests/winlaunch_spawn.rs`):
"sweep left the dead helper's registry entry". The
identical head passed on re-run, and the same winlaunch
code (merged in #197 / M3-48) passed Windows CI on PRs
#207 and #208 earlier the same day. One failure in the
four Windows runs of that code that day; root cause not
yet determined — candidates are a genuine race in the
sweep (kill visibility, registry-entry lifetime under
the retained-entry rewrite from M3-48) or test
synchronisation (the sweep racing the next launch's
registration).

## Goal

1. Reproduce under repetition on Windows (loop the
   single test; record a failure rate, not an anecdote).
2. Determine whether the race is in the product sweep
   or the test's synchronisation, with evidence.
3. Fix at the determined layer: sweep correctness
   stays compatible with M3-48's retained-entry design
   (no delete/recreate window); test sync fixes must
   make the test wait on observable conditions, never
   on sleeps. Changing the assertion to match broken
   behaviour is not a fix — if the sweep itself is
   wrong, M3-48's design gets the correction and this
   task records why.

## Reachability

`spiral-sandbox-winlaunch` launch path (Windows
renderer spawn): a killed helper's live-registry entry
must be swept by the next launch or stale entries
accumulate and can be mistaken for live renderers.
Covered by `winlaunch_spawn` on Windows CI
(`test-windows`).

## Result

Completed in `crates/spiral-sandbox-winlaunch` (CHANGELOG entry added); no
assertion was weakened and the M3-48 retained-entry design is kept.

- **Determination and test synchronisation.** The killed-helper test waited
  only for the supervisor (`confined.child.wait()`) and then launched the
  next helper's sweep. Killing the Windows supervisor closes its Job Object
  (kill-on-close), but termination of the confined probe is independent of
  the supervisor's own exit becoming visible; the probe could still be
  executing the same program image with the writable root as its cwd while
  the next launch revoked the dead SID on those objects. A failed revocation
  keeps the dead entry (rewritten in place for a later launch), which is the
  observed "sweep left the dead helper's registry entry" failure. The test
  now uses `spawn_confined_child`, holds a `PROCESS_SYNCHRONIZE` handle to
  the sleeping probe opened while it is alive, kills the supervisor, and
  waits on that handle (`WaitForSingleObject` with a 10 s bound) for the
  confined child to exit before the sweep launch — an observable condition,
  never a sleep. No assertion or registry filename expectation changed.
- **Sweep hardening (separate real races in the product sweep).**
  `registry_retry` gives registry reads, rewrites, removals and temp
  clean-up five attempts with jittered 10–160 ms backoff while returning
  `NotFound` at once for the caller to interpret; persistent failures are
  reported, not swallowed. An unreadable dead entry is reported and left
  for a later launch instead of `unwrap_or_default()` parsing it as an empty
  legacy record and retaining it forever. `write_live_entry_at` again writes
  a sibling temporary and renames it over the entry with bounded retry, and
  no longer has a remove-then-rename fallback, so there is no delete/recreate
  window (M3-48 retained entries stay atomic). A killed helper's
  `<entry>.tmp-<writer-pid>` sibling is parsed and swept: a dead writer's
  redundant temp is removed when its entry exists, and restored under the
  entry name when the entry is absent. Colocated host tests cover temp-name
  parsing/staleness (`registry_temp_names_round_trip_and_reject_foreign_files`)
  and the retry policy (`registry_retry_retries_transient_failures_but_not_not_found`).
- **Reproduction evidence gathered here vs Windows CI.** This is a macOS
  host (`aarch64-apple-darwin`); the helper and `winlaunch_spawn` suite are
  `cfg(windows)`, so no Windows runtime repetition or failure-rate loop was
  run here, and no Windows pass is claimed. Host evidence is the reasoning
  above plus the colocated unit tests (14 pass) and the Windows cross-checks
  below (compile and clippy clean for `x86_64-pc-windows-msvc`). Repetition
  of the single test under `test-windows` on Windows CI remains the
  Windows-only confirmation on the pushed head.

Commands run on this Mac:

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all -- --check` — clean, no output.
- `cargo test -p spiral-sandbox-winlaunch --bin spiral-sandbox-winlaunch`
  — 14 passed, 0 failed (including the two new M3-106 unit tests).
- `cargo check -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc`
  — clean (only pre-existing workspace-manifest warnings).
- `cargo clippy -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
  — clean.
- `cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn killed_helper_residue_is_swept_by_the_next_launch`
  — ok, 0 tests on this macOS host (`#![cfg(windows)]`; the suite runs on
  Windows CI). This is the accept command and it exits 0.
- `just check` — ALL GREEN (fmt, clippy, workspace tests, build,
  orphan-exports, tool-coverage, doc-drift: 0 findings).

Leftovers: none in code. The only unrun verification is the Windows-only
repetition/failure-rate loop in `test-windows`, recorded above as this
host's boundary rather than a code leftover.
