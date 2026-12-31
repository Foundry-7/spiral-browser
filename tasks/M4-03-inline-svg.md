---
id: M4-03
title: Inline SVG and SVG document rendering
status: todo
branch:
agent:
depends_on:
  - M3-52
  - M3-58
owns:
  - crates/spiral-dom/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_svg.rs
  - docs/decisions/
  - tasks/M4-03-inline-svg.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_svg"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M4-03 — Inline SVG and SVG document rendering

## Goal

1. Paint inline `<svg>` in HTML flow and top-level `.svg` documents with a
   documented subset: `<svg>`/`<g>`/`<defs>`, paths, basic shapes,
   `viewBox`/preserveAspectRatio, transforms, fill/stroke/stroke-width,
   opacity, gradients, clip-path/mask, and a bounded `<text>` path.
2. Size inline SVG through normal CSS replaced-box rules (attributes,
   `width`/`height`/`viewBox`, max/min constraints) and keep `<img src=svg>`
   on the existing resvg path unless the ADR chooses to unify them.
3. External references (`<image href>`, external CSS, scripts) never escape
   the shared subresource/CSP policy; scripts inside SVG are inert and
   untrusted geometry is bounded before allocation.
4. Record the chosen architecture (native SVG paint subset or isolated
   vetted rasterisation) in an ADR; CSS/SMIL animation and filters beyond the
   subset are named leftovers with owning tasks.

## Integration sketch

Renderer parses/validates SVG in the DOM namespace from M3-58, resolves
declared internal resources only, paints through `spiral-paint` into the
existing display list, and rasterises in `spiral-render`. Any image fetch
still goes through `SubresourceLoader` under `Img`/CSP policy; no new
sandbox read or network path.

## Reachability

`main.rs --window` → renderer DOM → inline SVG layout/paint → Frame → window;
direct navigation to an `image/svg+xml` document renders through the same
renderer path. Prove with `page_svg.rs` pixel checks and a layout-wpt
reference.

## Result

_Not started._
