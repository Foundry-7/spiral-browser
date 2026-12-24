---
id: M3-55
title: Type into forms and submit them in the window
status: claimed
branch: task/M3-55
agent: opencode/muse-ember-1.1
depends_on:
  - M3-54
  - M3-56
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/tests/window_forms.rs
  - tasks/M3-55-window-forms.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test window_forms"
  - "just check"
---

# M3-55 — Type into forms and submit them in the window

Forms can be filled in and sent only by an agent (`submit_form`,
M2-21). A person using the window cannot search or sign in anywhere.

## Goal

1. Text fields, checkboxes, radio buttons, selects, text areas and
   buttons draw and take input. Password fields hide what is typed.
2. Keyboard focus moves with Tab and is visible.
3. Enter or the submit button sends the form by GET or POST, under the
   same rules as the agent path (starting page, `form-action`, mixed
   content, cookies).
4. Typing uses the system's text input, so other keyboard layouts, IME
   and paste work here and in the address bar. The window reads physical
   US keys today.

## Integration sketch

Key and text events (browser process) → IPC → renderer field state →
submit plan → browser checks it → navigation. Boundary: the renderer
holds the field contents; the browser decides whether and where a form
may be sent, as in ADR 0042.

## Reachability

`main.rs --window` → focused field → submit → `RendererHost`.

## Result

_Not started._
