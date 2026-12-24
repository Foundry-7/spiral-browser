---
id: M3-57
title: Draw text with real fonts
status: done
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

`main.rs` (PNG slice and `--window`) → slice/renderer
layout (Gyre shaped measurement) → paint `DrawText` →
`SoftwareRenderer` outline glyphs → every page.

## Result

Done (ADR 0047). Bundled subsetted Noto faces (Sans and
Serif × regular/bold/italic/bold-italic, Sans Mono
regular/bold — Mono has no italic cut, ~2.0 MB embedded
via `spiral_gyre::fonts`; provenance, per-file hashes
and the subsetting command in
`crates/spiral-gyre/assets/fonts/README.md`, OFL licence
alongside). The family was switched from the first
candidate, DejaVu, at the owner's direction in review:
DejaVu's wide letterforms read as the default-Linux
look; Noto is the neutral professional face. All faces
share units-per-em 1000. The cascade resolves `font-family` (generic
families plus common named families), `font-weight`
(≥600/bold) and `font-style` (italic/oblique) into a
`TextFont` carried on text lines and `RenderOp::DrawText`;
UA defaults make `strong`/`b`/headings bold, `em`/`i`
italic and `code` & friends monospace. Layout measures
words by harfrust-shaped advances over the same faces
(measured through a small word-width cache), paint
carries the font, and the software rasteriser fills
unhinted skrifa outlines with 4× supersampled coverage
and a per-renderer glyph cache, advancing by the shaped
advances and placing glyphs floor-wise so tile-space and
frame-space renders stay pixel-identical (the M2-14
tile tests pin this). Uncovered characters draw the
face's `.notdef` box, never blank. The 5×7 bitmap font
now draws only the window permission prompt (browser
chrome outside the display list).

Commands run (in this worktree, macOS):

- `cargo test -p spiral-browser --test page_fonts` —
  4 passed (1 ignored capture): é/α/ж/ß draw ink at 64px;
  bold ink exceeds regular, italic/serif/mono frames all
  differ from regular, mono is wider, italic slant leans;
  UA `<strong>`/`<code>` faces apply with no author
  styling; a div wraps at the shaped width of its text.
  Screenshot evidence in
  `crates/spiral-browser/tests/fixtures/page-fonts.png`
  (ignored `capture_fonts_screenshot`, regenerated with
  `SPIRAL_SCREENSHOT_OUT` set): Café, Greek, Cyrillic,
  bold, italic, serif and mono lines all upright.
- `cargo test -p spiral-gyre -p spiral-paint -p spiral-render`
  and `cargo test -p spiral-browser` — green after
  converting the exact old-model width expectations to
  shaped-advance oracles and regenerating the screenshot
  fixtures (below).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports, doc-drift),
  re-run after the record edits below.

Deviations recorded: `crates/spiral-browser/tests/fixtures/alpha-slice.png`
and `beta-slice.png` regenerated (outside `owns:`; the
screenshot gate in `window.rs` requires deliberate
regeneration on a deliberate rendering change, and its
comment now records M3-57), and the capture PNG committed
at `crates/spiral-browser/tests/fixtures/page-fonts.png`
(evidence fixture beside the owned `page_fonts.rs` test).
The M3 gate's fonts row stays pending on M3-46's reviewed
pictures; no gate line changed (doc-drift green).

Review round 1 (cross-vendor) returned REQUEST CHANGES
with two blockers, both fixed: `RenderOp::bounds` for
`DrawText` now covers the face's ascent+descent extent
(plus slack), with a descender-crossing tile regression
test proving tiled == direct renders; and the rasteriser
is a scanline fill capped at a 512px em raster with
bounded upscale to a pixel-capped mask (huge sizes are
tested for bounded, visible output). Nits fixed too:
stale fixed-model docs in `text.rs`/`measure.rs`,
unquoted multi-word family names joined before matching,
and `word_width`'s zero-advance fallback removed so
layout and draw cannot diverge.

Review round 2 (cross-vendor) returned REQUEST CHANGES
again, both fixed: bounds now also cover negative left
bearings (1.25em left slack, with a J-crossing tile
test) and the deeper-than-descent ink found at 100px
(extra vertical slack, paint bounds test); the glyph
cache is bounded by total bytes (8 MiB budget, tested)
instead of 512 entries alone. Also from round 2:
non-zero winding fill (TrueType's rule), monotonic
upscale scale, and longest-joined family-name matching
per position. The Noto swap above landed in this round;
fixtures and the capture PNG were regenerated for the
new faces and scanline coverage. PR size is ~1.4k
counted lines: the shaping → measure → paint →
rasterise chain only exists whole, so splitting would
strand half-wired slices; it stays one task under the
1,500 split line.

Leftovers (each names its owner):

- `@font-face` downloads, system/bundled fallback for
  scripts outside the subset (CJK, Arabic, …) and colour
  emoji → M3-69 (created in this PR; goal 3 of this task
  asked for them to be named here).
- The `font:` shorthand is not parsed into longhands →
  M3-13.
- Hinted glyph rendering (the rasteriser is unhinted by
  ADR decision) → M3-12, whose GPU path takes the shaped
  glyph items.
