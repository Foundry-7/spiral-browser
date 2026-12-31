---
id: M3-113
title: Full stacking-context paint order
status: claimed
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

Renderer paint (`spiral-paint`) over Gyre layout.
Proof: paint unit tests for the interleavings above
plus a layout-wpt case with a negative-`z-index` child
behind its parent's background layering.

## Result

_Not started._
