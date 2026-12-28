# ADR 0028 — Windows confinement applicator: dedicated winlaunch helper crate (AppContainer + Job Object)

- **Date:** 2026-12-20
- **Status:** Accepted (implemented on branch `task/M2-13-windows` for owner review; not yet merged)
- **Task:** M2-13 follow-up (Windows kernel applicator half), from `tasks/M2-13-hybrid-isolation-sandbox.md` leftovers
- **Extends:** ADR 0008 (hybrid isolation), M2-13 (Seatbelt applicator, spec-as-data for Windows)
- **Evidence:** probe log `track2-probe-gate.log` (session logs, not committed); `crates/spiral-sandbox-winlaunch/tests/winlaunch_spawn.rs`

## Context

M2-13 shipped the Windows rendering as reviewed spec-as-data
(`WindowsJobSpec`, `RestrictedTokenSpec`) with `spawn_confined`
failing closed on every non-macOS target, because applying it
needs Win32 FFI and AGENTS.md §6 bars `unsafe` in engine crates.
This follow-up was asked to make `spawn_confined` real on Windows
with tests proving the macOS-shaped denials: no writes outside
the scratch root, no loopback reachability, no child processes
when the profile forbids them.

Two hypotheses were measured against the real machine (Windows 11
Home build 26300, Ryzen 5 5600X, native MSVC) before any design
commitment, using a throwaway probe mode of the helper described
below:

1. **Job Object + restricted token alone.** The job limits took
   effect exactly as specified (echo ran; `exec-child` under
   `ACTIVE_PROCESS=1` failed with os error 1816 and succeeded
   under a limit of 8). But the same confined child **wrote
   outside its scratch root** (exit 0, file created) and
   **connected to a loopback listener** (exit 0, accepted). This
   is the expected semantics: a restricted token keeps the user's
   SID and therefore their ACL rights, and neither mechanism has
   filesystem or network denial in its vocabulary. The M2-13 spec
   fields alone cannot pass the required tests.
2. **AppContainer token + Job Object.** With a real AppContainer
   token (verified in-process via `TokenIsAppContainer = 1` and
   the derived AppContainer SID; a `whoami /groups` check alone
   is misleading because AppContainer SIDs sit in the token's
   restricted-SID list, not its groups): writes inside the
   granted scratch root succeed, writes outside are refused,
   loopback and LAN connects are refused (unsandboxed controls
   connect), and the Job limit still blocks children. All three
   required denials hold.

Two dead ends were measured and discarded, recorded so they are
not re-tried: `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`
process creation produced only a Low-integrity token, not an
AppContainer (`TokenIsAppContainer = 0`; loopback still
reachable). And `CreateAppContainerToken` has no `windows` 0.62
wrapper, is absent from this SDK's `advapi32.lib` (LNK2019), and
has no `kernelbase.lib` to link (LNK1181); the export exists in
`kernelbase.dll` at runtime (dumpbin-verified) and is resolved
dynamically. ACL grants via `icacls.exe` were also measured and
abandoned: a grant on `%TEMP%` took 67s (19,444 entries; reads
take 13ms) and one grant hung outright. Native
`SetEntriesInAclW` DACL edits are O(1) and are what ships, with
an already-granted fast path that skips the rewrite. (**Wrong**: the
write is not O(1). See the 2026-12-23 amendment.)

## Decision

1. **All Win32 FFI lives in one new helper crate**,
   `crates/spiral-sandbox-winlaunch` (binaries
   `spiral-sandbox-winlaunch` and the test-only
   `spiral-sandbox-probe`), `cfg(windows)`-gated. This is the
   workspace's single designated `unsafe` holder for the Windows
   applicator. `spiral-sandbox` and `spiral-browser` remain
   zero-`unsafe`, per the AGENTS.md §6 precedent (Seatbelt via
   the `sandbox-exec` subprocess; advisory voice via its Swift
   subprocess shim).
