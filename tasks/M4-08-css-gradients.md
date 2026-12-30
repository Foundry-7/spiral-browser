---
id: M4-08
title: CSS gradients — linear, radial, conic and repeating images
status: todo
branch:
agent:
depends_on:
  - M3-115
  - M4-06
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - tests/layout-wpt/
  - tasks/M4-08-css-gradients.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre gradient"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M4-08 — CSS gradients

## Goal

1. Parse `linear-gradient()`, `radial-gradient()`, `conic-gradient()` and
   their repeating forms in CSS image contexts, including angle/direction
   syntax, colour stops with positions, interpolation space hints and
   double-position stops.
2. Resolve gradients as CSS images consumed by `background-image` and the
   M3-115 background tiling/position/size pipeline; colours use the M4-06
   colour engine and interpolate in the requested space with missing-stop
   fix-up.
3. Rasterise gradients in `spiral-paint`/`spiral-render` under the same
   bounded pixel limits as decoded images, with no per-frame allocations on
   the static path; layout-wpt and paint unit cases pin output.
4. `border-image`, `mask-image` gradients and CSS Paint work are out of
   scope; record any leftover with its owning task.

## Reachability

`spiral-fmt` value parsing → Gyre `background-image` resolution → paint
gradient op → `SoftwareRenderer` tile fill. Prove with `gradient` unit tests
(parser, stops, interpolation, repeating) and a layout-wpt gradient case.

## Result

_Not started._
