---
id: M4-19
title: Dialogs, popovers, details and the top layer
status: todo
branch:
agent:
depends_on:
  - M3-58
  - M3-78
owns:
  - crates/spiral-dom/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-vortex/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_dialogs.rs
  - tasks/M4-19-dialogs-popovers-top-layer.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre top_layer"
  - "cargo test -p spiral-browser --test page_dialogs"
  - "just check"
---

# M4-19 — Dialogs, popovers, details and the top layer

## Goal

1. `<dialog>` modal/non-modal `show()`, `showModal()`, `close()`, `returnValue`, `cancel`/`close` events and `closedby` semantics; modal dialogs render in the top layer, making the rest of the document inert for focus/hit-testing/selection.
2. Popover API: `popover` auto/manual/hint, `showPopover()`/`hidePopover()`/`togglePopover()`, `beforetoggle`/`toggle` events with `ToggleEvent.source`, light dismiss, nested auto/hint ordering, `:popover-open` and `:open` pseudo-classes and `::backdrop`.
3. `<details>`/`<summary>` open/close behaviour, `name` exclusive accordions, `toggle` event, `::details-content` and `content-visibility` interaction; top-layer ordering and Escape handling share one stack with M3-55 focus handling.
4. Paint/focus/hit-testing/accessibility ordering for top-layer elements is covered by `page_dialogs.rs`; tests pin modal inertness, Escape/backdrop close and popover light dismiss.

## Reachability

Renderer DOM state → top-layer stack → Gyre layout/paint (`::backdrop`, top-layer order) → `SoftwareRenderer` → Frame; pointer/keyboard handlers dispatch through Vortex. Prove with `top_layer` unit tests and `page_dialogs` loopback pages.

## Result

_Not started._
