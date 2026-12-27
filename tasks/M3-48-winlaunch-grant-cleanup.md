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
  the same for its ancestor and writable root). By-name roots
  are compared by entry set: the by-name API re-derives the
  auto-inherited representation, which the suite's
  `entry_set_sddl` normalises away; object-only objects keep
  exact comparison.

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
  profile creation, recording the exact profile name and the
  full grant plan (path and write kind per object), and removes
  it only after revocation and profile deletion. Every launch
  sweeps before granting: entries naming a dead helper pid (or
  its own reused pid) have their SID derived from the recorded
  profile name and revoked from the recorded objects this launch
  also touches, using the recorded write kind; the profile and
  entry are retired only once every recorded object has been
  covered (for a recorded by-name grant, by a by-name touch), so
  a disjoint launch retains them instead of stranding grants.
  Entries with no recorded objects (predating recording) are
  swept from the sweeping launch's targets and retained. A pid
  counts as dead only when `OpenProcess` fails with the
  `ERROR_INVALID_PARAMETER` HRESULT (0x8007_0057) or the opened
  process has already signalled exit (`PROCESS_SYNCHRONIZE` plus
  a zero-timeout wait); entries naming live pids are never
  touched. So an object carries dead entries only until a launch
  against it, and each launch leaves its targets with live
  entries only. Covered by
  `killed_helper_residue_is_swept_by_the_next_launch` (supervisor
  killed during a sleeping confined child; new `sleep` probe
  mode).
- **Goal 1 reproduction.** `full_access_list_fails_closed` fills
  a throwaway copy of the probe binary natively until not one
  more entry fits under the 64 KB `AclSize` ceiling (batches
  halve 128 → 1 on refusal; the suite asserts over 65,000
  bytes). The copy lives outside every granted root, so no
  inheriting grant can reach it and the refusal is the program
  grant's. It then asserts a confined launch fails closed with
  a typed error while the unfilled copy launches normally. The
  ceiling figure itself remains reasoned from the format, as
  the task recorded; no harness number is claimed for it.
