---
id: M3-130
title: Colour emoji glyph rendering
status: done
branch: task/M3-130
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-69
owns:
  - crates/spiral-render/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-browser/tests/page_fonts.rs
  - docs/decisions/
  - tasks/M3-130-colour-emoji.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fonts"
  - "just check"
---

# M3-130 — Colour emoji glyph rendering

M3-69 (ADR 0054 decision 5) recorded colour emoji as an explicit gap:
emoji codepoints measure and draw as `.notdef` because the rasteriser
composes single-colour glyph outlines only.

## Goal

1. Compose colour emoji glyphs in the software rasteriser for COLR/CPAL
   layered outlines and/or embedded bitmap strikes (CBDT/sbix); the ADR
   records which format is supported and which remains a named gap with
   its own follow-up task. The remaining colour-font tables, TTC/OTC
   collections and `font-palette` are owned by M4-13.
2. The emoji advance comes from the chosen font's metrics and its ink
   from the colour layers/strike, drawn on the page's text run at the
   correct baseline; single-colour text paths stay unchanged.
3. Extend `page_fonts` with a page loading a small, licensed, committed
   colour-emoji test fixture through `@font-face` and assert colour
   pixels appear (the fixture is test data, not bundled product font).

## Integration sketch

Renderer `load_page_fonts` → `FontFaceSource`/`WebFontFace` registry →
Gyre shaping (`TextFont`) → display list `DrawText` → `spiral-render`
software rasteriser colour compositor. Boundary: page bytes enter only
through the shared loader's policy and budget path; no new file or
network access; the test fixture is not bundled into the browser.

## Reachability

`spiral-browser` `main.rs` window/agent sessions → renderer
`load_page_fonts` → `WebFontRegistryHandle` → Gyre `TextFont`
selection/shaping → paint `DrawText` → `spiral-render`
`SoftwareRenderer::draw_text` → `spiral_gyre::fonts::color_layers`
COLRv0/CPAL layer compositor. Not reachable from the browser-process
PNG slice (`render_html_frame`) until M3-64 brings subresource parity
(there are no `@font-face` faces in that slice).

## Result

Implemented COLRv0/CPAL layered colour emoji (ADR 0058):

- `crates/spiral-gyre/src/fonts.rs`: new public `ColorLayer` and
  `color_layers(bytes, glyph_id)` resolve a glyph's ordered COLRv0
  layer glyph ids and palette-0 RGBA colours through the existing
  `skrifa`/`read-fonts` dependency; missing/malformed COLR/CPAL data
  returns `None` (fail closed to the single-colour path). Added
  colocated unit tests for layer resolution/fail-closed and for the
  chosen Twemoji face's 512-upem one-em emoji advance.
- `crates/spiral-render/src/software.rs`: `draw_text` now composes a
  COLRv0 glyph's layers in record order through the bounded outline
  glyph cache (`cached_outline_glyph` helper) in each layer's CPAL
  colour at the shaped pen/baseline; non-colour glyphs keep the
  existing single-colour path unchanged. Added a rasteriser test
  asserting yellow/dark palette ink, chromatic pixels, the em advance
  of two emoji, and monochrome Latin text.
- `crates/spiral-gyre/tests/fixtures/fonts/twemoji-colr.ttf` (Twemoji
  Mozilla v0.7.0, 1,474,284 bytes, COLRv0/CPAL, Apache-2.0 code /
  CC-BY-4.0 art with `LICENSE-Twemoji.md` and README provenance/hash)
  as test-only fixture, not bundled into the browser.
- `crates/spiral-browser/tests/page_fonts.rs`: loopback `@font-face`
  `/emoji` and `/emoji-twice` cases prove palette colour pixels (yellow
  face) through the confined renderer, the second emoji advancing by
  the face's 1em metric, while `/emoji-sans` (no page face) stays
  monochrome `.notdef`.
- `docs/decisions/0058-colour-emoji.md` + `README.md` index and
  `CHANGELOG.md` record COLRv0/CPAL supported and COLRv1 paint graphs,
  bitmap strikes (`CBDT`/`CBLC`, `sbix`), SVG, collections and
  `font-palette` as the named gap owned by `tasks/M4-13-colour-fonts-collections-palettes.md`.
- No changes needed in `crates/spiral-paint/` (existing `DrawText`
  bounds/shaping already cover the face's metric advance).
- `docs/product-feature-map.md` lines 57 and 67 updated from open to
  done for M3-130 (named by `scripts/audit-doc-drift.sh` after the
  status flip).

Commands run (exact outcomes):

- `cargo test -p spiral-gyre fonts::tests::color_layers_read_colrv0_cpal_layers_and_fail_closed`
  — 1 passed.
- `cargo test -p spiral-gyre fonts::tests::colour_emoji_advance_comes_from_the_chosen_face`
  — 1 passed.
- `cargo test -p spiral-render color_emoji_draws_palette_layers_at_face_advance`
  — 1 passed (after correcting the test's dark-brown threshold and
  excluding the white background from its ink-column helper).
- `cargo test -p spiral-browser --test page_fonts` — 7 passed, 1
  ignored (evidence capture), 0 failed.
- `cargo fmt --all -- --check` — clean after `cargo fmt --all`.
- `just check` — ALL GREEN (fmt, clippy, workspace tests, build,
  orphan exports and doc drift: 0 findings across 19 checks).
- `bash scripts/audit-doc-drift.sh` — after moving M3-130 in
  `docs/product-feature-map.md`, OK: 0 doc-drift findings across 19
  checks.

Leftovers: COLRv1 paint graphs (gradients/transforms/compositing),
embedded bitmap strikes (`CBDT`/`CBLC`, `EBDT`/`EBLC`, `sbix`),
OpenType-SVG, TTC/OTC collections and `font-palette` stay unsupported
by name and are owned by existing
`tasks/M4-13-colour-fonts-collections-palettes.md`. Nothing else left
open.