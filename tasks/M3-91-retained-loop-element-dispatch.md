---
id: M3-91
title: Element-target listener dispatch on the retained loop
status: done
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
the hit node as `event.target`. Clicks that land on an
enabled form control go `ShellApp::click_at` →
`BrowserToRenderer::FieldClick` → renderer
`dispatch_click_listeners` → `field_click` activation.
`retained_event_loop.rs` covers both an element listener on
the clicked band itself (mutating by id via `event.target`)
and a control click listener before activation.

## Result

Done. Fix round for PR #237 review blockers.

What changed:

- `spiral-renderer`: `dispatch_click_listeners` now
  resolves the event target to the nearest Element ancestor of
  the layout hit (a text-run hit no longer becomes a Text-node
  `event.target`), walks only Element nodes in the bubble
  chain, and dispatches the `document`/`window` stages through
  `dispatch_page_event_with_current_target` with the same
  resolved hit element as `event.target` (falling back to the
  document/window wrapper on empty viewport space).
- Tests: `retained_event_loop.rs` adds
  `element_click_on_text_inside_band_targets_the_element`
  (clicking the band glyphs at `(12, 10)` still targets `#band`)
  and
  `document_and_window_click_listeners_target_the_hit_element`
  (document and window listeners both see `event.target === band`
  on a glyph click).
- `spiral-vortex`: corrected the `install_page_dom` doc comment
  to describe its `(document, window, node cache)` triple.
- Earlier M3-91 work still in this PR: `spiral-vortex`
  `Vortex::live_node(id)` over the identity-cached
  `live_node_value` builder; public
  `dispatch_page_event_with_current_target` with separate
  `event.target`/`event.currentTarget`; renderer
  `RetainedRuntime::live_node`; `field_click` target walk
  factored into `form_control_hit`, with `FieldClick` dispatching
  click listeners on enabled form controls before activation;
  element-listener and control-click tests; `CHANGELOG.md`
  records the user-visible change.

Commands run in this worktree (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` — clean.
- `cargo test -p spiral-browser --test retained_event_loop
  document_and_window_click_listeners_target_the_hit_element` —
  first run failed on the new test's expected text prefix (test
  expectation bug, fixed by prefixing the page's document/window
  report strings); reran: 1 passed.
- `cargo test -p spiral-browser --test retained_event_loop` —
  10 passed, 0 failed.
- `cargo test -p spiral-vortex` — 241 unit passed (2 ignored) +
  38 surface passed, 0 failed.
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings`, full
  workspace tests and doc-tests, build, orphan-exports,
  tool-coverage, doc-drift 0 findings).

Leftovers: none. Element listeners remain click-only on
this loop; the broader event/observer surface stays in
M4-21.
