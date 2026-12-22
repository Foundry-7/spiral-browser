---
id: M3-08
title: Platform sandbox applicators (Linux/Windows) + spawn edge
status: done
branch: task/M3-08
agent: opencode/muse-ember-1.1
depends_on:
  - M2-13
  - M3-19
  - M3-25
owns:
  - crates/spiral-sandbox/
  - crates/spiral-sandbox-winlaunch/
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/Cargo.toml
  - crates/spiral-browser/tests/renderer_host_confined.rs
  - crates/spiral-ipc/
  - docs/research/
  - docs/decisions/
  - tasks/M3-08-platform-sandbox-applicators.md
accept:
  - "cargo test -p spiral-browser --test renderer_host_confined"
  - "cargo test -p spiral-sandbox --test confined_renderer"
  - "just check"
---

# M3-08 — Platform sandbox applicators (Linux/Windows) + spawn edge

Real applicators for the spec-as-data policies M2-13 shipped: Linux Landlock + seccomp-bpf enforcement, Windows restricted-token/Job-object enforcement, each fail-closed until its applicator exists; plus the recorded browser->sandbox spawn edge: `RendererHost` spawns every renderer through `spawn_confined` on all platforms (macOS with the M3-25 deny-default profile; the M2-13 allow-default profile is a blocklist and does not count as real). Exit: per-platform tests prove a blocked operation actually fails on that platform's CI runner (informational jobs already exist).

## Integration sketch

- **Call path (binary level):** `spiral-browser` shell →
  `ShellApp::navigate_to` / `RendererHost::ensure_renderer`
  → `renderer_confinement_profile` (scratch root under the
  runtime dir, profile dir, IPC socket)
  → `spiral_sandbox::confinement::spawn::spawn_confined`
  (blocking thread) → per-platform applicator: macOS
  `sandbox-exec -p <deny-default SBPL>`; Windows
  `spiral-sandbox-winlaunch` supervisor (AppContainer + Job,
  ADR 0028); Linux `spiral-sandbox-linuxlaunch` supervisor
  (Landlock `restrict_self` + seccomp, then exec) → confined
  `spiral-renderer` speaks IPC back over the host's socket/
  pipe and handshakes.
- **Boundary crossed:** browser process (trusted) → OS
  sandbox boundary → renderer process (untrusted content).
  A refused applicator step spawns nothing.
- **Policy it must go through:** the platform-neutral
  `ConfinementProfile` (`renderer()` preset: scratch-only
  read/write, one IPC socket, no child processes) rendered
  by each applicator; network connect stays allowed for the
  renderer's fetch path under the M3-22 `SecurityContext`
  egress policy (ADR 0037 deviation record).

## Reachability

Shell navigate → `RendererHost::ensure_renderer` → `spawn_confined(renderer profile)` → confined `spiral-renderer`. `renderer_host_confined.rs` proves, per platform, that the real renderer navigates (fetch + HSTS persistence) under the host profile and that a probe program spawned by the same profile cannot write outside its roots or exec another program (and cannot read outside them on macOS/Linux; Windows read confinement is not claimed, ADR 0028). **Deviation from the original wording, recorded in ADR 0037:** the host profile allows network *connect* (`NetworkAccess::Allow`) because since M3-19 the renderer owns fetching — a TCP-denying host profile would confine the renderer out of its job. TCP denial remains proven for network-deny profiles by `confined_renderer` (now macOS + Linux). The `spiral-browser` → `spiral-sandbox` edge and `Cargo.lock` are pre-approved deviations (ADR 0033 rule 4).

## Result

Done (wave I-3 exit met, subject to this PR's cross-vendor review
and the per-platform CI jobs). ADR 0037 records the design.

**What changed**

- **Linux applicator (new).** `spiral-sandbox-linuxlaunch`
  supervisor binary in `spiral-sandbox`: renders the
  `confinement::linux` spec through the `landlock` 0.4 +
  `seccompiler` 0.5 crates (Linux-target deps declared in the
  crate manifest; `libc` for syscall constants), restricts
  itself (Landlock ABI-v4 handled set, `HardRequirement`,
  `FullyEnforced` checked; TCP rights handled per network
  mode, UDP unhandled), installs the seccomp filter
  (spec denials + flag-filtered `clone`, INET-socket deny
  under network-deny), ready-signals, and execs the program.
  Supervisor-exec keeps zero `unsafe` in engine crates
  (`CommandExt::pre_exec` is unsafe). Spec corrections in
  `linux.rs`: `execve` removed from blanket denials
  (Landlock-`Execute`-gated, ADR 0037), `clone` flag-filtered,
  `execveat`/`clone3` denied, IPC-socket Landlock rule added.
- **Spawn edge.** `RendererHost::spawn_renderer` now goes
  through `spawn_confined` (blocking thread; std `Child` in
  the handle): per-renderer scratch root under the runtime
  dir (system temp on Windows), profile dir read/write when
  present, IPC-socket exception on Unix, network-connect
  allowed (renderer owns fetch since M3-19; see Reachability
  deviation). Refusals surface as spawn errors — no
  unconfined fallback.
- **macOS measured additions** (traced live via
  `log stream`): mach-lookup of
  `com.apple.SystemConfiguration.configd` under
  network-allow deny-default profiles (hickory resolver
  init), `/etc/resolv.conf` + `/etc/hosts` literal readable
  files (renderer host profile; `validate` now permits
  file-valued readable roots, Seatbelt renders them as
  literals).
- **Tests.** New `renderer_host_confined.rs` (positive:
  real renderer navigates + persists `hsts.txt` confined;
  negative: `spiral-confined-probe` fixture binary spawned
  by the host cannot write outside roots or exec, reads
  denied on Unix). `confined_renderer.rs` extended from
  macOS-only to macOS + Linux with the same expectations.
  `spawn.rs` Linux tests: missing-helper fail-closed.
