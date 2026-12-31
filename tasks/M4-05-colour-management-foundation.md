---
id: M4-05
title: Colour management foundation — ICC/CICP, linear compositing, wide gamut
status: todo
branch:
agent:
depends_on:
  - M3-52
owns:
  - crates/spiral-core/
  - crates/spiral-imagedecoder/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-ipc/
  - crates/spiral-browser/
  - docs/decisions/
  - tasks/M4-05-colour-management-foundation.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-imagedecoder color_profile"
  - "cargo test -p spiral-render wide_gamut"
  - "cargo test -p spiral-browser --test page_color"
  - "just check"
---

# M4-05 — Colour management foundation

## Goal

1. ADR and implementation for colour conversion: parse ICC v4 profiles and
   CICP/NCLX colour metadata from PNG, JPEG, WebP, AVIF and JPEG XL; convert
   decoded pixels to a shared linear-light extended-sRGB/Display P3 working
   space instead of forcing every decoder to 8-bit sRGB.
2. Composite and paint in that linear working space (bounded float or 16-bit
   surfaces, not RGBA8) and convert once to the output surface, with gamut
   mapping and tone mapping to sRGB when the output is SDR sRGB. A display
   surface offering P3 negotiates it honestly; HDR output is M5-03.
3. Make `@media (color-gamut: srgb|p3|rec2020)` report the actual output
   capability and keep CSS colours/profiles lossless until the final
   conversion. Update `Color` and frame transport with a protocol bump if
   the frame payload changes; size/byte caps remain enforced.
4. Follow the repo's no-hand-rolled-crypto/vetted-crate rule for ICC/CMS
   work and record the chosen crate(s) and licence check in the ADR.

## Integration sketch

`spiral-imagedecoder` returns pixels + parsed colour metadata → renderer
paint/render composites in the linear working space (`spiral-paint`/
`spiral-render`) → `spiral-ipc` Frame carries the agreed pixel format to the
browser window → `spiral-browser` presents the final converted surface.
Any `IPCMessage` frame change bumps `PROTOCOL_VERSION` and preserves the
64 MiB/length checks; untrusted ICC/CICP parsing is bounded before
allocation.

## Reachability

`main.rs --window` → renderer `load_page_images` → decoder colour metadata →
paint/render colour-managed surface → Frame → window. Prove with
`page_color.rs` fixtures: sRGB, Display P3 and untagged images; a profile
that needs gamut mapping; and a `color-gamut` media-query check.

## Result

_Not started._
