# ADR 0034 — macOS deny-default Seatbelt profile for renderers: measured allow set, `sandbox-exec` retained

- **Date:** 2026-12-21
- **Status:** Accepted (implemented on branch `task/M3-25` for owner review; not yet merged)
- **Task:** M3-25 (depends on M2-13)
- **Extends:** ADR 0008 (hybrid isolation), ADR 0009 (Miton salvage of the Seatbelt rendering), M2-13 (allow-default Seatbelt applicator)
- **Evidence:** traced bring-up on the development Mac (macOS 27.0, build 26A428 per `sw_vers`) with `/usr/bin/sandbox-exec` candidates against `/bin/echo` and std-only Rust fixtures, denials captured via `log stream --predicate 'sender == "Sandbox"'`, each candidate allow ablated; proof in `crates/spiral-sandbox/tests/confined_renderer.rs`

## Context

M2-13 shipped a Seatbelt profile that starts from `(allow default)`
and layers denies on top: writes outside the writable root,
network reachability and executing other programs are refused,
but every user file remains readable and the whole mach/IOKit
surface stays open. That is a blocklist, and the read gap is a
grammar limitation — SBPL's `require-not` filter takes a single
subpath, so "deny reads outside N roots" cannot be expressed over
an allow-default base. M2-13 also measured that a naive flip to
`(deny default)` aborted every `sandbox-exec` child (exit 134,
empty stderr) even with the usual mach/sysctl allows, so this
task was specified as a measured bring-up, not a one-line flip.

The bring-up iterated candidate profiles with
`log stream --predicate 'sender == "Sandbox"'` running in the
background (the kernel logs every denied operation with the
process name, repeated aborts hid the cause until the log named
them), pinning one allow at a time and ablating each afterwards.
Measured on this machine:

1. **Exec is path-canonicalisation-sensitive.** A literal
   `/tmp/fixture` never matched: the kernel resolves the program
   to `/private/tmp/fixture`, `sandbox-exec`'s own `execvp` failed
   `EPERM` (exit 71) — and, before that, resolving the path failed
   on `file-read-metadata` denies for each ancestor directory.
   The allow-default rendering already canonicalised the writable
   root for the same reason; the program, readable roots and IPC
   socket need the same treatment.
