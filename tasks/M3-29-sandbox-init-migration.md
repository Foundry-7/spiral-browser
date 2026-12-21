---
id: M3-29
title: Migrate macOS confinement from sandbox-exec to sandbox_init helper
status: todo
branch:
agent:
depends_on:
  - M3-08
owns:
  - crates/spiral-sandbox/
  - crates/spiral-sandbox-maclaunch/
  - crates/spiral-sandbox/tests/confined_renderer.rs
  - docs/decisions/
  - tasks/M3-29-sandbox-init-migration.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-sandbox --test confined_renderer"
  - "cargo test -p spiral-sandbox seatbelt::tests::renderer_profile_is_deny_default"
  - "just check"
---

# M3-29 — Migrate macOS confinement from sandbox-exec to sandbox_init helper

Leftover from M3-25 / ADR 0034 Decision §4. `/usr/bin/sandbox-exec`
is deprecated by Apple; today it is present and measured-working,
and spawn failure stays fail-closed (typed `Error::Sandbox`, no
child). This task replaces the `sandbox-exec -p <profile>`
subprocess applicator with `sandbox_init` behind a designated FFI
helper crate (the ADR 0028 winlaunch precedent; no `unsafe` in
engine crates, so the helper is the only FFI holder and wraps a
vetted crate rather than hand-rolled bindings).

Trigger: `sandbox-exec` removal/refusal on a supported macOS
release, or a profile the subprocess rendering cannot express.
Until the trigger fires this stays `todo` behind M3-08; do not
prioritise it over the spawn edge itself.

## Integration sketch

`spiral_sandbox::confinement::spawn::spawn_confined(profile)` →
maclaunch helper (holds the vetted `sandbox_init` binding) →
confined child. Boundary: renderer process ↔ OS. Policy: the
same deny-default enumerated profile M3-25 renders
(`render_seatbelt` output is unchanged; only the applicator
changes). Any helper failure is a typed error and no child runs
unconfined (fail-closed, as today).

## Reachability

Not reachable from the binary in this task: `RendererHost` →
`spawn_confined` wiring is M3-08 (depends on M3-19 + M3-25).
`confined_renderer.rs` proves the applicator by running a
renderer-shaped child under it: IPC handshake succeeds, reads
outside the roots, TCP and exec of other programs fail. When
M3-08 lands, this task re-proves the same test through the new
applicator with no profile change.

## Out of scope

- Profile expression changes (M3-25 owns the allow set).
- Linux/Windows applicators (M3-08).

## Result

_Not started._
