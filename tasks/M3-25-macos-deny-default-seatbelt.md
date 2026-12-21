---
id: M3-25
title: macOS deny-default Seatbelt profile for renderers
status: done
branch: task/M3-25
agent: opencode/muse-ember-1.1
depends_on:
  - M2-13
owns:
  - crates/spiral-sandbox/src/confinement/seatbelt.rs
  - crates/spiral-sandbox/src/confinement/spawn.rs
  - crates/spiral-sandbox/src/confinement/mod.rs
  - crates/spiral-sandbox/tests/confined_renderer.rs
  - tasks/M3-25-macos-deny-default-seatbelt.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-sandbox --test confined_renderer"
  - "cargo test -p spiral-sandbox seatbelt::tests::renderer_profile_is_deny_default"
  - "just check"
---

# M3-25 — macOS deny-default Seatbelt profile for renderers

Integration wave I-2 (ADR 0033; audit finding D3). The M2-13
profile starts from `(allow default)` and layers denies on top: it
allows reading every user file, every mach and IOKit service, and
forking. That is a blocklist, not a renderer sandbox. M2-13 tried
`(deny default)` and every child aborted with no stderr, so this
task is a measured bring-up, not a one-line flip.

## Goal

A `(deny default)` profile under which a real renderer-shaped
program runs: the dynamic loader, its own binary and libraries,
the named IPC socket, a temp scratch root, and the minimum mach
services and sysctls, each allow justified in a comment with how
it was found (trace with `sandbox-exec` + `log stream --predicate
'sender == "Sandbox"'`, then pin the rule). Reads outside the
allowed roots fail; network fails except the IPC socket; exec of
other programs fails; fork fails unless the profile allows it.

## Integration sketch

`spiral_sandbox::confinement::spawn::spawn_confined(profile)` →
`render_seatbelt(profile)` → `/usr/bin/sandbox-exec -p <profile>`
→ child. Boundary: renderer process ↔ OS. This task does not wire
`RendererHost` to `spawn_confined`; M3-08 does, after M3-19.
`sandbox-exec` is deprecated: record in the ADR whether to keep it
or move to `sandbox_init` via a vetted crate (no `unsafe` in engine
crates; a sandbox helper crate is the place if FFI is needed).

## Reachability

Not reachable from the binary in this task: the spawn edge is
M3-08 (depends on this task and M3-19). `confined_renderer.rs`
proves the profile by running the real `spiral-renderer` binary
(or a fixture with the same imports) under it: the IPC handshake
succeeds, and a read of `$HOME`, a TCP connect and an exec each
fail.

## Result

Done 2026-12-21 (wave I-2; implemented by a dispatched subagent
after traced bring-up on the dev Mac, reviewed and landed by the
orchestrator). ADR 0034 records the measured allow set and the
`sandbox-exec` decision.

- `ConfinementProfile` gains `BasePolicy::{AllowDefault,
  DenyDefault}`; `new()` keeps the M2-13 allow-default rendering
  byte-for-byte, the `renderer()` preset enables deny-default.
- Deny-default rendering enumerates only traced allows: literal
  program exec (+ explicit fork deny), loader-critical reads
  (`(path "/")` root + `/usr/lib/dyld` + program literals), seven
  pinned sysctl names (`hw.pagesize_compat` is fatal to omit),
  ancestor metadata, per-root read/write subpaths, network deny
  with the single IPC unix-socket exception. Each rule carries a
  provenance comment.
- Proof: `seatbelt::tests::renderer_profile_is_deny_default`
  pins the shape; `tests/confined_renderer.rs` (macOS) spawns a
  same-shape std-only fixture (the test binary; locating a real
  `spiral-renderer` from this crate's tests would need an edge
  outside `owns:`) under `spawn_confined` with an unsandboxed
  control: scratch read/write, threads and IPC ping/pong succeed;
  outside reads, outside write, TCP and fork+exec fail.
- Commands: `cargo test -p spiral-sandbox
  seatbelt::tests::renderer_profile_is_deny_default` — ok;
  `cargo test -p spiral-sandbox --test confined_renderer` — ok
  (2 passed, repeated); `cargo test -p spiral-sandbox` — ok;
  `just check` — ALL GREEN.
- Leftovers: `sandbox_init` migration → `tasks/M3-29` (trigger in
  ADR 0034 §4). Spawn edge (`RendererHost` → `spawn_confined`)
  remains M3-08, which must also decide the production profile's
  network allowance now that M3-19's renderer fetches pages
  itself (recorded on M3-19's Result).
