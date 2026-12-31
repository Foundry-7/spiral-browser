---
id: M4-13
title: Colour-font formats, TTC/OTC collections and font palettes
status: todo
branch:
agent:
depends_on:
  - M3-128
  - M3-129
  - M3-130
  - M4-10
owns:
  - crates/spiral-gyre/
  - crates/spiral-render/
  - crates/spiral-browser/tests/page_fonts.rs
  - docs/decisions/
  - tasks/M4-13-colour-fonts-collections-palettes.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre color_font"
  - "cargo test -p spiral-browser --test page_fonts palette"
  - "just check"
---

# M4-13 — Colour-font formats, collections and palettes

## Goal

1. Close the colour-format matrix that M3-130 leaves partial: implement the
   remaining COLRv0/COLRv1 paint graphs (gradients, transforms, compositing),
   embedded bitmap strikes (`CBDT`/`CBLC`, `sbix`) and OpenType-SVG tables
   needed for common emoji/icon fonts, recording any unsupported table as a
   named gap with its own task.
2. Parse TrueType/OpenType collections (`ttcf` TTC/OTC) for page and
   engine-chosen faces, so bundled/system fallback from M3-129 and web CDN
   collections work; the existing sandbox read rules for system fonts stay
   unchanged.
3. Implement the CSS `font-palette` property and `@font-palette-values` rule
   (override colours, `base-palette`, `dark`/`light`), including cascade
   interaction and palette index validation.
4. Prove modern emoji and palette overrides draw colour pixels in
   `page_fonts.rs` using licensed committed fixtures, and malformed
   colour-font/collection tables fail closed.

## Reachability

Renderer `load_page_fonts` → Gyre face/collection parsing and colour glyph
composition (extending M3-130) → shaping/paint → `SoftwareRenderer` colour
compositor. Prove with `color_font` unit tests and `page_fonts` palette case.

## Result

_Not started._
