---
id: M3-25
title: macOS deny-default Seatbelt profile for renderers
status: claimed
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

_Not started._
