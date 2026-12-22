---
id: M3-39
title: Layout and the renderer disagree on character width
status: done
branch: task/M3-39
agent: claude-opus-5-6
depends_on:
  - M3-38
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/
  - tasks/M3-39-text-advance-mismatch.md
  - tasks/M3-40-html-body-default-display.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser drawn_text_fits_layout"
  - "just check"
---

# M3-39 — Layout and the renderer disagree on character width

Found in M3-38, visible once letters became legible. Layout gives each
character half the font size (`char_width` in
`crates/spiral-gyre/src/measure.rs`: 8px at 16px). The software
renderer scales the 5x7 font to the full font size and advances 6/7 of
it (`draw_text` in `crates/spiral-render/src/software.rs`: about
13.7px at 16px). Text is drawn about 1.7 times wider than the space
laid out for it, so neighbouring runs overlap and long lines run off
the page, as `alpha-slice.png` and `beta-slice.png` show.

## Goal

1. Layout and the renderer use one advance per character, including
   the wide characters `text.rs` counts as two columns.
2. A test named `drawn_text_fits_layout` checks that drawn text stays
   inside its laid-out box.
3. Reference images that change are regenerated and looked at.

## Reachability

`main.rs` (PNG slice and `--window`) → layout → paint →
`SoftwareRenderer`, for all page text.

## Result

The renderer now advances by layout's column width
(`measure::CHAR_WIDTH_EM`, two columns for wide characters). Layout
was kept because its half-em column is close to real fonts and other
layout tests rely on it. Glyphs keep their proportions, so letters
are smaller than before: 7/12 of the font size tall.

Width alone was not enough, because paint drew a wrapped run as one
long line. `LayoutNode::lines` now records each line's text, position
and font size, and paint draws those. That also fixed three smaller
mismatches: inherited font sizes were ignored when painting, "é" took
two cells, and layout counted a space at breaks inside "well-known"
or between ideographs.

`drawn_text_fits_layout` renders each text node alone and checks that
its pixels stay inside and fill its box; it failed on the old code.
Both reference images were regenerated and viewed.

Headings and paragraphs still share a line, and the page title is
drawn in the page: M3-40.
