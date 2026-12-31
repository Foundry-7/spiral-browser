# ADR 0058 — COLRv0/CPAL colour emoji composition; other colour tables to M4-13

- **Date:** 2027-01-01
- **Status:** Accepted (implemented on branch `task/M3-130`)
- **Task:** M3-130
- **Builds on:** ADR 0047 (bundled outline fonts), ADR 0054
  (web fonts and fallback, which recorded colour emoji as the
  remaining gap), ADR 0056 (wider bundled script fallback faces)
- **Supersedes:** nothing; closes ADR 0054 decision 5 for the
  COLRv0/CPAL subset and names the rest for M4-13.

## Context

ADR 0054 decision 5 recorded colour emoji as an explicit gap: emoji
codepoints measured and drew as `.notdef` because the rasteriser
composed single-colour glyph outlines only. M3-130 asks the software
rasteriser to compose colour emoji glyphs for COLR/CPAL layered
outlines and/or embedded bitmap strikes (`CBDT`/`sbix`), with the
emoji advance from the chosen face's metrics and its ink from the
colour layers drawn at the text run's baseline, leaving single-colour
text paths unchanged. The remaining colour-font tables, TTC/OTC
collections and `font-palette` are owned by M4-13.

## Decision

1. **COLRv0 layered outlines with the CPAL palette 0 are supported.**
   `spiral_gyre::fonts::color_layers` resolves a glyph's COLRv0 base
   record to its ordered `(layer glyph id, palette colour)` list in
   the face's CPAL palette 0 (`ColorLayer`); malformed or inconsistent
   tables, a face without COLR/CPAL, or a glyph with no COLRv0 record
   resolve to `None` (fail closed — the caller keeps the single-colour
   outline path). The software rasteriser
   (`spiral-render::software::SoftwareRenderer`) draws each layer's
   outline through the same outline rasteriser and bounded glyph cache
   in record order, in its own palette RGBA colour, at the glyph's
   shaped pen position and baseline, ignoring `DrawText` colour as CSS
   Fonts requires for colour glyphs. Layered `DrawText` runs are
   otherwise unchanged: shaping picks the covering face first, the
   advance is the face's shaped advance scaled by its own units per
   em, and non-colour glyphs take the existing single-colour path
   bit-for-bit.
2. **The named gap: all other colour tables, owned by M4-13.**
   COLRv1 paint graphs (gradients, transforms, compositing, clipping),
   embedded bitmap strikes (`CBDT`/`CBLC`, `EBDT`/`EBLC`, `sbix`),
   OpenType-SVG tables, TTC/OTC collections and CSS `font-palette`
   remain unsupported and are the recorded follow-up in M4-13. A
   COLRv1-only glyph, a bitmap-only emoji face or an SVG emoji face
   therefore falls through to the base outline/`.notdef` path until
   M4-13 lands; this is named, not silent.
3. **Fixture is test data only, committed and licensed.** The
   `page_fonts` and unit tests use `twemoji-colr.ttf` (Twemoji Mozilla
   v0.7.0 from mozilla/twemoji-colr, 1,474,284 bytes, COLRv0 + CPAL,
   units per em 512, 3,689 base glyphs, 33,179 layer records, one
   1,063-colour palette; code Apache-2.0, art Twemoji CC-BY-4.0 with
   `LICENSE-Twemoji.md` beside it) under
   `crates/spiral-gyre/tests/fixtures/fonts/`. It is not bundled into
   the browser; a page supplies colour font bytes only through the
   existing `@font-face` loader budget and policy path. No dependency
   is added: the tables are read through the existing `skrifa`/`read-fonts`
   dependency.

## Consequences

- A page that supplies a COLRv0/CPAL emoji face through `@font-face`
  draws palette-coloured emoji at the face's own metric advance through
  the confined renderer; the bundled fallback still draws monochrome
  `.notdef` for bare emoji with no page face.
- The software rasteriser gains one small per-layer composite path and
  reuses the bounded outline glyph cache per layer glyph; the existing
  single-colour text path and its fixture output are unchanged.
- Modern emoji faces that rely on COLRv1 gradients, bitmap strikes or
  SVG, plus palette overrides and collections, still need M4-13.

## Wiring

M3-130: `spiral_gyre::fonts::color_layers` / `ColorLayer`
(`crates/spiral-gyre/src/fonts.rs`), the layered colour branch and
`cached_outline_glyph` helper in
`spiral-render::software::SoftwareRenderer::draw_text`, the Gyre font
and `spiral-render` rasteriser unit tests, and the loopback
`@font-face` colour-emoji case in
`crates/spiral-browser/tests/page_fonts.rs`. Call path:
renderer `load_page_fonts` → `WebFontRegistryHandle` →
Gyre `TextFont` selection/shaping → paint `DrawText` →
`SoftwareRenderer` colour-layer compositor.