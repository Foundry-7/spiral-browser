---
id: M3-110
title: Sticky positioning under scroll offsets
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-browser/
  - tests/layout-wpt/
  - tasks/M3-110-sticky-scroll.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-110 — Sticky positioning under scroll offsets

Leftover from M3-78 (M2-07 backlog). Sticky boxes are
laid out at their in-flow static geometry; the shell
scrolls by translating the painted frame, so a sticky
box never sticks. Spec behaviour: a sticky box offsets
within its containing block's scrollport as scrolling
proceeds, clamped to its inset and to its containing
block, and repaints (or repaints through the retained
frame's translation) at the stuck position.

## Goal

- Thread the scroll offset into layout (or into the
  frame translation seam) so sticky boxes paint at
  their stuck position for `top`/`bottom` (and `left`/
  `right` where horizontal scroll exists), clamped per
  spec.
- Keep the in-flow `sticky-in-flow` layout case green.

## Reachability

Shell scroll → renderer retained frame → Gyre layout
with the scroll offset → paint. Proof: a layout-wpt
case cannot scroll the shell, so prove the geometry
with a Gyre-level test at a non-zero scroll offset
plus the existing in-flow case.

## Result

_Not started._
