---
id: M3-69
title: Download web fonts, and fall back beyond the bundle
status: claimed
branch: task/M3-69
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-57
owns:
  - crates/spiral-gyre/
  - crates/spiral-render/
  - crates/spiral-paint/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/tests/page_fonts.rs
  - crates/spiral-sandbox/
  - docs/decisions/
  - tasks/M3-69-font-downloads-and-fallback.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fonts"
  - "just check"
---

# M3-69 — Download web fonts, and fall back beyond the bundle

M3-57 (ADR 0047) gave page text bundled subsetted DejaVu
faces: Latin, Greek, Cyrillic and common symbols measure
and draw as real outlines, and anything else draws as
`.notdef`. Two recorded leftovers from that task land
here.

## Goal

1. `@font-face` works: `src: url(...)` fetches through
   the shared subresource loader under the document
   policies (CSP `font-src`, mixed content, SRI where
   declared, the loader's count/byte/time limits), and
   registered faces join family/weight/style selection
   for both layout measurement and drawing.
2. Scripts the bundle does not cover (CJK ideographs,
   Arabic, Devanagari, …) fall back to system fonts or a
   wider bundle instead of drawing `.notdef` boxes; the
   choice is recorded in an ADR, including any sandbox
   read rule if system fonts are read by the renderer.
3. Colour emoji draws (or is explicitly recorded as the
   remaining gap with its own follow-up).

## Integration sketch

Renderer → subresource loader (document `SecurityContext`,
CSP font verdicts) → font bytes registered in Gyre's font
set for the page → shaping/measurement/drawing pick the
registered face before the bundled fallbacks. Boundary:
the page may supply font *bytes* only through the loader's
policy path; it cannot name a local file.

## Reachability

`main.rs` (PNG slice and `--window`) → renderer page
styles → `@font-face` registry → every text run.

## Result

_Not started._
