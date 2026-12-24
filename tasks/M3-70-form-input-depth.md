---
id: M3-70
title: Form input depth (IME preedit, selection, select menus)
status: todo
branch:
agent:
depends_on:
  - M3-55
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/tests/window_forms.rs
  - tasks/M3-70-form-input-depth.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test window_forms"
  - "just check"
---

# M3-70 — Form input depth (IME preedit, selection, select menus)

M3-55 landed the reachable slice: fields draw, focus and
type via committed system text input, and submissions run
end to end. Recorded subsets from that task land here.

## Goal

1. IME composition previews draw in the focused field
   (the window currently drops `Preedit` events and only
   committed text lands).
2. Text selection with the mouse/keyboard and the usual
   editing operations (select-all, cut/copy via the
   clipboard) in fields, textarea and the chrome editors.
3. `<select>` opens a real option menu on click/Enter
   instead of cycling (M3-55 cycles as its subset), and
   textareas scroll their content past the visible rows.

## Integration sketch

Window key/IME/pointer events → IPC field messages →
renderer field state (composition + selection join the
M3-55 FormState) → paint. Boundary unchanged: the
renderer holds field state; the browser routes input and
checks submissions (ADR 0042 shape).

## Reachability

`main.rs --window` → focused field → composition/selection
paint and edits → submit via `RendererHost` as in M3-55.

## Result

_Not started._
