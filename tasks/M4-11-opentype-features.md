---
id: M4-11
title: OpenType features and CSS font variants
status: todo
branch:
agent:
depends_on:
  - M4-10
owns:
  - crates/spiral-gyre/
  - crates/spiral-render/
  - crates/spiral-browser/tests/page_fonts.rs
  - tasks/M4-11-opentype-features.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre feature_"
  - "cargo test -p spiral-browser --test page_fonts features"
  - "just check"
---

# M4-11 — OpenType features and CSS font variants

## Goal

1. Enable the shaper's default OpenType behaviour (kerning, standard
   ligatures, mark positioning) on normal text and expose CSS
   `font-kerning`, `font-feature-settings` and the `font-variant-*`
   longhands/shorthand that map onto OpenType features (`liga`, `clig`,
   `dlig`, `smcp`, `c2sc`, `onum`, `lnum`, `tnum`, `pnum`, `zero`, etc.).
2. Apply feature ranges to the correct script/lang run, with explicit feature
   values overriding defaults and `font-feature-settings` quoted
   four-character tags parsed like the CSS spec; invalid tags/values drop
   the declaration.
3. Use a committed licensed feature-rich test font to prove ligature,
   small-caps and tabular-numeral cases in `page_fonts.rs`; preserve metrics
   and rasterisation for fonts without the requested features.

## Reachability

Renderer `load_page_fonts` → Gyre `ResolvedStyle` font-variant fields →
Harfrust feature list per shaped run → layout/paint/`SoftwareRenderer`. Prove
with `feature_` unit tests and `page_fonts` features case.

## Result

_Not started._
