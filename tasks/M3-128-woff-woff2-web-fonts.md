---
id: M3-128
title: WOFF and WOFF2 web fonts
status: claimed
branch: task/M3-128
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-69
owns:
  - crates/spiral-gyre/
  - crates/spiral-render/
  - crates/spiral-browser/tests/page_fonts.rs
  - tasks/M3-128-woff-woff2-web-fonts.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fonts"
  - "just check"
---

# M3-128 — WOFF and WOFF2 web fonts

M3-69 (ADR 0054) downloads `@font-face` candidates through the shared
subresource loader and accepts sfnt payloads; WOFF and WOFF2 payloads
are skipped by `format(...)` hints and refused by sfnt validation until
this task.

## Goal

1. Decode WOFF 1.0 (zlib-compressed tables) and WOFF 2.0 (Brotli
   container plus the glyf/loca transform) into sfnt faces in Gyre's
   font-bytes path, behind a bounded decoded-size cap, so a downloaded
   WOFF/WOFF2 face registers and joins family/weight/style selection
   exactly as a TTF/OTF face does.
2. Reject malformed, truncated, oversized or unsupported-transform
   payloads with named refusals and no unchecked allocation from
   page-supplied bytes.
3. Extend `page_fonts` with loopback WOFF and WOFF2 faces drawn
   pixel-for-pixel like the direct-TTF page; if a WOFF2 transform subset
   is deferred, record it as a named gap with its own task instead of a
   silent skip.

## Integration sketch

Renderer `load_page_fonts` (fetch through the shared subresource loader
under the document `SecurityContext`) → Gyre `is_valid_font_bytes` and
face parsing decode WOFF/WOFF2 in-process → the page web-font registry →
layout measurement and paint. Boundary: page bytes reach the decoder
only through the loader's policy and budget path; decoding adds no file
or network access and no sandbox rule.

## Reachability

Window and agent/MCP sessions → renderer `load_page_fonts` → Gyre face
parsing → `FontFaceSource`/`WebFontFace` → `TextFont` resolution →
`SoftwareRenderer`. Not reachable from the browser-process PNG slice
(ADR 0044 subset; parity is M3-64).

## Result

_Not started._