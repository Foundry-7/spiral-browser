---
id: M3-52
title: Show images
status: done
branch: task/M3-52
agent: opencode/muse-ember-1.1
depends_on:
  - M3-51
owns:
  - crates/spiral-imagedecoder/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-fmt/fuzz/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/subresource.rs
  - crates/spiral-browser/tests/page_images.rs
  - Cargo.toml
  - deny.toml
  - docs/decisions/
  - docs/architecture.md
  - tasks/M3-52-page-images.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_images"
  - "just check"
---

# M3-52 — Show images

`<img>` draws nothing. `spiral-imagedecoder` reads PNG only (JPEG, WebP
and AVIF are stubs), and only tests and the demo frame use it.

## Goal

1. `<img>` loads through the M3-51 loader and draws, sized from its
   attributes, CSS or the file itself. A failed image shows its `alt`
   text.
2. PNG, JPEG, WebP and GIF (first frame) decode through vetted crates.
   AVIF ships or is recorded as a no-go in the ADR. SVG is out of scope
   and named as a gap.
3. CSS `background-image: url()` draws.
4. Size limits apply before pixels are allocated. Each decoder has a
   fuzz target.

## Integration sketch

Renderer loader (M3-51, `img-src`) → decoder inside the sandboxed
renderer → display list → frame. Image bytes are untrusted, so nothing
is decoded in the browser process.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` → renderer
`serve_navigation` → `load_page_images` (shared loader,
`img-src` judged per hop in the client) → `spiral_imagedecoder`
decode in the renderer → Gyre replaced sizing
(`layout_with_image_sizes`) → paint `DrawImage` → frame,
for every renderer-loaded page. `page_images.rs` covers
all seven formats, sizing, `alt`, backgrounds and refusals
through real renderer processes.

## Result

Done (ADR 0045, including the owner's 2026-12-23 direction
to match or exceed other browsers, which pulled AVIF and
SVG from no-go/gap into shipped scope and JPEG XL in
alongside). Format coverage: PNG/JPEG/WebP/GIF (first
frame) via the `image` crate, JPEG XL via
`zenjxl-decoder`, AVIF via `avif-rust`, SVG via `resvg`
0.45 rasterisation — every decoder behind the same
pre-allocation gate (16384px/side, 16,777,216 pixels,
checked from headers: `image` dimensions, JXL
`read_header`, AVIF container `ispe`, SVG tree size) plus
matching allocator limits. The `zenavif` route was
rejected on licence (AGPL-3.0-only/commercial vs the
repo's MPL-2.0 gate; ADR 0045 records the reasoning).

Renderer: `load_page_images` collects `<img src>` refs
(integrity included) and CSS `background-image` URLs
(resolved styles against the assembled sheet) in document
order, fetches each distinct URL once through the shared
M3-51 loader (`load_page_images` shares the navigation's
loader instance; CSP kind `Img`, SRI, `nosniff` type rule,
count/byte/time accounting), decodes in the renderer, and
hands `slice::RenderImages` (sizes by node id, pixels by
resolved URL, document base) to layout and paint. Gyre
gained replaced sizing for `<img>` (CSS → attributes →
natural size with aspect ratio → alt-text box), atomic
inline layout for `display:inline` images (including the
`build_inline_node` subtree fix), a `background-image`
resolved-style field (quoted `url(…)` from the longhand
or the `background` shorthand), and attribute-width
intrinsic sizing. Paint emits `DrawImage` for `<img>`
content (else `alt` text) and one clipped natural-size
tile for `background-image`. One fuzz target per decoder
(7) added under `crates/spiral-fmt/fuzz/`.

Commands run (in this worktree, macOS):

- `cargo test -p spiral-imagedecoder --lib` — 23 passed
  (all seven formats decode 8x8 red fixtures; oversized
  PNG header refused at the dimension gate; garbage
  refused; svgz and double-gzip bombs refused; SVG local
  `<image href>` not read; oversized SVG patterns refused
  incl. character-reference, exponent and quoted-`>`
  declarations; malformed hex reference in a comment and
  a valid small hex pattern both handled without panic).
- `cargo test -p spiral-browser --test page_images` — 4
  passed, 1 ignored (screenshot capture, run explicitly
  and eyeballed: red body band from a linked image):
  every format draws, attribute/CSS sizing with aspect
  ratio, alt text, background tile, CSP/SRI/oversized
  refusals.
- `cargo test -p spiral-browser --lib subresource` — 9
  passed (loader limits plus image fetch and `nosniff`
  image-type refusal).
- `cargo +nightly check --manifest-path crates/spiral-fmt/fuzz/Cargo.toml`
  — fuzz workspace builds (10 targets).
- `cargo deny check` — advisories/bans/licences/sources
  ok (BSD-3-Clause zenjxl tree allowed; the AGPL
  `zenavif` route never landed).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports, doc-drift),
  re-run after the doc updates below.

Leftovers (each names its owner):

- `srcset`/`sizes` candidate selection → M3-65
  (new task file in this PR, extra path recorded here).
- Unquoted `url(…)` CSS references (tokenizer gap: the
  chunk fails to parse and is skipped per-rule) → M3-13
  (owns `spiral-fmt/`; goal extended in this PR).
- The parser's void-element stack nesting in `<head>`
  (the image walk recurses to compensate) → M3-58
  (goal extended in this PR).
- Media evaluation, `background-repeat`/`-size`/
  `-position`, and auto-margin centring for replaced
  boxes → M3-13 (goals extended in this PR). Flex/grid
  intrinsic image sizing is fixed here (natural sizes
  thread through measurement), not left over.
- Browser-process/PNG-slice parity for stylesheets and
  images (those paths render with empty author sheet and
  image store) → M3-64 (goal and `owns:` extended in
  this PR).

Deviations recorded (paths beyond `owns:`, per AGENTS §4):
`crates/spiral-browser/src/slice.rs` (`RenderImages` and
the with-images render entry — the only route from the
renderer's decoded images into the shared pipeline);
`crates/spiral-browser/src/display_list.rs` (the logo
`DrawImage` op's data became `Arc<[u8]>` with the op
type); `README.md` (the stale "images are ignored" line,
same correction the bot required for stylesheets in
M3-51); `docs/product-feature-map.md` (the line
`audit-doc-drift.sh` names when this task flipped to
done — permitted by the doc-drift exception);
`tasks/M3-65-image-srcset.md` created here, and goal
extensions in `tasks/M3-13-layout-css-depth-2.md`,
`tasks/M3-58-html-tree-construction.md` and
`tasks/M3-64-style-attr-csp-parity.md` for the leftovers
above. (An earlier draft of this paragraph wrongly
claimed `slice.rs` was in `owns:`; review round 2
caught it.)

Review round 1 (cross-vendor critical, Claude Sonnet via
`wave.sh review`): REQUEST CHANGES with six blockers, all
fixed: decoded-pixel memory is now shared (`Arc<[u8]>`
through store/cache/display ops, one copy per distinct
URL) and capped per page at 256 MiB decoded bytes
(`RenderImages::insert_image`, unit-pinned); SVG gzip
decompression is capped at 8 MiB before parsing and both
usvg href resolvers refuse (no local-file reads, no
nested raster decode; `raster-images` feature off);
`background-image` URLs are absolutised against their
owning sheet during expansion (subdir regression page);
replaced sizing honours CSS `auto` over dimension
attributes and keeps aspect ratio through min/max
clamping (max-width and height:auto regression pages);
`slice.rs`/`display_list.rs` touches recorded under
Deviations above (corrected in round 2). `just check`
re-run green on the fixed head.

Review round 2 (cross-vendor critical): REQUEST CHANGES,
all fixed: double-gzipped SVG refused after the capped
decompression (single-layer .svgz only; regression test);
oversized SVG `<pattern>` tiles refused before render
(parsed-tree check, regression tests); intrinsic
measurement now threads natural image sizes through
measure/flex/grid so shrink-to-fit wrappers (float,
inline-block) size around the image instead of collapsing
to zero (regression pages, with `max-width:100%`); the
image cache is keyed by (URL, integrity) so a later
element's integrity judges its own fetch; the scope
record and leftover owners corrected above (M3-13/M3-58/
M3-64 goals extended in this PR); CI follow-ups (the image
walk no longer resolves styles inside `display:none`
subtrees — a Windows main-thread stack overflow from the
parser-nested `<head>` links — and the text-pattern test
skips when the system has no serif font); bot round-3 follow-ups
(character-reference/exponent pattern sizes fail closed,
a concrete `background-image: none` longhand governs over
the shorthand, stale M3-58 references in ADR/CHANGELOG
pointed at M3-13) fixed in the same round; wave round 5
then closed the remaining pattern-gate traversal holes
(text fills/strokes via flattened paths, mask contents
via the tree's mask list — a 12000px pattern tile via
`<text>` or `<mask>` allocated ~1 GiB before the fix;
regression tests added). `just check` re-run green on
the fixed head.
