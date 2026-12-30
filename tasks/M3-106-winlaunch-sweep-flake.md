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

## Integration sketch

`RendererHost::ensure_renderer` (`crates/spiral-browser/src/renderer_host.rs`)
spawns each renderer through
`spiral_sandbox::confinement::spawn::spawn_confined_child`, which launches
`spiral-sandbox-winlaunch`; `setup_appcontainer` in
`crates/spiral-sandbox-winlaunch/src/main.rs` calls `sweep_stale_grants`
before registering the new launch's registry entry and granting its objects.
Boundary crossed: browser process -> sandbox supervisor -> Windows
filesystem ACLs on the renderer's scratch root, profile directory and program
binary, plus the live registry directory under `%TEMP%`. Policy: only a
launch whose registry entry names a proven-dead helper pid (or the sweeping
process's own reused pid) may have its recorded SID revoked; live helpers'
entries and foreign files are untouched, transient sharing failures are
retried and reported rather than swallowed, and an orphaned temporary is
promoted only when its completeness trailer validates (incomplete ones are
quarantined and reported).

## Reachability

`spiral-sandbox-winlaunch` launch path (Windows
renderer spawn): a killed helper's live-registry entry
must be swept by the next launch or stale entries
accumulate and can be mistaken for live renderers.
Covered by `winlaunch_spawn` on Windows CI
(`test-windows`).

## Result

**Windows repetition evidence (2026-12-30):** the kept repetition test
`killed_helper_residue_repeats_without_flake` runs 300 fresh iterations of
the killed-helper scenario per Windows CI run and prints
`M3-106 repetition: N of 300 killed-helper iterations failed` to the job
log. Pre-fix baseline (scratch branch from `main` with only the loop
harness, run 52664278775, `test-windows` success): **0 of 300 failed**.
Fixed head `56979c8` (run 52664282514, `test-windows` and the whole CI
run success): **0 of 300 failed**. Earlier 20-iteration runs of the same
harness (exact registry-entry tracking) gave 0/20 pre-fix and 0/20 fixed.
The historical one-off failure did not reproduce under repetition on
either head, so the measured before and after rates are equal and the
root-cause determination rests on the code reasoning below plus the
review-driven sweep hardening, not on a reproduced failure; no post-fix
improvement is claimed statistically.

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
- **Sweep hardening (fix round after review at `3c6971d`).** Registry entries
  now carry a completeness trailer appended by `format_live_entry` (body
  byte length and FNV-1a-64 checksum), and `live_entry_is_complete` validates
  it before an orphaned temporary can be promoted. Stale temporaries are
  swept in a separate first phase (`sweep_registry_temps`) before entries
  are rescanned and processed, so a base entry retired in the same launch
  cannot be resurrected by its temporary: a stale temp whose base exists is
  removed, a complete orphan is promoted for the entry pass, and an
  incomplete orphan (including an empty prefix or truncated body) is renamed
  to `<temp>.invalid` and reported instead of becoming the authoritative
  grant record. `registry_retry` gives registry reads, rewrites, removals
  and temp clean-up five attempts with jittered 10–160 ms backoff while
  returning `NotFound` at once for the caller to interpret; persistent
  failures are reported, not swallowed. An unreadable dead entry is reported
  and left for a later launch instead of `unwrap_or_default()` parsing it as
  an empty legacy record and retaining it forever. `write_live_entry_at`
  writes a sibling temporary and renames it over the entry with bounded
  retry, with no remove-then-rename fallback, so there is no
  delete/recreate window (M3-48 retained entries stay atomic). Colocated
  host tests cover trailer completeness/truncation, temp-before-base
  ordering with both a base and its stale temp
  (`sweep_removes_stale_temp_before_retiring_its_base_entry`),
  complete-orphan promotion plus truncated/empty-temp quarantine
  (`sweep_promotes_only_complete_orphan_temps_and_quarantines_truncated_ones`),
  temp-name parsing/staleness (`registry_temp_names_round_trip_and_reject_foreign_files`)
  and the retry policy
  (`registry_retry_retries_transient_failures_but_not_not_found`).
- **Host vs Windows evidence.** This is a macOS host; the helper and
  `winlaunch_spawn` suite are `cfg(windows)`, so the local commands below
  run zero tests of the suite. The repetition harness and the fixed code
  ran on Windows CI (`test-windows`): 0/300 pre-fix and 0/300 post-fix
  (runs 52664278775 and 52664282514, see the evidence paragraph above).
  Host evidence is the reasoning above plus the colocated unit tests
  (16 pass) and the Windows cross-checks below (compile and clippy clean
  for `x86_64-pc-windows-msvc`).

Commands run on this Mac:

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all -- --check` — initially reported formatting diffs; after
  `cargo fmt --all`, `just check` confirmed formatting clean.
- `cargo test -p spiral-sandbox-winlaunch --bin spiral-sandbox-winlaunch`
  — 16 passed, 0 failed (including the new M3-106 temp-order and
  truncated-temp tests).
- `cargo check -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc`
  — clean (only pre-existing workspace-manifest warnings).
- `cargo clippy -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
  — clean.
- `cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn killed_helper_residue_is_swept_by_the_next_launch`
  — ok, 0 tests on this macOS host (`#![cfg(windows)]`; the suite runs on
  Windows CI). This is the accept command and it exits 0.
- `just check` — ALL GREEN (fmt, clippy, workspace tests, build,
  orphan-exports, tool-coverage, doc-drift: 0 findings).

Leftovers: none in code. The original one-off Windows failure was not
reproduced by the 300-iteration loop on either head; the repetition test
`killed_helper_residue_repeats_without_flake` now runs 300 iterations on
every `test-windows` run so a recurrence shows up as a rate.
