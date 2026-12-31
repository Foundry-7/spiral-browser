---
id: M4-12
title: Font loading lifecycle, CSS Font Loading API and metric overrides
status: todo
branch:
agent:
depends_on:
  - M3-128
  - M4-10
owns:
  - crates/spiral-gyre/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-vortex/
  - crates/spiral-browser/tests/page_fonts.rs
  - tasks/M4-12-font-loading-and-metrics.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fonts loading"
  - "cargo test -p spiral-vortex font"
  - "just check"
---

# M4-12 — Font loading lifecycle and metric overrides

## Goal

1. Implement `@font-face` `font-display` (`auto`, `block`, `swap`,
   `fallback`, `optional`) with bounded block/swap periods, integrating with
   first-frame/early-frame presentation so stylesheet fonts do not deadlock
   the 30-second settle budget and fallback text draws predictably.
2. Implement the CSS Font Loading API subset in Vortex: `FontFace`
   constructor/load/loaded/status, `document.fonts` (`ready`, `load`, `check`,
   `add`, `delete`, iteration), with promises resolved from the renderer's
   existing font loader; no network bypass of CSP `font-src` or the shared
   page budget.
3. Resolve `@font-face` metric descriptors `size-adjust`, `ascent-override`,
   `descent-override`, `line-gap-override` (CSS Fonts 4/5) and apply them to
   fallback/display metrics without altering the glyph outlines.
4. Prove swap/block timing, a slow/failed font falling back, `document.fonts`
   promises and metric overrides via loopback `page_fonts` cases and Vortex
   tests.

## Reachability

Renderer `load_page_fonts`/`WebFontRegistryHandle` → `FontFace` set in
Vortex → style resolution/shaping → layout/paint. Loader calls still go
through `SubresourceLoader::fetch_font` under CSP `font-src` and the page
budget. Prove with `page_fonts` loading cases and Vortex `font` tests.

## Result

_Not started._
