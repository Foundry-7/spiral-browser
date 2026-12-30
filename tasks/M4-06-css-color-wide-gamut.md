---
id: M4-06
title: CSS Color 4/5 wide-gamut values and gamut mapping
status: todo
branch:
agent:
depends_on:
  - M4-05
  - M3-78
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - tasks/M4-06-css-color-wide-gamut.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre color_space"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M4-06 — CSS Color 4/5 wide-gamut values

## Goal

1. Parse and compute the CSS Color 4/5 functions used on the web: `lab()`,
   `lch()`, `oklab()`, `oklch()`, `hwb()`, `color()` for predefined RGB/XYZ
   spaces (srgb, display-p3, a98-rgb, prophoto-rgb, rec2020, xyz-d50/d65) and
   `color-mix()` in the working colour space from M4-05, including alpha
   premultiplication and missing components.
2. Preserve wide-gamut computed values through inheritance, interpolation and
   paint instead of truncating each value to 8-bit sRGB at parse time; map
   out-of-gamut results to the output gamut with CSS's gamut-mapping
   algorithm rather than naive clipping.
3. Keep existing hex/named/rgb()/rgba() rendering byte-identical; unknown
   functions/colour spaces stay invalid declarations and fall back as CSS
   requires. CSS Color HDR spaces/functions are owned by M5-04.

## Reachability

`spiral-fmt` CSS value parsing → Gyre cascade/computed values (`ResolvedStyle`)
→ `spiral-paint` fills/borders/gradients → M4-05 output conversion. Prove
with a layout-wpt colour case and `color_space` unit tests for parsing,
conversion, `color-mix()` and gamut mapping.

## Result

_Not started._
