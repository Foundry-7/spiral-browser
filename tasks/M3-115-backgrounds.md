---
id: M3-115
title: Background repeat/size/position and shorthand order
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - tasks/M3-115-backgrounds.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-115 — Background repeat/size/position and shorthand order

Leftover from M3-78 (M3-52 backlog). Paint draws one
`background-image` tile at natural size from the
padding-box origin. Remaining spec surface:

- `background-repeat` (repeat/no-repeat/repeat-x/
  repeat-y/space/round), `background-size` (cover/
  contain/explicit lengths) and `background-position`
  tiling and placement.
- The `background` shorthand does not expand to its
  longhands in the cascade: only the image URL is
  extracted from it, so `background: url(x) red`
  paints no colour, and shorthand-then-longhand /
  longhand-then-shorthand order is wrong in both
  directions (a later shorthand must reset earlier
  longhands and vice versa).

## Goal

- Expand `background` into longhands in the cascade
  (colour, image, repeat, position, size, origin/clip
  as modelled) respecting source order both ways.
- Tile/size/position the image in paint per the
  longhands; keep the single-tile default identical
  when they are initial.

## Reachability

Renderer cascade → paint backgrounds (images fetched
by the M3-52 loader). Proof: paint unit tests with a
synthetic `PaintImage` store plus a layout-wpt case
for the shorthand colour (no fetched image needed).

## Result

_Not started._