- **Deviations within rules.** New fixture binary
  `crates/spiral-browser/src/bin/spiral-confined-probe.rs`
  sits outside the literal `owns:` list (a test binary
  cannot be re-spawned through the host: libtest rejects the
  renderer's CLI arguments before the fixture arm runs);
  recorded here per AGENTS.md §4.3. No workspace
  `Cargo.toml` edit: new deps are declared in
  `crates/spiral-sandbox/Cargo.toml`; winlaunch's
  dev-dependency switched to the workspace declaration so
  `cargo deny`'s workspace-duplicate ban passes.

**Verification (this Mac unless noted)**

- `cargo test -p spiral-browser --test renderer_host_confined`
  — pass (5.4s; positive navigation + probe denials on macOS).
- `cargo test -p spiral-sandbox --test confined_renderer`
  — pass on macOS; Linux run happens on CI `test-linux`
  (informational). Cross-checked locally:
  `cargo check -p spiral-sandbox --target
  x86_64-unknown-linux-gnu --all-targets` and `--target
  x86_64-pc-windows-msvc` both clean. `spiral-browser`
  cross-checks are blocked on this Mac by `ring`'s C build
  script (pre-existing; CI runners have the toolchains).
- `cargo test -p spiral-browser --test renderer_host_spawn`
  — pass under confinement (this initially failed:
  deny-default Seatbelt blocked hickory's resolver init;
  fixed by the traced mach-lookup allow above).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, wiring + doc-drift audits).
- `just deny` — advisories/bans/licenses/sources ok
  (after the winlaunch workspace-dep alignment).

**Cross-vendor review round 1 (DeepSeek, REQUEST CHANGES —
fixed same-maker).** Two Linux defects found by reading the
pinned `seccompiler` 0.5 API: (1) the seccomp filter's
mismatch/match actions were inverted, which would have
allowed the deny list and EPERM'd everything else — swapped
(`Allow` mismatch, `Errno(EPERM)` match), with the order
commented at the call site; (2) blanket-denied `clone3` with
EPERM breaks glibc ≥2.34 `pthread_create` (falls back only
on ENOSYS) — `clone3` now gets ENOSYS from a second stacked
filter. Also added the missing `## Integration sketch`
above. On size: the diff is three platform applicators plus
the shared spawn edge as one behavioural unit; splitting
Linux from the edge would leave either half unverifiable
(the edge's exit test needs the applicators), so it stays
one PR under the 1,500-line split threshold.

**Cross-vendor review round 2 (DeepSeek, REQUEST CHANGES —
fixed same-maker).** Findings: (1) the Linux supervisor
granted `/etc/hosts` (and resolver files) to *every* profile,
so the network-deny preset gained a read its macOS form
denies and `confined_renderer`'s Linux `READ_HOSTS:ERR`
expectation failed on CI `test-linux` — resolver files are
now granted only under network-allow profiles, loader files
stay unconditional; (2) the `accept:` proof is only drivable
from a workspace build on Linux (a clean single-package
browser test run does not build the `spiral-sandbox` bins, so
the helper is absent and spawns fail closed — same property
as winlaunch; noted in `spawn.rs` and here); (3) round-1
nits closed: empty ready-file reads now keep polling, and
`from_read` demonstrably includes `Execute` (verified in the
pinned `landlock` source, so the loader-dir comment stands).
CI also exposed, on the first confined Windows head, a
pre-existing winlaunch bug this spawn edge now exercises:
the `CreateWellKnownSid` sizing probe treated the expected
`ERROR_INSUFFICIENT_BUFFER` as fatal — fixed in
`spiral-sandbox-winlaunch` to accept it as the sizing
success path.

**CI round (test-windows).** First confined Windows head:
`test-windows` failed in `window::tests::
navigate_to_loopback_records_title_and_history` — first the
winlaunch SID-sizing bug (fixed above), then a 15s test
poll expiring inside winlaunch's ready handshake (CI
first-spawn ACL grants take tens of seconds; ADR 0028 known
cost, spawn deadline 120s). Recorded deviation outside
`owns:`: that one test's deadline in
`crates/spiral-browser/src/window.rs` raised 15s → 90s
(assertions unchanged; calibrated for confined spawning).
`test-linux` is green on the round-2 head, proving the
Linux applicator end to end in CI. Next Windows failure
(on the approved head): the confined renderer spawned
fine but never connected to the browser's named pipe
within the 5s handshake — the default pipe DACL refuses
AppContainer clients. Fix: `spiral-ipc`'s `PipeListener`
now creates its instance eagerly at `bind`, `RendererHost`
names the pipe through the profile's `ipc_socket` on
Windows too, and winlaunch grants the derived AppContainer
SID read+write on the pipe object before resuming the
child (ADR 0037 consequences updated). The first grant
attempt by pipe *name* failed on `test-windows` both ways
(`SE_FILE_OBJECT` → `ERROR_INVALID_PARAMETER`,
`SE_KERNEL_OBJECT` → `ERROR_BAD_PATHNAME`): by-name security
APIs reject pipes. Final form: the browser passes the pipe
server handle value as a plain integer through the profile
(`ipc_pipe_handle`, no `unsafe` in `spiral-ipc`/`spiral-browser`);
winlaunch duplicates it and grants on the handle.

**Left over**

- The `sandbox_init` migration off `sandbox-exec` is already
  ticketed as M3-29 (depends on this task). No other
  leftovers; per-platform runtime proof lands with this
  PR's CI (`test-linux`/`test-windows` informational jobs)
  and any failure comes back as a fix round on this PR.
