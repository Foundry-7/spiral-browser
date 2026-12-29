---
id: M3-78
title: Layout/CSS depth 3 (M3-13 remainder)
status: claimed
branch: task/M3-78
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-13
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - crates/spiral-fmt/
  - crates/spiral-dom/
  - docs/research/
  - docs/decisions/
  - tasks/M3-78-css-depth-followups.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-78 — Layout/CSS depth 3 (M3-13 remainder)

The unfinished remainder of the M3-13 backlog after its
2026-12-25 slice (`@media`/`@supports` evaluation at layout
entry, `:not()`/`:is()`/`:where()` matching, selector-list
comma parsing inside functional pseudo-classes, and paint
`overflow` clipping; layout reftests 25 → 32). Sequence the
items below by measured `tests/layout-wpt` yield, each slice
ending in reachable behaviour with its baseline updated in
the same PR, per the M3-13 task text.

Remaining from the M3-13 backlog:

- Mixed length-percentage `calc()` and non-px units. Today
  `spiral-fmt` drops `em`/`rem`/`ex`/`ch` units to bare pixel
  numbers (`css/parser.rs` `parse_single_value`) and turns
  `vw`/`vh` into keyword text, so `width: 2em` lays out as
  2px. Carrying units to computed-value time is the real fix.
- Empty `var()` fallbacks (`var(--x,)`), and verifying
  `revert` tranche rollback end to end (recorded unverified
  since M2-08; `revert-layer` has tests).
- Named grid lines (treated as `auto` today) and
  `repeat(auto-fill)`/`repeat(auto-fit)` expansion beyond the
  single expansion in `grid.rs`.
- Baseline alignment currently approximated as `flex-start`.
- RTL `direction`: logical inline/flex/grid axes under
  `direction: rtl`.
- Sticky positioning under scroll offsets (today sticky is
  in-flow static geometry; the harness paints one viewport).
- Per-fragment inline paint boxes.
- Complex-script dictionary line breaking (the segmenter is
  non-complex-scripts only) and bidi data at Unicode 18 when
  `unicode-bidi` next releases (verified 16.0.0 against ICU4X
  18 today).
- Stacking contexts and `z-index` paint order (paint is tree
  order today; `overflow` clipping landed in M3-13), including
  correcting M3-13's `overflow` clip for `fixed` descendants
  (clipped by any overflow ancestor today; the spec clips
  them only when that ancestor is their containing block).
- `text-decoration` resolution and painting.
- `:has()` matching (specificity is counted since M3-13; the
  matcher does not evaluate it and never matches).
- Unquoted `url(…)` in the CSS tokenizer (quoted only today,
  M3-52 remainder).
- `background-repeat`/`-size`/`-position` painting (single
  natural-size tile today) and `background` shorthand/longhand
  cascade order in both directions.
- Auto-margin centring for replaced boxes.
- Media-query range syntax (`(width > 600px)`) and the
  remaining media features (`resolution`, `update`, `grid`,
  colour-gamut, …) in the M3-13 evaluator, which currently
  evaluates them false.
- Iterative (non-recursive) style resolution and selector
  matching, so deep DOMs cannot overflow the stack (found in
  M3-52's Windows CI; the harness's 256 MB thread masks it).

## Reachability

Layout runs in the renderer after M3-19; behaviour reaches
users through shell navigate. Sequence by the layout harness:
each slice raises its pass count with the baseline updated in
the same PR.

## Result

_Not started._
