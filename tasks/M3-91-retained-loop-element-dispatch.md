---
id: M3-91
title: Element-target listener dispatch on the retained loop
status: claimed
branch: task/M3-91
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-71
owns:
  - crates/spiral-vortex/src/dom_bindings/mod.rs
  - crates/spiral-vortex/src/runtime/mod.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/retained_event_loop.rs
  - tasks/M3-91-retained-loop-element-dispatch.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test retained_event_loop"
  - "cargo test -p spiral-vortex"
  - "just check"
---

# M3-91 — Element-target listener dispatch on the retained loop

Leftover from M3-71. The retained loop dispatches window
clicks to `document`/`window` listeners and bubbles the
ancestor chain, but element-target (`node:<id>`) listeners
never run: the identity-cached live-node builder
(`live_node_value` and its `PageNodeCache`) is crate-private
to Vortex, so the renderer cannot build the hit node's live
wrapper to dispatch against. `RetainedRuntime::live_node`
in `spiral-renderer.rs` returns `None` until then.

## Goal

1. Vortex exposes a host-callable live-node lookup (the
   existing identity-cached builder, behind `pub`) so the
   renderer can resolve the hit node and its ancestors to
   their live wrappers.
2. Click dispatch in the renderer then runs target-phase
   and bubble listeners on elements with the hit node (or
   the current bubble target) as `event.target` /
   `currentTarget`, under the same per-callback deadline.
3. Clicks that land on form controls (the `FieldClick`
   path) dispatch click listeners too, before activation.

## Reachability

`main.rs --window` → `ShellApp::click_at` → renderer
`dispatch_click_listeners` → element listeners run with
the hit node as `event.target`. `retained_event_loop.rs`
gains an element-listener case (listener on the clicked
band itself, mutating by id via `event.target`).

## Result

_Not started._
