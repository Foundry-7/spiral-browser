---
id: M4-24
title: Scroll snap and scrollbars
status: todo
branch:
agent:
depends_on:
  - M3-53
  - M3-110
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/window_scroll.rs
  - tests/layout-wpt/
  - tasks/M4-24-scroll-snap-scrollbars.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre scroll_snap"
  - "cargo test -p spiral-browser --test window_scroll snap"
  - "just check"
---

# M4-24 — Scroll snap and scrollbars

## Goal

1. CSS scroll snap (Interop 2026): `scroll-snap-type` (x/y/mandatory/proximity), `scroll-snap-align`, `scroll-snap-stop`, `scroll-padding-*`, `scroll-margin-*`, `scroll-snap-type` interaction with nested scroll containers, programmatic scrolls and resize/relayout.
2. Scroll container semantics: overscroll-behavior, scroll chaining/scrollbars, `scrollbar-gutter`, `scrollbar-width`/`scrollbar-color`, overlay scrollbar painting where the window supports it; keyboard/wheel/touchpad scrolling snaps on idle/fling end without jitter.
3. Preserve M3-53's clamped scroll and resize behaviour; snap layout/reflow after DOM or CSS changes re-snaps only when the spec requires.
4. Prove snap positions across container scroll/resize with `scroll_snap` unit tests, a `window_scroll` snap case and layout-wpt reftest.

## Reachability

Renderer scroll state → Gyre snap position computation → paint/window present; input from window/keyboard/wheel. Prove with named tests.

## Result

_Not started._
