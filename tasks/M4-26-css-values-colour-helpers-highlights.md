---
id: M4-26
title: CSS values, colour helpers and custom highlights
status: todo
branch:
agent:
depends_on:
  - M4-06
  - M4-25
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-vortex/
  - tests/layout-wpt/
  - tasks/M4-26-css-values-colour-helpers-highlights.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre contrast_color"
  - "cargo test -p spiral-gyre attr_function"
  - "cargo test -p spiral-browser --test page_highlights"
  - "just check"
---

# M4-26 — CSS values, colour helpers and custom highlights

## Goal

1. Advanced CSS `attr()` (typed values, units, fallbacks, Interop 2026) in content and supported property contexts, with invalid/missing-attribute fallback semantics.
2. `light-dark()`, `color-scheme`, `contrast-color()` (Interop 2026) and `forced-color-adjust` hooks using the M4-05/M4-06 colour pipeline; colour-scheme changes driven by the browser's theme preference.
3. CSS Custom Highlight API (`CSS.highlights` `HighlightRegistry`, `Highlight`, `::highlight(name)` and document `highlights`) in Vortex/Gyre/paint, with range/selection DOM integration; custom highlights inherit painting order and do not mutate DOM.
4. Prove typed `attr()`, scheme-aware colours, contrast selection and highlight painting via Gyre unit tests, a `page_highlights.rs` loopback page and layout-wpt cases.

## Reachability

DOM/range → Vortex `CSS.highlights` → Gyre computed/paint highlight ranges → Frame. Prove with named tests.

## Result

_Not started._