2. **Two allows are fatal to omit.** `(allow file-read-data
   (path "/"))` — the root directory alone, no subpath — and the
   sysctl `hw.pagesize_compat`: without the first, dyld/libSystem
   abort at startup (exit 134, empty stderr) for both `/bin/echo`
   and a Rust fixture; without the second, Rust std aborts sizing
   its stack guard page ("failed to allocate a guard page:
   Invalid argument"). These two were the abort M2-13 hit.
3. **The rest of the loader surface is traced but tolerated.**
   libSystem probes `security.mac.lockdown_mode_state`,
   `kern.bootargs`, `kern.osproductversion`,
   `kern.iossupportversion`, `kern.osvariant_status` and
   `hw.ephemeral_storage` at startup, and dyld probes its
   Cryptexes cache paths and `/usr/lib/dyld`. Ablating each sysctl
   individually (and the dyld/program read literals) still ran
   the fixture to completion on this machine — the shared-cache
   load and probe fallbacks carry it — but the sysctl names are
   unconditional startup probes, so they are pinned (read-only,
   named exactly) rather than relying on fallback behaviour a
   future OS may not keep. The Cryptexes cache-path probes and
   `/dev/dtracehelper` reads remain denied and tolerated; they
   are recorded here so a future startup failure re-traces from
   this list instead of from silence.
4. **No mach lookup is needed** by a std-only Rust program:
   threads, TCP attempt, unix-socket connect and `Command` spawn
   all behaved under the profile with no `mach-lookup` allow
   (pthread creation is not a lookup), so DNS-shaped mach services
   are simply absent — the renderer does no DNS.

Under the resulting profile a Rust fixture (and, in the shipped
test, the test binary itself) shows: thread spawn works, reads
and writes inside the scratch root work, a seeded secret outside
the root and `/etc/hosts` fail `EPERM`, a write outside fails
`EPERM`, a TCP connect to a loopback listener fails `EPERM`, a
unix-socket connect to exactly the named IPC socket completes a
ping/pong exchange, and `Command::new("/bin/echo")` (fork+exec)
fails `EPERM`. The same fixture unsandboxed succeeds at every
probe, which is the control in `confined_renderer.rs`.

## Decision

1. **`ConfinementProfile` gains a `base_policy` field**
   (`BasePolicy::AllowDefault`, the default;
   `BasePolicy::DenyDefault`). `ConfinementProfile::new()` keeps
   the M2-13 allow-default rendering byte-for-byte, so helper
   profiles and every existing `spawn.rs` test are unchanged;
   the `renderer()` preset enables `DenyDefault`. Only the
   Seatbelt rendering consults the field — Landlock is an
   allow-list by construction and the Windows applicator ignores
   it — so the Linux spec-as-data and the Windows helper are
   unaffected.
2. **The deny-default rendering enumerates, with a provenance
   comment per rule in the rendered profile:** `process-exec` of
   the literal canonical program only (plus an explicit
   `process-fork` deny), `file-read*` literals for the program
   and `/usr/lib/dyld`, `file-read-data` on `(path "/")` alone,
   `sysctl-read` for the seven traced names, `file-read-metadata`
   on the ancestor directories of every spelled and canonical
   profile path (stat/traversal only, no data), one
   `file-read*`/`file-write*` subpath allow per canonical
   readable/writable root, and the network shape
   `(deny network*)` followed by the single
   `network-outbound (remote unix-socket (path …))` exception
   when an IPC socket is named. Multiple writable roots render
   exactly in this branch (one rule per root); the
   one-writable-root refusal stays an allow-default artefact.
3. **Proof through the path a user drives:** the unit test
   `seatbelt::tests::renderer_profile_is_deny_default` pins the
   rendered shape, and `tests/confined_renderer.rs` (macOS-only)
   re-spawns the test binary under `spawn_confined` with the
   renderer preset — a same-shape std-only fixture, since
   locating a built `spiral-renderer` sibling from this crate's
   tests would need a dependency edge the task does not own.
   The confined child must thread, read/write its scratch, and
   complete the IPC ping/pong, while outside reads, outside
   writes, TCP and fork+exec all fail; the unsandboxed control
   run of the same child succeeds at every probe.
4. **`sandbox-exec` is retained, deliberately, for now.**
   It is deprecated by Apple and `sandbox_init` is the supported
   API, but `sandbox_init` is FFI: AGENTS.md §6 bars `unsafe` in
   engine crates, so adopting it needs a designated helper crate
   (the ADR 0028 winlaunch precedent) wrapping a vetted crate —
   a separate task with its own dependency ownership, not a
   drive-by inside this one. Measured today, `/usr/bin/sandbox-exec`
   is present and enforces the profile on macOS 27.0 (build
   26A428). The failure mode stays fail-closed either way: if
   the binary disappears, `Command::spawn` errors and
   `spawn_confined` returns a typed `Error::Sandbox` having
   spawned nothing. Re-gate trigger: `sandbox-exec` removal or
   refusal on a supported macOS release, or a profile this
   rendering cannot express — at that point the helper-crate
   task is filed (leftovers-as-tasks rule) rather than widening
   the profile back to allow-default.
5. **Reachability is unchanged.** Nothing wires `RendererHost`
   to `spawn_confined` here; that edge is M3-08 (after M3-19).
   The renderer preset now renders deny-default wherever it is
   used, but on macOS it is enforced only when a caller actually
   spawns through `spawn_confined`.

## Consequences

- The renderer preset's macOS form is a real allow-list: reads
  outside the allowed roots, TCP, exec of other programs and
  fork all fail under `spawn_confined`, closing the M2-13 read
  gap for the untrusted-content process ADR 0008 isolates.
- Helper profiles built with `ConfinementProfile::new()` are
  untouched, including their tests; the Windows and Linux
  renderings of the preset are untouched.
- Known fragility, stated plainly: the allow set is measured on
  one machine and OS build. The tolerated denials in Context §3
  (`/System/Cryptexes/…` dyld-cache probes, `/dev/dtracehelper`,
  `SystemVersion.plist`) rely on loader fallbacks; if a future
  macOS makes any of them fatal, confined startup aborts — the
  trace procedure above is the recorded re-measurement path,
  and the failure is loud (no child report), never a silent
  downgrade to allow-default.
- `sandbox-exec` deprecation risk is accepted with a named
  re-gate (Decision §4); the alternative (FFI in an engine
  crate, or a rushed helper crate) was rejected as worse than
  the measured-working subprocess shape the Windows applicator
  already uses.

## Wiring

Implemented by M3-25 on `task/M3-25`: `BasePolicy` and the
renderer-preset opt-in in `confinement/mod.rs`, the deny-default
rendering in `confinement/seatbelt.rs`, the proof in
`crates/spiral-sandbox/tests/confined_renderer.rs`, and the
`spawn_confined` doc note in `confinement/spawn.rs` (the
applicator itself is unchanged). `RendererHost` wiring remains
M3-08.
