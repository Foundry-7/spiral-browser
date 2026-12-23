# ADR 0045 — Image format coverage: browser parity, plus JPEG XL

- **Date:** 2026-12-23
- **Status:** Accepted (implemented on branch `task/M3-52` for owner review; not yet merged)
- **Task:** M3-52
- **Builds on:** ADR 0044 (shared subresource loader),
  M3-51 (brokered subresource fetches), M3-50 (page
  stylesheets in the cascade)

## Context

M3-52's task text asked for PNG, JPEG, WebP and GIF
decoding, AVIF shipped or recorded as a no-go, and SVG
named as a gap. The owner directed (2026-12-23) that
Spiral should match or exceed other browsers. The 2026
browser baseline decodes PNG, JPEG, GIF, WebP, AVIF and
SVG everywhere, and JPEG XL in Chrome and Firefox (whose
decoders are the pure-Rust `jxl-rs`); Safari's JPEG XL
support is later and narrower. Parity-plus therefore
means all seven formats.

## Decision

1. **Raster formats through the `image` crate**
   (PNG, JPEG, GIF, WebP; animated forms decode their
   first frame), **JPEG XL through `zenjxl-decoder`**
   (pure Rust, BSD-3-Clause; a maintained fork of the
   `libjxl/jxl-rs` decoder Chrome and Firefox ship, chosen
   for its header pre-read and built-in resource limits),
   **AVIF through `avif-rust`** (pure Rust, MIT; container
   dimensions checked before decode), and **SVG
   rasterised through `resvg` 0.45** (tiny-skia backend)
   at its intrinsic size, external resources unresolved,
   system fonts loaded once per process. The Imazen
   `zenavif`/`rav1d-safe` route was rejected: both are
   AGPL-3.0-only or commercial-licensed, which the repo's
   licence gate rejects for an MPL-2.0 codebase.
2. **One pre-allocation size gate for every format**
   (M3-52 goal 4): dimensions come from each format's
   header (`image` crate dimensions, JXL `read_header`,
   AVIF container `ispe`, SVG tree size) and must fit
   16384px per side and 16,777,216 total pixels before
   any pixel buffer is allocated; decoder allocator
   limits mirror the same caps. Decoding runs only in
   the sandboxed renderer on loader-fetched bytes.
3. **Stated subsets.** `<img src>` only (no `srcset` —
   M3-65); animated images show their first frame;
   CSS `background-image` paints one natural-size tile
   at the padding-box origin (repeat/size/position are
   M3-13's); only quoted `url("…")` references reach the
   cascade (unquoted `url(…)` fails in the CSS tokenizer
   — M3-58); intrinsic measurement inside flex/grid
   uses CSS/attribute sizes while `layout_element`
   applies full replaced sizing (completion is M3-13);
   SVG `<text>` depends on system fonts readable from
   the sandbox.

## Consequences

- Format coverage matches the browser baseline and
  exceeds it on JPEG XL where Safari is still behind;
  `<img>` and CSS backgrounds draw in the window.
- Four decoder stacks (one young pure-Rust AV1 decoder
  among them) join the dependency graph, all inside the
  licence gate; each has a cargo-fuzz target, and all
  run on untrusted bytes only inside the renderer
  sandbox behind the pre-allocation gate.
- Revisit triggers: upstream `jxl-rs` gaining the
  one-shot/limits ergonomics of its fork (migrate off
  the fork), `avif-rust` maturing or a licence-clean
  production AVIF decoder superseding it, and resvg's
  post-0.45 backend split settling.

## Wiring

M3-52 (`spiral-imagedecoder`, the renderer's image
loading, Gyre replaced sizing, paint image ops).
