---
id: M3-38
title: Page text is drawn from a transposed font table
status: todo
branch:
agent:
depends_on:
  - M3-34
owns:
  - crates/spiral-render/
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/
  - tasks/M3-38-bitmap-font-orientation.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-render glyph_orientation"
  - "just check"
---

# M3-38 — Page text is drawn from a transposed font table

Found in M3-34 slice 4. `spiral_render::font` stores each glyph as
columns (five of seven bits, least significant bit at the top), but
its docs and `software.rs` treat the bytes as rows. Every glyph in
rendered pages is transposed and clipped, so page text is
unreadable. The permission prompt in `window.rs` reads the table
correctly and shows the intended shapes.

## Goal

1. The software renderer draws upright, complete glyphs, and the
   font docs state the real layout.
2. A test named `glyph_orientation` checks an asymmetric letter
   (such as "h" or "F") pixel by pixel.
3. Reference images that change are regenerated and looked at, with
   before and after attached to the PR.

## Reachability

`main.rs` (PNG slice and `--window`) → paint → `SoftwareRenderer`,
for all page text.

## Result

_Not started._
