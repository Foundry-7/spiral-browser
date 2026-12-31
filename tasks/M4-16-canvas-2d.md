---
id: M4-16
title: Canvas 2D rendering
status: todo
branch:
agent:
depends_on:
  - M3-12
  - M3-83
  - M3-91
owns:
  - crates/spiral-vortex/
  - crates/spiral-render/
  - crates/spiral-paint/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_canvas.rs
  - docs/decisions/
  - tasks/M4-16-canvas-2d.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-render canvas"
  - "cargo test -p spiral-browser --test page_canvas"
  - "just check"
---

# M4-16 — Canvas 2D rendering

## Goal

1. Implement `<canvas>` layout/intrinsic sizing (CSS, width/height
   attributes, fallback content) and `getContext("2d")` with a documented
   2D subset: rects/paths, fills/strokes with colours/gradients/patterns,
   transforms, clipping, `globalAlpha`, compositing modes, `save`/`restore`,
   `drawImage` for loaded images, `getImageData`/`putImageData` and
   `toDataURL()` (PNG/WebP); software rasterisation in the renderer.
2. Bind the JS surface in Vortex behind typed-array/`ArrayBuffer` support
   from M3-83 and element dispatch from M3-91; canvas backing stores are
   size-capped and tainted rules block `getImageData` on cross-origin images
   without CORS.
3. Canvas drawing repaints at the existing renderer frame path; no WebGL,
   WebGPU or OffscreenCanvas in this task (M5-07 evaluates GPU APIs).
4. Prove script-drawn shapes, text/font usage, `drawImage`, image taint and
   `toDataURL` via `page_canvas.rs` pixel checks and `canvas` renderer tests.

## Reachability

Renderer page DOM/Canvas element → Vortex bindings → renderer 2D
rasteriser/display list → Frame → window. Prove with `page_canvas.rs`
loopback page drawing deterministic pixels and `canvas` unit tests.

## Result

_Not started._
