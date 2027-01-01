---
id: M3-65
title: Responsive images (srcset and sizes)
status: done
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

`main.rs --window` → `spiral-renderer` navigation (`serve_navigation`,
and the same `load_page_images` path in `present_adopted_page` for
POST/adopted pages and agent/MCP renders) → `load_page_images` →
`collect_image_refs` parses each `<img>`'s `srcset` and `sizes` against
the session viewport and scale, selects and resolves the candidate →
`SubresourceLoader::fetch_image` (CSP `img-src`, SRI, content type and
the shared per-page limits) → `ImageDecoder` → `RenderImages` store and
node natural sizes → Gyre `layout_with_image_sizes` and paint
`resolve_paint_image`. The chosen candidate's URL is written to the
element's `src` attribute so the existing paint resolver draws it and
scroll/resize repaints keep drawing it; a `src` fallback needs no
rewrite. `page_images.rs` covers `srcset` pages picking their candidate
by pixel assertions and server-recorded paths.

## Result

Implemented `srcset`/`sizes` candidate selection in
`crates/spiral-browser/src/bin/spiral-renderer.rs` (M3-65):

- Added an HTML-tokenizer-style `srcset` parser: trailing-comma and
  parenthesis-aware descriptor tokenisation, width (`w`) and density
  (`x`) descriptors, `1x` default, and candidate rejection/logging for
  invalid, zero or conflicting descriptors and unresolvable URLs.
- Added `sizes` evaluation against the logical viewport: comma-separated
  entries with parenthesised media conditions (`width`/`height`/
  `orientation` and media features, `min-`/`max-`, range syntax,
  `and`/`or`/`not`/`only`), CSS lengths (`px`, `em`/`rem`, `vw`/`vh`/
  `vmin`/`vmax`, absolute units), `auto`, and `calc()` arithmetic;
  default `100vw` when missing or unmatched.
- Selection picks the smallest effective density at or above the
  session device pixel ratio (density descriptors used directly; width
  descriptors divided by the `sizes` source size), else the highest
  density, preserving source order on ties.
- The chosen candidate goes through the existing `fetch_image` path
  unchanged, so CSP `img-src`, SRI, content type/`nosniff` and the
  shared per-page fetch/byte/time limits apply identically to `src`.
  `src` loads when selection finds nothing; a `srcset`-only image loads
  with no `src` attribute.
- The chosen candidate's natural size feeds `RenderImages::sizes`
  exactly as before, and its resolved URL is written back to the
  element's `src` attribute so `spiral-paint`'s existing `src`-based
  resolver draws the chosen candidate (and later scroll/resize
  repaints). The task's `owns:` keeps `spiral-paint` out of scope;
  `M4-07` already owns sharing candidate selection across `<picture>`
  and `image-set`.

Tests added to `crates/spiral-browser/tests/page_images.rs`: a
server-side request recorder, distinct small-red/large-blue SVG
candidates, 1x/2x density selection (including a 2x viewport scale),
`srcset`-only images, width descriptors across `sizes` (`px`, media
condition, `vw`, `calc()`) with pixel and natural-size assertions,
invalid-candidate `src` fallback, and CSP/SRI refusals on the chosen
candidate. `CHANGELOG.md` carries the M3-65 entry under `Added`.

Commands run and outcomes:

- `bash scripts/doctor.sh` — `doctor: healthy`.
- `cargo fmt --all` — no changes after formatting (the `just check`
  `fmt` check passes).
- `cargo test -p spiral-browser --test page_images` — 6 passed, 0
  failed, 1 ignored (`capture_image_screenshot` evidence-only capture).
- `just check` — ALL GREEN: fmt, clippy `--locked --workspace
  --all-targets -- -D warnings`, workspace tests, build, orphan-exports
  (0 orphan exports across 25 crates), tool-coverage, doc-drift
  (0 findings across 19 checks).

Recorded exception (path beyond `owns:`): `docs/product-feature-map.md`
line 67 moved M3-65 from the remaining column to the delivered list —
the line `scripts/audit-doc-drift.sh` named once the task flipped to
done. `bash scripts/audit-doc-drift.sh` re-run: 0 findings across 19
checks.

Leftovers: none for M3-65. Existing `tasks/M4-07-responsive-image-delivery.md`
continues to own `<picture>`, CSS `image-set()`, lazy loading and the
shared selection surface across them.

Fix round (review finding 1, unbounded `sizes` `calc()` recursion):

- Bounded `CalcParser` recursion with `MAX_CALC_DEPTH = 16`, threading a
  depth counter through `sum`/`product`/`factor`/`number` and covering
  all three recursion entries: parenthesised groups, unary `+`/`-` and
  nested `calc(`. Expressions deeper than the cap return `None`, so
  `sizes` falls back to the default `100vw` source size instead of
  exhausting the renderer stack.
- Added the regression test
  `srcset_deep_calc_falls_back_without_overflow` in
  `crates/spiral-browser/tests/page_images.rs` with three pages
  (`/page-srcset-deep-parens`, `/page-srcset-deep-nested`,
  `/page-srcset-deep-unary`) whose `sizes` expressions nest 4096 levels
  deep; each asserts the default `100vw` selection (the 800w candidate)
  draws and the 400w candidate is not requested.

Commands run in the fix round and outcomes:

- `bash scripts/doctor.sh` — `doctor: healthy`.
- `cargo fmt --all` — no changes.
- `cargo test -p spiral-browser --test page_images` — 7 passed, 0
  failed, 1 ignored (`capture_image_screenshot`).
- `just check` — ALL GREEN: fmt, clippy `--locked --workspace
  --all-targets -- -D warnings`, workspace tests, build, orphan-exports
  (0 orphan exports across 25 crates), tool-coverage, doc-drift
  (0 findings across 19 checks).
