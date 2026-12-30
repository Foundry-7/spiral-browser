---
id: M4-09
title: CSS border-radius, box-shadow, text-shadow and rounded clipping
status: todo
branch:
agent:
depends_on:
  - M3-113
  - M3-115
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - tests/layout-wpt/
  - tasks/M4-09-border-radius-shadows.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-paint radius"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M4-09 — CSS border-radius, shadows and rounded clipping

## Goal

1. Resolve `border-radius` shorthands/longhands with elliptical radii and
   overlap scaling; paint rounded backgrounds and borders with the exact
   corner curve and clip child/background content to the rounded padding box
   where `overflow` clips.
2. Resolve and paint `box-shadow` (outer and inset, offsets, blur, spread,
   multiple shadows, currentColor) and `text-shadow` (offset, blur, colour,
   multiple) with bounded blur passes and correct stacking order under
   M3-113.
3. Keep background painting from M3-115 (images, gradients from M4-08) valid
   inside rounded boxes; leave filters/backdrop-filter as a named leftover
   with a task if not delivered.

## Reachability

Gyre cascade `ResolvedStyle` fields → paint rounded-rect/clip/shadow ops →
`SoftwareRenderer` anti-aliased rasterisation → Frame. Prove with `radius`
paint unit tests and layout-wpt reftests for rounded backgrounds, inset/
outer shadows and text-shadow.

## Result

_Not started._
