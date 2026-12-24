---
id: M3-57
title: Draw text with real fonts
status: claimed
branch: task/M3-57
agent: opencode/muse-ember-1.1
depends_on:
  - M3-39
owns:
  - crates/spiral-render/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-browser/src/
  - crates/spiral-browser/tests/page_fonts.rs
  - crates/spiral-sandbox/
  - Cargo.toml
  - docs/decisions/
  - docs/architecture.md
  - tasks/M3-57-real-fonts.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fonts"
  - "just check"
---

# M3-57 — Draw text with real fonts

All text is drawn from a built-in 5×7 pixel font that covers ASCII. Any
other character, even `é`, is drawn as a blank space
(`glyph_for_char`, `crates/spiral-render/src/font.rs`). Shaping with
real fonts exists (`spiral_gyre::text::shape`, M2-12) but nothing draws
its output. M3-12 listed this with GPU drawing; text should not wait for
that, so it moves here.

## Goal

1. Page text is shaped, measured and drawn with an outline font, smooth
   at any size, in regular, bold and italic.
2. `font-family` picks from serif, sans-serif and monospace, with
   fallback for characters the first font lacks.
3. Layout measures with the same font that is drawn (M3-39).
4. The ADR decides between bundled and system fonts. System fonts need a
   sandbox read rule on each platform; bundled ones need a licence and
   size decision.

Out of scope: `@font-face` downloads (needs M3-51) and colour emoji.
Name the task that takes them in the Result.

## Integration sketch

Renderer → font source chosen by the ADR → shaping → glyph outlines →
software rasteriser. If fonts come from the system, the browser opens
them or the sandbox profile allows read-only access to named font
folders and nothing else.

## Reachability

`main.rs` (PNG slice and `--window`) → every page.

## Result

_Not started._
