---
id: M3-113
title: Full stacking-context paint order
status: done
branch: task/M3-113
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - tasks/M3-113-stacking-order.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-113 — Full stacking-context paint order

Leftover from M3-78. M3-78 added per-subtree
`z-index` ordering and fixed-descendant overflow-clip
escape in paint. The remaining divergences from the
CSS2.1 Appendix E painting order:

- Descendants of non-stacking-context ancestors
  participate in the nearest ancestor stacking
  context's order (M3-78 sorts only among siblings,
  so a negative-`z-index` descendant still paints
  above a non-stacking parent's background).
- Escaped `fixed` painting appends after the root's
  ops, so a fixed `z-index: auto` box paints after a
  positive-`z-index` sibling instead of in tree order
  within the positioned layer.
- The fixed overflow clip becomes spec-exact only
  once a containing-block-establishing feature
  (transform and kin) exists in Gyre layout: today no
  such feature is modelled, so fixed always escapes.

## Goal

- Paint by stacking context (CSS2.1 Appendix E steps)
  rather than per-element sibling sorts.
- When/if transform lands in layout, clip fixed
  descendants exactly when the clipping ancestor is
  their containing block.

## Reachability

Renderer paint (`spiral-paint`) over Gyre layout. Call path:
the slice/window path (`render_dom_core_view` →
`render_dom_frame_with_stylesheet`, or the renderer's retained
page) calls `PaintEngine::paint_with_images_and_forms`, which
builds one root stacking context with `paint_context` /
`collect_node` over the Gyre `LayoutNode` tree and resolves every
element style through the pass `StyleCache`; `assemble_ops` turns
the ordered items into the retained `DisplayList` that
`SoftwareRenderer` draws. Stacking contexts are hoisted to the
nearest ancestor context through `StackLayers`, negative/positive
levels sort stably by `z-index`, positioned `z-index: auto` boxes
form stack-level-0 pseudo-contexts, and per-item clip chains let
`fixed` subtrees escape overflow clips while still interleaving in
the positioned layer and staying inside opacity layers. Proof:
paint unit tests for the interleavings (`negative_z_*` in both
root and nested context, `positive_z_descendant_*`,
`fixed_z_auto_*`, `fixed_escape_interleaves_before_positive_z_sibling`)
plus `tests/layout-wpt/cases/stacking-negative-behind-parent`
(40/40 baseline).

## Result

Landed full CSS2.1 Appendix E stacking-context paint order in
`spiral-paint`:

- Replaced the per-subtree sibling sort and global escaped-ops
  split with a stacking-context collector (`paint_context`,
  `collect_node`, `StackLayers`). The root layout node forms the
  root stacking context; positioned boxes with non-auto `z-index`,
  `z-index`-bearing flex/grid items and `opacity < 1` elements
  establish child contexts. Non-context descendants hoist their
  contexts and positioned descendants into the nearest ancestor
  context, preserving tree order within each layer.
- Layers follow Appendix E: own background/borders, negative
  contexts (most negative first), in-flow content, stack-level-0
  contexts and positioned `z-index: auto` pseudo-contexts (tree
  order), positive contexts (least positive first). A
  negative-`z-index` descendant now paints behind its
  non-stacking parent's background, and a positive-`z-index`
  descendant hoists above later in-flow siblings.
- Fixed `z-index: auto` boxes now paint in tree order within the
  positioned layer instead of being appended after the root;
  `fixed` still escapes ancestor overflow clips (containing-block
  conditional remains with transforms, owned by M4-02) and stays
  wrapped in crossed opacity layers.
- Clips are carried per item as an ancestor clip chain and
  assembled into nested `Clip` scopes (`assemble_ops`), with empty
  clip padding boxes pruning the clipped leaves and any now-empty
  layer pairs (`prune_empty_layers`). `PushLayer`/`PopLayer`
  markers are emitted outside clip scopes so an escaped fixed
  descendant inside a layer is not trapped in an ancestor clip.
- Tests added: six paint interleaving tests plus an empty-clip
  opacity-pruning/fixed-escape test (30 `spiral-paint` unit tests);
  new reftest `stacking-negative-behind-parent`, baseline 39/39 →
  40/40. Moved M3-113 to Shipped in `docs/product-feature-map.md`.
  The `docs/architecture.md` paint row is outside M3-113 `owns:` and
  is updated by the orchestrator wave closeout glue.

Commands run, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-paint --lib` — 30 passed (first 23 after
  existing suite, then 29 with the new interleaving tests, then 30
  with the empty-clip prune test).
- `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml -- --verbose`
  — 40/40 (new case passes; baseline row missing as expected).
- `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml -- --write-baseline`
  — baseline regenerated, 40/40.
- `cargo fmt --all` — applied.
- `just check` — first run stopped at
  `crates/spiral-browser/tests/text_layout.rs` because a Text node
  as layout root painted nothing after the rewrite; fixed
  `paint_context` to paint Text roots (`text_line_ops`).
- `cargo test -p spiral-browser --test text_layout` — 1 passed
  after that fix.
- `cargo test -p spiral-paint --lib` — 30 passed after the fix.
- `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  — 40/40 on the final tree.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, workspace
  tests incl. 30 `spiral-paint` tests, build, orphan-exports
  0 findings, doc-drift 0 findings across 19 checks).

Leftover: spec-exact clipping of `fixed` descendants when a
containing-block-establishing feature (transform and kin) exists
in Gyre layout — no such feature is modelled yet, so fixed always
escapes; owned by `tasks/M4-02-css-transforms-transitions-keyframes.md`
(transform stacking-context and overflow-clip interaction).
