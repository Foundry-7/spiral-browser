---
id: M4-10
title: Variable fonts and CSS variation properties
status: todo
branch:
agent:
depends_on:
  - M3-128
owns:
  - crates/spiral-gyre/
  - crates/spiral-render/
  - crates/spiral-browser/tests/page_fonts.rs
  - tasks/M4-10-variable-fonts.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre variation_"
  - "cargo test -p spiral-browser --test page_fonts variable"
  - "just check"
---

# M4-10 — Variable fonts

## Goal

1. Parse the OpenType variation tables (`fvar`, `gvar`, `HVAR`, `avar`,
   `MVAR`, plus `CFF2` if the chosen shaper/face stack supports it) from
   TTF/OTF and WOFF/WOFF2 faces and instance glyphs at the selected axis
   values through the existing shaping stack.
2. Resolve CSS `font-weight` numeric ranges, `font-stretch`, `font-optical-sizing`
   (`auto`/`none`) and `font-variation-settings`, including `@font-face`
   weight/stretch ranges and fallback selection ties.
3. Keep missing/unsupported variation tables and malformed axis values
   fail-closed onto the default instance; metric advances and extents follow
   the instanced face.
4. Commit a small licensed variable test font and prove two axis settings draw
   visibly different, correctly measured text in `page_fonts.rs`; OpenType
   feature settings and font loading APIs are M4-11/M4-12.

## Reachability

Renderer `load_page_fonts` → Gyre face/registry → `TextFont` selection and
shaping with axis coordinates → layout measurement/paint → `SoftwareRenderer`.
Prove with `variation_` Gyre tests and a `page_fonts` variable-font case.

## Result

_Not started._
