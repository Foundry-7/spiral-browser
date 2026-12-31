---
id: M3-130
title: Colour emoji glyph rendering
status: claimed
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

`main.rs` window/agent sessions → renderer page text → Gyre shaping →
paint → `SoftwareRenderer`. Not reachable from the browser-process PNG
slice until M3-64 brings subresource parity.

## Result

_Not started._