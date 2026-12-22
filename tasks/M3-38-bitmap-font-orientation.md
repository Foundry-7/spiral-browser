---
id: M3-38
title: Page text is drawn from a transposed font table
status: done
branch: task/M3-38
agent: claude-opus-5-6
depends_on:
  - M3-34
owns:
  - crates/spiral-render/
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/
  - tasks/M3-38-bitmap-font-orientation.md
  - tasks/M3-39-text-advance-mismatch.md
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

The table data was right and its reader was wrong. `font::Glyph` is
now five columns (the two unused zero bytes per glyph are gone), the
docs say so, and `blit_glyph` reads columns. `glyph_orientation`
compares "F" and "h" pixel by pixel at 1x and 3x; it failed on the
old code. `alpha-slice.png` and `beta-slice.png` were regenerated and
viewed: letters are upright and complete.

Words still overlap where text runs share a line, because layout and
the renderer disagree on character width: M3-39.
