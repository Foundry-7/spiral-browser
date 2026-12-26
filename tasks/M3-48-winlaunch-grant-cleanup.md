---
id: M3-48
title: Remove the access entries each confined Windows launch leaves behind
status: done
branch: task/M3-48
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-35
owns:
  - crates/spiral-sandbox-winlaunch/
  - docs/decisions/0028-windows-confinement-helper.md
  - tasks/M3-48-winlaunch-grant-cleanup.md
accept:
  - "cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn"
  - "just check"
---

# M3-48 — Remove the access entries each confined Windows launch leaves behind

Found while reading the helper for M3-35. Every launch uses a new
AppContainer SID and adds an entry for it to each ancestor folder
and to the renderer binary. Nothing removes them (ADR 0028 records
that they persist). The profile is deleted, so the entries grant
nothing to anyone else, but they pile up. A Windows access list is
limited to 64 KB, roughly 1,300 of these entries. Past that, the
grant on the binary should fail and launches with it. **This limit
is reasoned from the format, not reproduced.**

## Goal

1. Reproduce: fill a test binary's access list and record what a
   confined launch does.
2. Remove this launch's entries when the child exits, and bound what
   a killed helper leaves behind.
3. Two helpers editing the same access list at once must not lose
   each other's entry (read, change and write are separate steps).

## Integration sketch

`RendererHost` → `spawn_confined` → `spiral-sandbox-winlaunch`
(`setup_appcontainer`, then the exit path in `run_inner`). The
boundary is the child's file access; removal may only touch entries
for the launch's own SID.

## Reachability

Every confined launch on Windows: `RendererHost` →
`spawn_confined` (`spiral-sandbox`) → the
`spiral-sandbox-winlaunch` supervisor. In the helper,
`setup_appcontainer` sweeps dead launches' residue from the
shared grant plan's targets, registers this launch, then grants
from that plan; `run_inner`'s exit path revokes exactly the
recorded grants, then retires the profile and registry entry.
The revocation, lock and sweep are all on that existing call
path — nothing new to wire.

## Verification

- Repeated launches leave the access lists of the binary and the
  ancestors as they were (`repeated_launches_leave_access_lists_as_they_were`;
  the updated `ancestor_grants_do_not_walk_the_subtree` asserts
  the same for its ancestor and writable root).

## Result

Implemented in `crates/spiral-sandbox-winlaunch` (ADR 0028
amended; changelog entry added):

- **Exit revocation.** One shared plan (`grant_logic::grant_targets`)
  lists every object a launch grants, in grant order, with its
  write kind (by-name for roots, object-only for ancestors and
  the program), rights and fatality. Setup records the grants
  made; `run_inner` revokes them when the child exits (and setup
  revokes on its own failure paths), by rebuilding each DACL
  without this launch's ALLOW entries for its SID — every other
  ACE byte-for-byte, order included — through the same kind of
  API that granted it. A missing object counts as revoked. A
  failed revocation is reported on stderr, keeps the profile
  and registry entry for the next sweep, and never masks the
  child's exit code. The plan, ACE-byte rules and registry-name
  rules are platform-independent (`grant_logic`, gated to
  Windows/test builds) with colocated unit tests.
- **Concurrent-edit safety.** Grant and revoke run under a
  named mutex (`Local\SpiralWinlaunchDacl-v1`, 30 s wait) so
  cooperating helpers serialise their read-modify-writes, and
  every write is verified by re-reading the DACL; a lost update
  (e.g. from a writer in another session) is retried with
  backoff, five attempts. Covered by
  `concurrent_launches_keep_each_others_grants` (four parallel
  launches, one root and binary).
- **Killed-helper bound.** Each helper registers
  `%TEMP%\spiral-winlaunch-live\<helper-pid>-<profile>.txt` at
  profile creation and removes it only after revocation and
  profile deletion. Every launch sweeps before granting: entries
  naming a dead helper pid (or its own reused pid) have their
  SID derived from the profile name and revoked from this
  launch's targets, then profile and entry retired; entries
  naming live pids are never touched. So an object carries dead
  entries only until the next launch against it, and each launch
  leaves its targets with live entries only. Covered by
  `killed_helper_residue_is_swept_by_the_next_launch` (supervisor
  killed during a sleeping confined child; new `sleep` probe
  mode).
- **Goal 1 reproduction.** `full_access_list_fails_closed` fills
  a throwaway copy of the probe binary natively to over 60,000
  bytes of foreign ACEs (near the 64 KB `AclSize` ceiling) and
  asserts a confined launch then fails closed with a typed
  error while the unfilled copy launches normally. The ceiling
  figure itself remains reasoned from the format, as the task
  recorded; no harness number is claimed for it.
- Probe gained a `sleep <ms>` mode (test-only binary). Dev-only
  `windows` dependency added for the native fill.

Commands run (this Mac, `aarch64-apple-darwin`):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-sandbox-winlaunch --bin spiral-sandbox-winlaunch`
  — 7 passed (grant-plan order/dedup, ACE match rules, SID
  lengths, ancestor chain, registry names, stale decision).
  One initial failure was an arithmetic slip in my own new
  test's expected SID length; fixed and re-run green.
- `cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn`
  — ok, 0 tests on this Mac (the file is `cfg(windows)`); the
  Windows suite runs under CI `test-windows`.
- `cargo check -p spiral-sandbox-winlaunch --tests --target x86_64-pc-windows-msvc`
  and `cargo clippy -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc`
  — clean, no errors or warnings in this crate.
- `cargo clippy -p spiral-sandbox-winlaunch --all-targets` (host) — clean.
- `bash scripts/audit-doc-drift.sh` — 0 findings.
  `bash scripts/audit-orphan-exports.sh` — OK (winlaunch has no
  lib surface; audited as binaries).
- `just check` — ALL GREEN (run again on the final tree before
  hand-in).

Not run here: the Windows integration tests themselves (no
Windows host available in this worktree). They are
cross-checked for compilation above and are the `test-windows`
CI job's to execute; the Result claims no Windows run.

Leftovers: none. The residual documented in the ADR amendment
(entries on objects no later launch touches, until one does) is
the bound the sweep implements, not unwired work.
