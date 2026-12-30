---
id: M5-02
title: View Transitions — same-document and cross-document
status: todo
branch:
agent:
depends_on:
  - M4-02
  - M3-37
  - M3-54
  - M3-87
owns:
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-browser/tests/page_view_transitions.rs
  - docs/decisions/
  - tasks/M5-02-view-transitions.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_view_transitions"
  - "just check"
---

# M5-02 — View Transitions

## Goal

1. Same-document `document.startViewTransition()` with old/new snapshot
   capture, the `::view-transition*` pseudo-tree, `view-transition-name`,
   `view-transition-class`, and the `view-transition-old/new` keyframes via
   the M4-02 animation engine; update-callback promises and skipTransition
   semantics.
2. Cross-document `@view-transition { navigation: auto }` for same-origin
   navigations (including renderer-swap-safe paths via M3-37) capturing the
   outgoing and incoming snapshots across navigation, with a bounded snapshot
   buffer and fallback to an instant commit on failure.
3. Privacy/security: cross-origin navigations never animate; snapshot pixels
   stay in the browser/renderer memory (no disk, no network), and a page
   cannot name another origin's snapshot; respect reduced motion.
4. Prove same-document and cross-document transitions with pixel/timing
   checks in `page_view_transitions.rs`; if cross-document lands without
   renderer swap support, record the subset as a named gap with a task.

## Integration sketch

Same-document snapshots are renderer-local. Cross-document transitions
coordinate the browser's navigation state with outgoing/incoming renderers
over bounded IPC snapshot messages; any `IPCMessage` addition bumps
`PROTOCOL_VERSION`. Origin checks stay in the browser (same-origin only),
and snapshot buffers are capped like frames; no new network or sandbox rule.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` / page script
`document.startViewTransition()` → snapshot and pseudo-element animation in
Gyre/paint → Frame. Prove with `page_view_transitions` loopback cases.

## Result

_Not started._
