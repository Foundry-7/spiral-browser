---
id: M3-76
title: Renderer lifetime nits remaining from the M3-60 reviews
status: todo
branch:
agent:
depends_on:
  - M3-60
  - M3-37
owns:
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/tests/renderer_lifetime.rs
  - docs/product-feature-map.md
  - tasks/M3-76-renderer-lifetime-followups.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test renderer_lifetime"
  - "just check"
---

# M3-76 — Renderer lifetime nits remaining from the M3-60 reviews

Ticketed at the I-9 wave closeout from spiral-bot's
non-blocking findings on PR #174. The three substantive
items (Escape vs focused field, pruned-site crash cover,
`recently_died` drain in `mcp.rs`) were already fixed by
#174's owner-granted extra pass and verified on main
(`window.rs` Escape arm checks `navigation_in_flight`
first; `renderer_host.rs` retains `recently_died` clear on
successful spawn; `mcp.rs` drains `take_dead_renderers()`),
and M3-60's Result ends `Leftovers: None`. Only the two
nits below remain. `depends_on: M3-37` because M3-37 owns
`renderer_host.rs` in flight; this task touches the same
file and must not claim before it lands.

## Goal

1. **Close the narrow spawn-cancel window.** In
   `spawn_renderer`, a child returned by `spawn_blocking`
   after the `SpawnCleanup` drop guard has set `cancelled`
   is currently dropped without kill/wait. Restructure so
   the guard (or the post-spawn path) always kills and
   reaps a child spawned into a cancelled spawn — e.g.
   hand the child to the guard before the cancellation
   check, or check `cancelled` after `spawn_blocking`
   returns and kill/reap there.
2. **Remove the no-op test line.** Delete
   `let _ = RendererFailureKind::ProcessStopped;` at the
   end of `typed_failure_classification_distinguishes_cap_from_crash`
   (or turn it into the assertion it gestures at).

## Reachability

`main.rs --window` → renderer spawn cancellation in
`renderer_host.rs`. `renderer_lifetime.rs` covers: a spawn
cancelled in the narrow window leaves no live child
process (asserted via the existing cancelled-spawn test
harness, extended to the late-return path if reachable).

## Result

_Not started._
