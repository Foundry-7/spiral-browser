---
id: M3-12
title: GPU rasterisation behind the tile seam
status: todo
branch:
agent:
depends_on:
  - M3-01
  - M3-19
owns:
  - crates/spiral-render/
  - crates/spiral-browser/
  - crates/spiral-gyre/
  - docs/research/
  - docs/decisions/
  - tasks/M3-12-gpu-rasterisation.md
accept:
  - "cargo test -p spiral-render --test gpu_matches_software"
  - "just check"
---

# M3-12 — GPU rasterisation behind the tile seam

Wire the retained display list / TileCache seam (M2-14) to the vello/wgpu rasteriser untouched since consolidation, including the recorded glyph items: software.rs glyph_for_char call-site swap and shaped-glyph paint consumption (harfrust output from M2-12). Exit: windowed shell renders via GPU path with the M1-03 fixture PNGs still byte-identical on the software path; wgpu version condition recorded in M2-14 revisited.

## Reachability

Shell `draw` → tiles from the renderer (M3-19) → GPU rasteriser behind the tile seam. Decide in the ADR whether rasterisation happens in the renderer or the browser process (GPU access from a sandboxed renderer is a trust-boundary choice). `gpu_matches_software.rs` compares GPU and software output for the fixture corpus within a stated tolerance.

## Result

_Not started._