- Probe gained a `sleep <ms>` mode (test-only binary). The
  native fill uses the crate's existing `windows` dependency;
  no dev-dependency duplicate is declared (it tripped
  cargo-deny's workspace-duplicate ban).

Fix round (review of PR #197 head `6c1f443e` plus the
`test-windows` CI failures on that head):

- Removed the redundant `[target.'cfg(windows)'.dev-dependencies]
  windows` block from the crate manifest (`cargo deny check
  bans` green again; integration tests link the normal
  dependency).
- Fixed `pid_alive` (HRESULT check, exited-process signal) as
  described above — this was why killed-helper sweeps never
  fired and normal teardown relied on them.
- Registry entries now record granted objects and the sweep
  retains uncovered entries/profiles (`sweep_plan`, with
  colocated unit tests for the entry format and coverage
  rules), removing the stranded-grant and cross-test-binary
  sweep races. The exact profile name is read from the file,
  not the sanitised file name.
- `dacl_without_sid` builds its ACL in a 4-byte-aligned
  `Vec<u32>` and preserves the source ACL revision;
  `revoke_acl` verification treats `ERROR_PATH_NOT_FOUND` as
  already revoked; null DACLs satisfy grants consistently in
  the by-name and object-only verifications.
- `fill_acl` steps batch size down to a single entry and the
  filled copy moved outside the writable/readable roots, so
  the full-list refusal is the one under test.
- By-name writable roots are compared by entry set in the
  suite (`entry_set_sddl`): the `test-windows` run showed the
  by-name API re-derives the root's DACL as auto-inherited
  (`D:AI…`, `ID` ACE flags), which is the same entry set with
  a different provenance mark. Object-only objects (ancestor,
  program, moved sibling) keep exact SDDL comparison. The
  killed-helper test also asserts the writable root.

Commands run (this Mac, `aarch64-apple-darwin`; fix round
commands are the final-tree runs):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-sandbox-winlaunch --bin spiral-sandbox-winlaunch`
  — 10 passed (grant-plan order/dedup, ACE match rules, SID
  lengths, ancestor chain, registry names, stale decision,
  live-entry contents round-trip, sweep coverage plan, and the
  deleted-recorded-path coverage added in fix round 2).
- `cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn`
  — ok, 0 tests on this Mac (the file is `cfg(windows)`); the
  Windows suite runs under CI `test-windows`.
- `cargo check -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc`
  — clean (one iteration failed on the `ACE_REVISION`
  constructor's `u32` payload; fixed and re-run clean).
- `cargo clippy -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
  — clean (re-run after `cargo fmt --all`).
- `cargo deny check bans` — `bans ok`, exit 0 (via a Node
  helper under `.agent/` filtering the summary lines).
- `cargo fmt --all` — applied (three formatting hunks in
  `main.rs` from the fix-round edits).
- `just check` — ALL GREEN on the final tree (fmt, clippy,
  workspace tests incl. the 9 winlaunch unit tests and the
  0-test macOS `winlaunch_spawn`, build, orphan-exports and
  doc-drift audits: 0 findings).

Fix round 2 (review REQUEST CHANGES on head `b22571c6` plus the
failed `test-windows` CI run on that head — all nine
`winlaunch_spawn` tests timed out at the parent's 120-second
ready deadline while the helper re-swept an ever-retained
backlog):

- `revoke_object_only` now reads the DACL with `READ_CONTROL`
  first (`object_dacl_carries_sid`) and only requests
  `WRITE_DAC` when the SID is actually present, mirroring
  `revoke_acl_once`: an unwritable system ancestor
  (`C:\Users`) that never received the best-effort grant now
  revokes cleanly instead of failing the sweep's
  `revoked-all` check and blocking the dead launch's
  retirement forever.
- `sweep_plan` takes a missing-path predicate
  (`recorded_path_is_missing`, `symlink_metadata` `NotFound`
  only): a recorded object that no longer exists counts as
  covered, so a `RendererHost` teardown (kill the helper,
  delete the per-renderer scratch root) can no longer leak
  the dead profile and entry forever. The plan also returns
  the still-uncovered recorded objects, and the sweep
  rewrites the retained entry to just those, so covered
  objects stop costing work on later launches — the backlog
  drains monotonically instead of stalling readiness past
  120 seconds on every launch (`sweep_plan_treats_deleted_
  recorded_paths_as_covered`, colocated).
- After granting, the registry entry is rewritten to the
  grants actually made (`rewrite_live_entry`), so a refused
  best-effort grant is never recorded for a later sweep to
  chase. The derive-after-delete comment in the sweep now
  records that deriving a SID from a profile name is
  deterministic and store-independent (the review's nit).
- ADR 0028's M3-48 amendment updated to match.

Fix-round-2 commands run (this Mac; the `cfg(windows)`
integration tests themselves remain CI `test-windows` work —
no Windows host here, and no Windows run is claimed):

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` — applied.
- `cargo test -p spiral-sandbox-winlaunch --bin spiral-sandbox-winlaunch`
  — 10 passed.
- `cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn`
  — ok, 0 tests on this Mac (`cfg(windows)`).
- `cargo check -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc`
  — clean.
- `cargo clippy -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
  — clean.
- `just check` — ALL GREEN on the final tree (fmt, clippy,
  workspace tests incl. the 10 winlaunch unit tests and the
  0-test macOS `winlaunch_spawn`, build, orphan-exports and
  doc-drift audits: 0 findings).

Fix round 3 (review REQUEST CHANGES on head `b76c1c39` plus the
failed `test-windows` run 51919820649 — all nine
`winlaunch_spawn` tests timed out at the parent's 120-second
ready deadline):

- **Retained-entry rewrite in place.** The sweep's retained
  rewrite called `write_live_entry`, which names the file with
  the sweeping helper's own pid: the dead helper's entry kept
  its full target list, a stray `<sweeping-pid>-<profile>.txt`
  leaked per sweep, and covered objects were re-swept on every
  launch (the CI log shows every helper re-sweeping the same
  `1240-…` entries, `revoked-all: true, fully-covered: false`).
  The sweep now rewrites the dead entry in place at
  `dir.join(&name)` via `write_live_entry_at`, narrowed by
  `sweep_retained_after` to the uncovered objects plus any
  target whose revocation failed — a partial sweep keeps only
  its failed target for the next launch instead of restoring
  the whole record (`sweep_partial_failure_keeps_failed_target_
  in_dead_entry`, colocated: one target revokes, one fails, the
  narrowed record sits under the dead helper's file name and
  nowhere else).
- **Sweep cost before readiness.** The sweep runs before the
  ready file while the parent is not yet draining the helper's
  stderr, and it traced per entry (plus per already-revoked
  object): over the never-draining backlog that fills the pipe
  and blocks the helper inside a trace write — every failing
  helper's last trace is mid-sweep at +32 ms — then the parent
  kills it at 120 seconds, leaving its entry to the next sweep.
  The sweep now emits one summary trace after the scan
  (per-target revocation failures still report on stderr) and
  traces object-only revocations only when write work is
  actually needed. By-name revocation also reads before taking
  the DACL lock (`named_dacl_carries_sid`, mirroring the
  object-only path): an already-absent SID revokes with no lock
  wait instead of queueing on the 30-second mutex per dead
  entry per shared object. The concurrent-launch panic
  (`[false, false, false, false]`) was four timed-out spawns
  under the same backlog, not grants revoked from live
  launches. The `DaclLock::acquire` timeout semantics are
  unchanged (verify-and-retry covers a timed-out wait); the
  derive-failure branch now also deletes the profile
  best-effort before dropping the entry. ADR 0028's amendment
  updated to match.

Fix-round-3 commands run (this Mac; the `cfg(windows)`
integration tests themselves only execute on Windows CI — no
Windows host here, and no Windows run is claimed):

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` — applied.
- `cargo test -p spiral-sandbox-winlaunch --bin spiral-sandbox-winlaunch`
  — 11 passed (incl. the new partial-sweep test).
- `cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn`
  — ok, 0 tests on this Mac (`cfg(windows)`).
- `cargo check -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc`
  — clean.
- `cargo clippy -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
  — clean.
- `just check` — ALL GREEN on the final tree (fmt, clippy,
  workspace tests incl. the 11 winlaunch unit tests and the
  0-test macOS `winlaunch_spawn`, build, orphan-exports and
  doc-drift audits: 0 findings).

Fix round 4 (review REQUEST CHANGES on head `a466d6e5` plus the
failed `test-windows` run 51973845227, whose tail shows
`full_access_list_fails_closed` failing with a launch that
unexpectedly succeeded):

- **No stderr before readiness.** Round 3 kept one summary
  trace but left per-target traces in `revoke_acl_once` and
  `revoke_object_only` and per-target failure reports in the
  sweep, all written before the ready file to a pipe the
  parent does not drain until readiness — over a retained
  backlog that fills the 4 KB pipe and deadlocks the helper
  inside a write, past the parent's 120-second deadline. All
  helper diagnostics now go through one buffer
  (`DiagnosticBuffer` in `grant_logic`, with the colocated
  `diagnostic_buffer_holds_lines_until_the_flush` test):
  `trace` lines are stamped as before and held, and the
  sweep's per-target failure reports, the grant loop's
  skipped-grant reports and `revoke_grants`' failure reports
  route through the same buffer instead of `eprintln!`. The
  buffer flushes only after the ready file is published —
  after `OK` in `spawn_suspended` (before the child is
  resumed, when the parent starts draining) and after `ERR`
  in `fail` — and emits immediately afterwards. The sweep
  keeps its single post-scan summary trace, now buffered like
  the rest. ADR 0028's amendment updated to match.
- **`full_access_list_fails_closed` made deterministic.** The
  CI tail records the filled-copy launch succeeding. Two
  paths could admit that, and both are closed: the filler
  entries are now the smallest useful size (one-sub-authority
  SIDs, 20-byte ACEs), so the headroom left when filling
  stops is under 20 bytes and cannot fit a launch entry; and
  the copy now sits beside the probe binary in the target
  directory — the location measured to carry no default
  AppContainer read+execute grant, which is why the helper
  grants the program at all — instead of under `%TEMP%`,
  guarded by `ProbeCopy` so it is removed on every exit path.
  The unfilled control launch is unchanged.
- **Atomic registry rewrite.** `write_live_entry_at` writes a
  sibling temporary (pid-suffixed, never sweepable) and
  renames it over the entry, with a remove-and-rename
  fallback only where the platform refuses to rename over an
  existing file, instead of truncate-then-write in place.

Fix-round-4 commands run (this Mac; the `cfg(windows)`
integration tests themselves only execute on Windows CI — no
Windows host here, no Windows run claimed, and the
`test-windows` outcome on the pushed head remains that job's
to confirm):

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` — applied.
- `cargo test -p spiral-sandbox-winlaunch --bin spiral-sandbox-winlaunch`
  — 12 passed (incl. the new diagnostic-buffer test; the
  atomic rewrite is exercised by the existing partial-sweep
  rewrite test).
- `cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn`
  — ok, 0 tests on this Mac (`cfg(windows)`).
- `cargo check -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc`
  — clean.
- `cargo clippy -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
  — clean (one iteration flagged `map_err` over
  `inspect_err` in the atomic rename; fixed and re-run clean).
- `just check` — ALL GREEN on the final tree (first attempt
  was terminated by the tool harness's 120-second limit
  during the workspace tests; re-run to completion: fmt,
  clippy, workspace tests incl. the 12 winlaunch unit tests
  and the 0-test macOS `winlaunch_spawn`, build,
  orphan-exports and doc-drift audits: 0 findings).

Fix round 5 (review REQUEST CHANGES on head `4df27619` plus the
failed `test-windows` run 52081787672 — eight passed, and
`full_access_list_fails_closed` panicked because the launch
against the filled copy unexpectedly succeeded):

- **Diagnosis.** Both candidate paths from the review were
  present, and the code settled which carried the launch. The
  program target in `grant_targets` was `fatal: false`, like the
  ancestor traverse grants, and the setup grant loop reported a
  refused non-fatal grant and launched anyway — so on the filled
  copy the program grant was refused (the list is full), skipped,
  and the child still ran. It could run because the copy carries
  the target directory's inherited entries, which include a
  default read+execute grant an AppContainer token can execute
  through on the CI runner. Fix round 4's claim that binaries in
  the target directory carry no such default grant is withdrawn:
  a filled copy launching with its explicit grant refused is the
  evidence against it, and ADR 0028's amendment is corrected to
  match.
- **Program grant is now fatal.** The program target in
  `grant_targets` is `fatal: true`, and the setup comments record
  why: a launch whose program grant could not be added fails
  closed with a typed error before process creation, for the
  real binary path too, instead of proceeding on whatever
  default access the binary happens to carry. The ancestor
  traverse grants stay best-effort (system ancestors are
  Everyone-traversable by default; a refused traverse there
  changes nothing beyond defaults). The colocated host-runnable
  `grant_targets_mirror_the_launch_grants_in_order` test now
  expects the program target fatal, pinning the behaviour at
  the layer this Mac can execute.
- **Test copy made explicit.** `full_access_list_fails_closed`
  now strips the copy's inherited entries (`icacls
  /inheritance:r`) before the control launch, so no default
  grant reaches the copy and the control succeeds only because
  the helper granted the program; the filled launch then fails
  at the fatal program grant regardless of any default. The
  20-byte filler sizing from fix round 4 is unchanged, as is the
  copy's location beside the probe.

Fix-round-5 commands run (this Mac; the `cfg(windows)`
integration tests themselves only execute on Windows CI — no
Windows host here, no Windows run claimed, and the
`test-windows` outcome on the pushed head remains that job's
to confirm):

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` — applied.
- `cargo test -p spiral-sandbox-winlaunch --bin spiral-sandbox-winlaunch`
  — 12 passed (incl. the updated grant-plan test expecting a
  fatal program target).
- `cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn`
  — ok, 0 tests on this Mac (`cfg(windows)`).
- `cargo check -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc`
  — clean.
- `cargo clippy -p spiral-sandbox-winlaunch --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
  — clean.
- `just check` — ALL GREEN on the final tree (fmt, clippy,
  workspace tests incl. the 12 winlaunch unit tests and the
  0-test macOS `winlaunch_spawn`, build, orphan-exports and
  doc-drift audits: 0 findings).

Not run here: the Windows integration tests themselves (no
Windows host available in this worktree). They are
cross-checked for compilation above and are the `test-windows`
CI job's to execute on the pushed head; the Result claims no
Windows run. The `deny` CI job likewise re-executes the bans
check above.

Leftovers: none. The residual documented in the ADR amendment
(entries on objects no later launch touches, until one does —
with the dead launch's registry entry and profile retained
until a launch covers every recorded object) is the bound the
sweep implements, not unwired work.