2. **`spawn_confined` on Windows drives the helper as a
   supervisor** (the `sandbox-exec` shape): the helper creates
   the child suspended, assigns it to the Job, signals readiness
   through a ready file, resumes it, waits, and exits with the
   child's exit code. The returned `Child` is the supervisor;
   killing it closes the job handle (kill-on-close terminates
   the confined child). Helper missing, applicator failure, or
   timeout is a typed `Error::Sandbox` and nothing is left
   running unconfined. The helper is located via
   `$SPIRAL_SANDBOX_WINLAUNCH` (authoritative when set, even if
   bogus) or by searching beside/above the current executable.
3. **Enforcement = AppContainer token + Job Object.** The spec
   in `windows.rs` gains `WindowsAppContainerSpec` (profile name
   `spiral-browser-renderer`; internet-client capability only
   when the profile allows the network; writable roots granted
   to the AppContainer SID with inheriting full control).
   Readable roots receive inheriting read+execute for the SID.
   Ancestors receive traverse-only grants on a best-effort basis
   (system ancestors such as `C:\Users` cannot be modified by
   the owning user and are Everyone-traversable by default; a
   failed traverse grant changes nothing beyond defaults). The
   Job Object installs the reviewed `WindowsJobSpec` exactly
   (kill-on-close, active-process limit 1 or bounded 8,
   breakaway never).
4. **`jobonly` mode is diagnostic only.** `spawn_confined` always
   requests `appcontainer` mode. The helper's `jobonly` mode
   (Job + restricted token from `RestrictedTokenSpec`) exists
   solely to reproduce the probe-gate evidence above, is refused
   unless `SPIRAL_WINLAUNCH_ALLOW_JOBONLY=1` is set in the
   helper's environment, and must never be selected by production
   callers; it does not confine writes or network traffic.
5. **Renderer host on Windows** spawns over the named-pipe
   transport (`PlatformListener` in `renderer_host.rs`), with
   the renderer binary retrying its connect until the host's
   accept creates the pipe instance. `classify_url`, `site_key`,
   public behaviour, and the Hello/protocol-v2 handshake are
   unchanged. Confining host-spawned renderers via
   `spawn_confined` still needs the browser→sandbox edge and is
   out of scope here (recorded leftover, as in M2-13).
6. **Deviation recorded:** the new workspace member, the
   `windows` crate dependency (features minimised), and the
   resulting `Cargo.lock` change sit outside M2-13's original
   `owns:` list. The orphan-exports audit covers the new crate
   (binaries expose no library surface).

## Consequences

- Windows renderer profiles now get the same three kernel
  denials macOS tests prove, verified by
  `crates/spiral-sandbox-winlaunch/tests/winlaunch_spawn.rs`
  (write inside/outside, loopback with unsandboxed control,
  exec-child under the renderer preset, and a direct
  `TokenIsAppContainer` check with unsandboxed control).
