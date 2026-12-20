---
id: M3-12
title: GPU rasterisation behind the tile seam
status: todo
branch:
agent:
depends_on:
  - M3-01
owns:
  - crates/spiral-render/
  - crates/spiral-browser/
  - crates/spiral-gyre/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-render -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M3-12 — GPU rasterisation behind the tile seam

Wire the retained display list / TileCache seam (M2-14) to the vello/wgpu rasteriser untouched since consolidation, including the recorded glyph items: software.rs glyph_for_char call-site swap and shaped-glyph paint consumption (harfrust output from M2-12). Exit: windowed shell renders via GPU path with the M1-03 fixture PNGs still byte-identical on the software path; wgpu version condition recorded in M2-14 revisited.
