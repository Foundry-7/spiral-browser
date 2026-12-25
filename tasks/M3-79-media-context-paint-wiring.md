---
id: M3-79
title: Media context for paint, find and hit-testing
status: todo
branch:
agent:
depends_on:
  - M3-13
owns:
  - crates/spiral-browser/
  - crates/spiral-paint/
  - crates/spiral-gyre/
  - tasks/M3-79-media-context-paint-wiring.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test media_context_paint"
  - "just check"
---

# M3-79 — Media context for paint, find and hit-testing

M3-13 evaluates `@media`/`@supports` against the layout
viewport by baking the author sheet inside
`LayoutEngine::layout_with_image_sizes`. Everything that
resolves styles outside layout still calls
`ResolvedStyle::resolve` with no media context, so it
disagrees with layout wherever a conditional rule carries
paint-affecting properties:

- Paint (`slice.rs`, `display_list.rs` callers of
  `PaintEngine`): `@media { … background-color: … }` lays out
  at the media size but paints the unconditional colour.
- Find (`find.rs`) and renderer hit-testing
  (`spiral-renderer.rs` `ResolvedStyle::resolve` call sites):
  `display` etc. inside `@media` are invisible there.
- Stylesheet collection: the renderer's
  `style_media_applies` pre-filter drops a whole
  `<style media="…">` / `<link media="…">` sheet unless the
  attribute is a bare `all`/`screen` token, instead of
  evaluating the attribute the way layout evaluates `@media`
  rules (M3-13 left the gate as noted subset).

## Goal

Thread one media context (the current `PageView` viewport)
through paint, find and hit-testing so every style
resolution in a frame agrees with that frame's layout:

- Widen or wrap the Gyre media API (`MediaContext` is
  `pub(crate)` today) and give `PaintEngine` a
  media-carrying entry point; update the `spiral-browser`
  callers (`slice.rs`, `display_list.rs`) to pass the view
  viewport. Keep the existing no-context entries working for
  callers that genuinely have no viewport.
- Resolve find/hit-test styles under the retained frame's
  viewport where one is retained.
- Replace the `media` attribute pre-filter with evaluation
  against the same context (collect the sheet; layout bakes
  conditional rules), keeping the `type` and `rel` gates.

## Reachability

Shell navigate → renderer layout (media baked, M3-13) →
browser paint/find/hit-test (this task) → window. Proof: an
integration test in `crates/spiral-browser/tests/` renders a
page whose `@media` rule sets `background-color` through the
slice pipeline at two viewports and asserts the painted
colour follows the viewport, the path a user drives.

## Result

_Not started._
