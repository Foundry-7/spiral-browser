# ADR 0047 — Page text uses bundled outline fonts

- **Date:** 2026-12-24
- **Status:** Accepted (implemented on branch `task/M3-57` for owner review; not yet merged)
- **Task:** M3-57
- **Builds on:** M2-12 (harfrust shaping over skrifa behind
  Gyre's text module, with no consumer), M3-39 (text drawn
  where layout puts it)

## Context

All page text was drawn from a built-in 5×7 bitmap font
covering ASCII; any other character (even `é`) drew as a
blank space of the right advance. Shaping with real fonts
existed (`spiral_gyre::text::shape`) but nothing drew its
output, and layout measured with a fixed model
(`char_width = font_size * 0.5` per column) that no drawn
glyph ever matched. The task requires shaped, measured and
drawn outline text in regular, bold and italic, with
`font-family` picking serif, sans-serif or monospace with
fallback, and an ADR deciding bundled versus system fonts.

## Decision

1. **Bundled fonts win.** System fonts were rejected for
   this step: the per-platform discovery directories, the
   macOS/Linux/Windows sandbox read rules a confined
   renderer would need for them, and the non-determinism
   they inject into layout widths (different faces on every
   CI runner and user machine, against this repo's
   byte-identical fixture culture) cost more than they buy
   while the renderer is pre-alpha. Bundled faces are
   mapped into every binary that links Gyre (browser,
   renderer, slice), so no sandbox file-read rule is needed
   at all — the fonts arrive with the executable the
   sandbox already permits. System-font fallback for
   scripts the bundle does not cover (CJK, colour emoji)
   is a recorded follow-up (M3-69), not a silent gap.
2. **DejaVu 2.37, subsetted.** The bundle is twelve faces
   of DejaVu (Sans, Serif and Sans Mono, each regular,
   bold, oblique/italic and bold oblique/italic), taken
   from the official `dejavu-fonts-ttf-2.37.zip`
   (SHA-256 `7576310b219e04159d35ff61dd4a4ec4cdba4f35c00e002a136f00e96a908b0a`,
   verified against the checksum published at
   dejavu-fonts.github.io) and subsetted at vendoring time
   to Latin, Latin Extended, Greek, Cyrillic, combining
   marks and common punctuation/symbols (the exact ranges
   and command live in
   `crates/spiral-gyre/assets/fonts/README.md`). Subsetting
   takes the bundle from ~5.2 MB to ~1.6 MB. The DejaVu
   licence (Bitstream Vera terms plus public-domain
   changes) permits redistribution with its notice;
   `LICENSE-DejaVu.txt` travels with the faces.
3. **One face set measures and draws.** Gyre owns the
   faces (`spiral_gyre::fonts`): layout measures words by
   shaping them with harfrust over the selected face (with
   per-character fallback across the bundle) and summing
   the shaped advances, and paint carries the resolved
   family/weight/style on each `DrawText`, so the software
   rasteriser draws glyph outlines from the same shaping
   result layout measured. `font-family` resolves a list
   to the first generic family it names (serif, sans-serif,
   monospace, or a small set of common named families
   mapped onto them); `font-weight` ≥ 600 and `bold` select
   the bold face, `font-style: italic|oblique` the
   oblique/italic face. Uncovered characters draw the
   selected face's `.notdef` glyph — visible, never blank.
4. **Unhinted outline rasterisation.** The software
   renderer fills scaled glyph outlines (skrifa, unhinted)
   with supersampled coverage. Hinting is not applied: at
   this engine's sizes the unhinted shapes are smooth at
   any size, and hinting would make the rasteriser depend
   on per-face bytecode. The 5×7 bitmap font remains only
   for browser chrome drawn outside the display list (the
   permission prompt backplate); page text never uses it.

## Consequences

- Text on real pages is legible non-ASCII outline type,
  and layout widths are the drawn widths: wrapping,
  centring and line breaks move to the real advances, so
  committed fixture PNGs and pixel-exact test expectations
  are regenerated for the new metrics (recorded in the
  M3-57 Result).
- Every binary linking Gyre grows by the ~1.6 MB bundle.
  Subsetting further (or dropping to fewer faces) is a
  vendoring-time change recorded in the assets README.
- Scripts outside the subset (CJK ideographs, Arabic,
  Devanagari, colour emoji) measure and draw as `.notdef`
  boxes until M3-69 adds download/system fallback;
  `@font-face` downloads are also M3-69.
- Bold differs from regular by face, not by smearing:
  `font-weight` keywords and numbers resolve to the two
  bundled weights only (no variable-font interpolation).

## Wiring

M3-57 (`spiral_gyre::fonts` face bundle and descriptors,
font-aware measurement in `spiral-gyre::measure`, the
`font` fields on cascade results, text lines and
`RenderOp::DrawText`, and outline rasterisation in
`spiral-render`).