- Known costs and edges, stated plainly: first-spawn ACL grants
  on a cold machine can be slow where a filter driver scans the
  target directory on DACL writes (the already-granted fast path
  makes repeat spawns fast; measured test suite: ~3s total). The
  AppContainer profile is system-wide by name; a pre-existing
  profile under our name with a different capability set would
  be reused as-is (the name is Spiral's alone in practice).
  Traverse ACEs granted on ancestors persist after the child
  exits (they grant the AppContainer SID traversal only).
  (**Wrong** from the 2026-12-26 amendment below: entries are
  revoked on exit.)
- Linux remains fail-closed (`spawn_confined` errors, spawns
  nothing) until a Landlock/seccomp applicator task owns that
  surface, unchanged from M2-13.
- Re-gate path if AppContainer creation ever becomes
  unavailable on a future Windows build: the helper fails
  closed with a typed error, and `spawn_confined` surfaces it;
  no silent downgrade to `jobonly` exists in the production
  path.

## Wiring

Implemented by the M2-13 Windows follow-up on
`task/M2-13-windows`: spec-as-data in
`crates/spiral-sandbox/src/confinement/windows.rs`, supervisor
protocol and FFI in `crates/spiral-sandbox-winlaunch/`,
`spawn_confined` Windows arm in
`crates/spiral-sandbox/src/confinement/spawn.rs`, named-pipe
renderer spawn in `crates/spiral-browser/src/renderer_host.rs`
and `src/bin/spiral-renderer.rs`.

## Amendment 2026-12-23 (M3-35): grants that do not walk the tree

`SetNamedSecurityInfoW` refreshes inherited entries on everything
below the folder it changes, even for an entry that does not
inherit. Each launch has a new SID, so the already-granted path
never helped across launches: every one walked Temp, `AppData`, the
user's home and the program's folders. On `windows-latest` that took
7.6 to 12.7 s per launch (14 launches). It also explains the
drive-root stall recorded in M3-15.

Traverse grants on ancestors and the grant on the program now open
the object and call `SetKernelObjectSecurity`, which changes that
object only. The entries granted are the same. The inheritance flags
are copied across, because this call otherwise clears them and a
folder that blocks inheritance would start inheriting again.
Writable and readable roots keep the by-name call: their entry must
reach files already inside. Setup now takes 14 to 47 ms.

Entries still outlive the child; M3-48 owns removing them.

## Amendment 2026-12-26 (M3-48): launch grants are revoked, edits serialised, residue swept

Every launch grants its fresh AppContainer SID on the writable
and readable roots, their ancestors, the program's ancestors and
the program itself. Before this amendment nothing removed those
entries: they piled up on the shared objects (the program binary
above all) toward the access list's 64 KB ceiling — roughly
1,300 entries — past which adding the binary grant fails, and
with the grant gone, launches with it. The profile was deleted
on exit, so the entries granted nobody else anything; they were
pure accumulation.

Removal now mirrors granting object for object, from one shared
plan (`grant_targets` in the helper): roots revoke through the
by-name call (refreshing inherited copies below them), ancestors
and the program through the object-only call. Revocation rebuilds
the DACL without this launch's ALLOW entries for its SID —
byte-for-byte copies of everything else, in order — rather than
trusting `REVOKE_ACCESS` matching on generic masks. It runs on
every exit path, setup failure included, while the SID buffer is
still alive, and never masks the child's result: a failed
revocation is reported, and the profile and bookkeeping entry
are kept so the next launch can retry.

Grant and revoke are read-modify-write sequences, so two helpers
editing one DACL at once could each read, add only their own SID,
and write — the second write silently dropping the first entry.
Edits now run under a named mutex serialising helpers in the
browser's logon session, and every write is verified by
re-reading the DACL afterwards; a lost update from any writer
that did not take the lock is retried with backoff. The
integration suite covers both with parallel launches against
one root and binary, asserting no grant is lost mid-flight and
no entry remains afterwards.

A killed helper can do none of this. It leaves a registry entry
(`%TEMP%\spiral-winlaunch-live\<helper-pid>-<profile>.txt`,
written at profile creation — with the full grant plan, so a
helper killed mid-grant is still sweepable, then narrowed to
the grants actually made once granting finishes — and removed
only after revocation and profile deletion) naming its
profile, so
the next launch can derive the dead SID and revoke it from the
recorded objects that launch also touches, then retire the
profile and entry once every recorded object has been covered.
A launch touching only disjoint objects revokes nothing and
retains the entry and profile for a launch that touches the
recorded objects, instead of deleting the only record of them;
it rewrites the retained record in place at the dead helper's
own entry file — never under the sweeping helper's pid, which
would leave the dead record at full width and leak a stray
entry per sweep — to only the still-uncovered objects plus any
target whose revocation failed, so covered objects stop
costing work on later launches and the backlog drains
monotonically. A sweep that revokes most of a dead launch
therefore leaves a narrowed record naming only what remains,
not the whole original list. A recorded object that no longer exists on disk
counts as covered — its entries died with it, as the revoke
paths already treat a missing object — which is what stops a
`RendererHost` teardown (kill the helper, delete the per-renderer
scratch root) from leaking the dead profile and entry forever:
no later launch would ever touch the deleted root again.
Entries written before recording existed carry no objects and
are swept from the sweeping launch's targets but retained,
since their remaining objects are unknowable. The bound: an
object's stale entries come only from dead launches since the
last launch against that object, and every launch sweeps its
targets before granting — so after any launch, an object it
touched carries only live launches' entries. Entries naming a
live helper pid are never swept; only a proven-dead pid counts
as stale (the sweeping helper's own pid reused, `OpenProcess`
failing with `ERROR_INVALID_PARAMETER` as the HRESULT
0x8007_0057, or the opened process already signalled exit —
a terminated process still opens while another process holds
a handle to it). Revoking from one object follows the by-name
precedent of reading before writing: an object-only revocation
asks for `WRITE_DAC` only when the DACL actually carries the
SID, so an unwritable system ancestor (`C:\Users`) that never
received the tuning grant revokes cleanly instead of blocking
retirement of the dead launch. The same reading-first rule
bounds the sweep's cost before readiness (the parent does not
drain the helper's stderr until the child is running): a
revocation whose SID is already absent takes no lock, the
sweep emits one summary trace after its scan rather than one
per entry, and — the structural bound — every helper
diagnostic is held in a buffer and flushed only after the
ready file is published (`OK`, or `ERR` on the failure path),
so no per-target trace or failure report written before
readiness can fill the unread stderr pipe and stall the
helper inside a write, however large the retained backlog:
measured on `test-windows`, where helpers timed out
mid-sweep with the backlog still at full width. Residual risk, stated plainly: an
object no
later launch touches keeps a killed helper's entries until one
does (and its registry entry and profile with them), and forced
termination of the helper between revocation and profile
deletion leaves the profile for the sweep to retire (the entries
themselves are already gone). The `winlaunch_spawn` suite proves
the sweep by killing a supervisor mid-sleep and asserting the
next launch restores the ancestor, writable-root and program
access lists.

Goal 1's reproduction (the ceiling itself reasoned from the
format, not re-measured at full size on a developer machine) is
the suite's `full_access_list_fails_closed`: a throwaway copy of
the probe binary, beside the probe itself in the target
directory and outside every granted root, has its inherited
access entries stripped (`icacls /inheritance:r`) before use,
so no broad default grant from its directory reaches it. The
setup then grants the current user explicit read+execute by SID
(a correction from the round-5 head, whose `test-windows` run
denied the control launch at `CreateProcessAsUserW` with
`Access is denied` even though the helper trace showed its
grant verified on the copy and every ancestor): stripping
inheritance left the calling helper — which runs as that user
and opens the image in the caller — with no data or execute
entry at all, since ownership alone carries only the DACL
rights. The current user's SID is not the per-launch
AppContainer SID and does not appear in an AppContainer token,
so the confined child still needs the helper's explicit program
grant, and no broad inherited grant an AppContainer token could
match survives on the copy. The program grant's rights were not
changed: generic read+execute for a file already carries the
specific read-data, execute, read-attributes, read-EA,
synchronize and `READ_CONTROL` bits an image open requests, so
the verified ACE was present and the missing entry was the
caller's, removed by the strip. It is then filled natively
until not one more entry fits under the ceiling (the suite asserts over
65,000 bytes; the filler entries are smaller than a launch
entry, so the headroom left when filling stops cannot fit
one), and a confined launch of it must then fail closed with a
typed error. The failure happens in setup, before process
creation: the program grant is fatal, so a launch whose program
grant could not be added is refused rather than proceeding on
whatever default access the binary happens to carry. That
fatality is a correction to this amendment's first version —
the program grant was originally best-effort like the ancestor
traverse grants, and the `test-windows` run on the round-4
head showed the consequence: the refused grant on the filled
copy was skipped, and the launch succeeded through the entries
the copy had inherited from the target directory (the round-4
claim that binaries there carry no default AppContainer grant
is withdrawn; the filled copy's launch succeeding with its
explicit grant refused is the evidence against it). The
ancestor traverse grants stay best-effort — system ancestors
are Everyone-traversable by default and their refusal changes
nothing — but the program grant no longer shares that
treatment. That failure mode is what unbounded accumulation
would eventually have caused on the real binary.

The earlier consequence bullet ("Traverse ACEs granted on
ancestors persist after the child exits") is superseded by this
amendment, as is the closing line of the 2026-12-23 amendment.
