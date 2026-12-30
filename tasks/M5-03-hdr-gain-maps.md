---
id: M5-03
title: HDR image rendering and ISO 21496-1 gain maps
status: todo
branch:
agent:
depends_on:
  - M4-05
  - M3-12
owns:
  - crates/spiral-core/src/lib.rs
  - crates/spiral-imagedecoder/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-browser/
  - crates/spiral-browser/tests/page_color.rs
  - docs/decisions/
  - tasks/M5-03-hdr-gain-maps.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-imagedecoder gain_map"
  - "cargo test -p spiral-render hdr"
  - "cargo test -p spiral-browser --test page_color hdr"
  - "just check"
---

# M5-03 — HDR image rendering and gain maps

## Goal

1. Preserve real HDR through the M4-05 colour pipeline: decode 10/12-bit
   PQ/HLG AVIF and JPEG XL (using CICP/NCLX/ICC metadata) and apply
   ISO 21496-1 gain maps (including Ultra HDR JPEG's gain-map metadata) in
   `spiral-imagedecoder` with pre-allocation bounds.
2. Present HDR on capable outputs through the GPU compositor seam (M3-12):
   HDR surface acquisition/EDR/OS metadata with correct SDR reference-white
   anchoring, headroom-aware tone mapping and fallback to SDR on non-HDR
   displays; HDR images never leak bright pixels outside their frame.
3. Make `@media (dynamic-range: high)` report the real presentation
   capability and implement the user-preference cap from M5-04 when present;
   HEIC stays out of scope (platform-decoder trigger only).
4. Prove a gain-map JPEG and a PQ AVIF render HDR on a simulated HDR surface
   and SDR-tone-mapped otherwise via `page_color.rs` and renderer/decoder
   unit tests; committed minimal fixtures, no DRM/licence-encumbered assets.

## Integration sketch

`spiral-imagedecoder` returns HDR pixels + gain-map/colour metadata →
renderer paint/compositor in linear HDR working space → `spiral-ipc` Frame
(or HDR surface handle) to the browser window's HDR-capable presentation
path → window. Any frame/present protocol change bumps `PROTOCOL_VERSION`;
snapshot bytes stay capped; no new network/sandbox path.

## Reachability

`main.rs --window` → renderer `load_page_images` → decoder/gain-map →
paint/render HDR → Frame/present → window. Prove with `page_color` HDR cases
and decoder/render unit tests.

## Result

_Not started._
