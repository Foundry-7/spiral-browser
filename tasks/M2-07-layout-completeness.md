---
id: M2-07
title: Layout completeness — flex, grid, inline formatting, positioning
status: done
branch: task/M2-07
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - crates/spiral-gyre/
accept:
  - "cargo test -p spiral-gyre"
  - "just check"
---

# M2-07 — Layout completeness — flex, grid, inline formatting, positioning

Flexbox, CSS Grid (subgrid where the harness measures it), inline/line layout, floats with BFC/IFC, and positioning (static/relative/absolute/fixed/sticky). Closes the largest GAP-only hole (no June packet existed). WPT css-flexbox/css-grid/css-position subsets from M1-01 are the ordering signal; intra-flush parallel style/layout only after correctness lands.

## Result

Gyre grew from block-only layout to the full formatting set in the
task text, all inside `crates/spiral-gyre/` (the `owns:` path). The
public surface is unchanged (`LayoutEngine::layout`, `LayoutNode`,
`BoxModel` — paint/browser consumers compile untouched); everything
new is reached from that entry point.

What changed:

- `src/style.rs` — `ResolvedStyle` now resolves positioning
  (`position`, insets), `float`/`clear`, `overflow`, flex
  container/item properties (including the `flex` and `flex-flow`
  shorthands), gaps, grid templates/placement (longhands plus
  slash shorthands on programmatically built values), sizing
  constraints, `box-sizing`, `font-size`/`line-height`,
  inherited `text-align`, `vertical-align`, and the two-keyword
  `display` syntax. Colocated tests cover the shorthands,
  inheritance, and BFC/out-of-flow predicates.
- `src/measure.rs` (new) — intrinsic sizing shared by every
  formatter: max/min-content widths, specified sizes with
  `box-sizing` and min/max clamping, and the engine's fixed text
  metrics (8px advance / 20px line at the default 16px font).
- `src/inline.rs` (new) — inline formatting contexts: runs are
  flattened to word/atomic leaves (inline elements keep their
  horizontal margins/borders/padding on their first/last
  fragments), line breaking with float avoidance,
  `text-align` (left/right/centre/justify), and atomic
  `inline-block`/`inline-flex`/`inline-grid` boxes. Each text
  node and inline element gets one bounding layout node over its
  fragments.
- `src/flex.rs` (new) — flexbox row/column (with reverse
  directions), wrapping, grow/shrink resolution with min/max
  freezing, `justify-content`/`align-content` distribution,
  per-item alignment and stretch, gaps, `order`, auto margins,
  text items as anonymous flex items.
- `src/grid.rs` (new) — grid track sizing (`px`, `%`, `fr`,
  `auto`, `minmax()`, `repeat()`), implicit tracks, explicit
  placement by line/span (including negative lines), row/column
  auto-placement (sparse and dense), spanning-item deficit
  distribution, container/item alignment, gaps, and `subgrid`
  track inheritance from the parent grid.
- `src/block.rs` — rewritten around a provisional-layout-plus-shift
  contract shared by all formatters: margin collapsing (blocked
  through BFCs), floats with clearance and BFC height containment
  and BFC sibling narrowing, shrink-to-fit sizing, percentage
  heights against definite containing heights, and positioning:
  `relative` visual offsets that preserve flow, `absolute`
  deferred to the nearest positioned ancestor's padding box (or
  the initial containing block), `fixed` against the viewport,
  and `sticky` kept in flow (see leftovers). The legacy
  `layout_node`/`resolve_box_geometry` entry points keep working
  as wrappers.
- `src/lib.rs` — wires the new modules and the viewport-aware
  root layout into `LayoutEngine::layout`.
- `tests/layout_completeness.rs` (new, 36 tests; 38 after review-round fixes) — end-to-end
  coordinates for inline flow/wrapping/alignment, flex grow/
  shrink/wrap/column/order/stretch/gap/auto margins, grid `fr`/
  placement/spans/alignment/subgrid, floats/BFC/clearance, all
  five positioning schemes, `box-sizing`, min/max clamping,
  percentage heights, and `display: none`.
- `tests/layout_tests.rs` — one pre-existing test now sets
  `display: block` on the span whose width it asserts on: width
  has no effect on a non-replaced inline box, and the engine now
  honours that (the test's combinator intent is unchanged).

Verification (exact commands, all run in this worktree):

- `bash scripts/doctor.sh` — healthy (`doctor: healthy`).
- `cargo test -p spiral-gyre` — baseline before changes: 12
  passed. After changes: **72 passed** (26 unit, 38
  completeness, 6 layout_tests, 1 edge-sizes surface, 1 engine
  surface), 0 failed. (70 at hand-in; review round 1 added 2
  regression tests: bottom-margin collapse despite top
  padding, whitespace-only text not a flex/grid item — both
  probe-found by DeepSeek and fixed in block.rs/flex.rs/
  grid.rs; the flex-shorthand 0% basis default and numeric
  line-height own-font-size suggestions were fixed too.)
- `cargo test -p spiral-gyre --test layout_completeness` — 36 passed.
- `cargo clippy --locked -p spiral-gyre --all-targets -- -D warnings` — clean.
- `cargo fmt --all` — applied; `git status` shows changes only
  under `crates/spiral-gyre/` (plus this task file).
- `just check` — **ALL GREEN** (fmt, workspace clippy, workspace
  tests, build, orphan-exports audit with spiral-gyre 31 symbols
  all wired, doc-drift audit). Run twice; the second run is after
  the final error-handling tightening.

Left open (recorded honestly; no compliance number is claimed —
the M1-01 WPT harness grades parser output, and no layout reftest
harness exists in this repo or in `accept:`):

- A WPT css-flexbox/css-grid/css-position *layout* harness
  (geometry reftests) is the follow-up measurement; correctness
  here is pinned by the 36 authored coordinate tests instead.
- `spiral-fmt`'s CSS parser rejects commas and slashes inside
  values, so `repeat()`, `minmax()`, and `grid-column: 1 / 3`
  cannot arrive from parsed CSS today (outside `owns:`). Gyre
  implements those value shapes and unit-tests them from
  programmatically built values; the longhand placement
  properties work end to end from parsed CSS. Follow-up belongs
  to the CSS parser.
- Named grid lines are treated as `auto`; `repeat(auto-fill)`
  expands once. Baseline alignment behaves as `flex-start`;
  direction is left-to-right only; the column-direction
  automatic minimum size is 0 rather than min-content height.
- `sticky` boxes remain at their flow position: sticking needs a
  scroll offset, which the layout inputs do not carry.
  Abspos static positions inside flex/grid containers are
  approximated at the container content origin, and abspos
  `auto` margins count as 0.
- Inline fragmentation is bounding-box based (one layout node
  per text/inline element), so paint still draws a wrapped text
  run from its first fragment; per-fragment boxes need paint
  support outside `owns:`.
- Intrinsic sizing resolves percentages against the available
  width handed to the measurement, and a grid container's own
  intrinsic width approximates auto tracks with its widest item.
- Intra-flush parallel style/layout is not done (the task text
  gates it on correctness landing first). The legacy
  `block::layout_node` wrapper still assumes a square viewport;
  `LayoutEngine::layout` is the real entry point.
