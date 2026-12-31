---
id: M3-65
title: Responsive images (srcset and sizes)
status: claimed
branch: task/M3-65
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-52
owns:
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_images.rs
  - tasks/M3-65-image-srcset.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_images"
  - "just check"
---

# M3-65 — Responsive images (srcset and sizes)

Found in M3-52's Result. M3-52 loads `<img src>` only; a
`srcset` attribute is ignored (the `src` image loads), so
responsive pages get the wrong resource or none of the
bandwidth saving they asked for.

## Goal

1. `srcset` candidate selection: parse width/density
   descriptors, evaluate `sizes` against the layout width
   (or the viewport before layout), and load the chosen
   candidate through the M3-51 loader at the same policy
   checks as `src` (CSP `img-src`, SRI, content type,
   limits), with `src` as the fallback when selection
   finds nothing.
2. The chosen candidate's natural size drives replaced
   sizing exactly as a `src` image does today (M3-52).

## Integration sketch

Renderer collection (M3-52's `collect_image_refs`) →
candidate selection against viewport/`sizes` → shared
loader fetch → decoder → layout/paint store. Nothing
crosses a process boundary beyond M3-51's loader.

## Reachability

`main.rs --window` → renderer `load_page_images` → any
page with a responsive `<img>`. `page_images.rs` covers a
`srcset` page picking its candidate by pixel assertions
and server-recorded paths.

## Result

_Not started._
