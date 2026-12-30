---
id: M4-27
title: CSS visual effects: shapes, masks, filters, blend modes and 3D transforms
status: todo
branch:
agent:
depends_on:
  - M4-09
  - M3-113
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - tests/layout-wpt/
  - tasks/M4-27-css-visual-effects-shapes-masks-filters-3d.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-paint clip_shape"
  - "cargo test -p spiral-paint filter_"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M4-27 — CSS visual effects: shapes, masks, filters, blend modes and 3D transforms

## Goal

1. Clipping and shapes: `clip-path` basic shapes + `shape()` (Interop 2026), `shape-outside` for float layout, `mask-image`/`mask-mode`/`mask-size`/`mask-position` (reusing image decoding), and `clip-path`/mask interaction with stacking/overflow.
2. Compositing and filters: `mix-blend-mode`, `background-blend-mode`, `isolation`, and CSS `filter` functions (blur, brightness, contrast, grayscale, invert, opacity, saturate, sepia, hue-rotate, drop-shadow) with `backdrop-filter` rims; bounded intermediate surfaces and correct group compositing.
3. 3D transforms: `perspective`, `perspective-origin`, `transform-style: preserve-3d`, `backface-visibility`, 3D transform functions and flattening/stacking semantics.
4. All effects run in the software rasteriser with tile/group bounds and no unbounded intermediate allocations; prove with paint unit tests and layout-wpt/visual reftests; unimplemented filter edge cases are named gaps.

## Reachability

Gyre computed values/style tree → paint effect groups/clips → `SoftwareRenderer` blur/blend/mask pipeline → Frame. Prove with `clip_shape`/`filter_` paint tests and layout-wpt cases.

## Result

_Not started._
