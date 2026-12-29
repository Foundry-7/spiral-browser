---
id: M3-78
title: Layout/CSS depth 3 (M3-13 remainder)
status: done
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

Window/slice render → renderer retained page →
`LayoutEngine::layout_with_image_sizes` (`spiral-gyre`)
bakes `@media`/`@supports` against the viewport
(media range syntax and the remaining discrete
features evaluate there), resolves `:has()` relative
selectors in the cascade, parses named grid lines and
expands grid auto-repeats in `layout_grid`, then
`spiral-paint` orders children by `z-index`/stacking
layer and lets `fixed` subtrees escape overflow
clips while staying inside ancestor opacity
groups; software/tile raster draws the result. Measured
end to end by `tests/layout-wpt` through
`spiral_browser::slice::render_dom_frame_with_stylesheet`
(32/32 → 39/39; the seven new cases are
`has-selector`, `media-range`, `grid-named-lines`,
`grid-auto-fill`, `z-index-order`,
`fixed-overflow-escape`, `unquoted-url-background`).
Unquoted `url(…)` reaches the same path through the
fmt tokenizer → cascade `background_image` extraction
→ the M3-52 paint/loader image store.

## Result

Slice landed (harness-sequenced; every remaining
backlog item is ticketed below, not left as prose):

- **`:has()` matching** (`spiral-gyre::style`): relative
  selector lists anchored at the element — implicit
  descendant scope plus leading `>`/`+`/`~`
  combinators (stored by the selector parser as a
  phantom first step), chained compounds walking
  outward, selector lists, nesting via `matches_compound`
  recursion. Specificity was already counted in
  `spiral-fmt` (M3-13). Unparseable arguments never
  match, matching `:not()`/`:is()` behaviour.
- **Media range syntax + remaining features**
  (`spiral-gyre::style` evaluator): `(width > 600px)`,
  value-first and chained `(400px <= width < 800px)`
  forms for width/height/aspect-ratio/resolution
  (exact feature name only; prefixed names are
  malformed; unknown features are false and negate);
  discrete features at this engine's values —
  `resolution` (1dppx at the 96dpi anchor), `grid`,
  `monochrome`, `color-index`, `color-gamut`, `update`,
  `dynamic-range`, `inverted-colors`, `forced-colors`,
  `environment-blending`, `prefers-reduced-transparency`,
  `scan`, `horizontal`/`vertical`, and the deprecated
  `device-width`/`device-height` aliases.
- **Unquoted `url(…)`** (`spiral-fmt` tokenizer): a
  spec url token (`Token::Url`) for unquoted bodies
  (escapes resolved, surrounding whitespace eaten,
  quotes/parens/controls an error); quoted bodies keep
  the function-token shape. The value parser records
  both as `url(String)`; cascade extraction and paint
  already consumed that shape.
- **Named grid lines + auto-repeat** (`spiral-fmt`
  parser + `spiral-gyre::grid`): bracketed line-name
  groups in values record as keyword parts (the fmt
  parser's existing convention for operators/slashes);
  track parsing returns per-line names, placement
  resolves `<custom-ident> [<integer>]` (negative
  occurrences included) and `span <name>` against the
  explicit grid. `repeat(auto-fill/auto-fit, …)`
  expands to the largest count fitting the definite
  container (prefix tracks and gaps counted;
  indefinite axis or non-fixed pattern expands once).
  Recorded subsets: auto-fit empty tracks do not
  collapse yet, suffix tracks after an auto-repeat do
  not count toward its expansion, and an unknown named
  line falls back to auto placement.
- **Stacking paint order + fixed overflow escape**
  (`spiral-paint`, `ResolvedStyle::z_index` in Gyre):
  children paint negative-z ascending, in-flow,
  positioned stack-level-0 (incl. opacity groups),
  positive-z ascending (`z-index` applies to
  positioned boxes and flex/grid items). `paint_node`
  now returns clip-subject ops plus escaped ops:
  a `fixed` subtree's whole painting escapes ancestor
  overflow clips (no containing-block-establishing
  feature is modelled in layout yet, so fixed always
  escapes — the spec-exact conditional is ticketed).
  Recorded subset: ordering is per-subtree, not full
  Appendix E across non-stacking ancestors.
- **Harness**: `tests/layout-wpt` gained the 7 cases
  above; baseline regenerated 32/32 → 39/39.

Commands run, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  (before changes) — 32/32.
- `cargo test -p spiral-fmt --lib` — 148 passed (incl.
  new `unquoted_url_is_one_token`,
  `bad_unquoted_url_is_error`, `declaration_with_unquoted_url`,
  `declaration_with_named_grid_line`).
- `cargo test -p spiral-gyre --lib has_pseudo` — 1 passed.
- `cargo test -p spiral-gyre --lib media_` — 7 passed
  (incl. updated range assertions and
  `media_range_and_remaining_features_evaluate`).
- `cargo test -p spiral-gyre --lib grid` — 8 passed
  (first run 1 failed on my own test helper passing
  `mid 2` as one keyword; fixed the helper).
- `cargo test -p spiral-paint --lib` — 19 passed before
  the new tests, 21 after (`z_index_orders_positioned_children`,
  `fixed_descendant_escapes_overflow_clip` incl. the
  static-wrapper variant).
- `cargo test -p spiral-gyre --lib` — 95 passed.
- `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml -- --verbose`
  mid-work — 38/39 (`unquoted-url-background` failed:
  the `background` shorthand's colour is never
  expanded to `background-color`, a pre-existing
  subset now owned by M3-115; the case was rewritten
  to the longhand form in a `<style>` block, which
  fails outright pre-fix). Re-run — 39/39.
- Same with `--write-baseline` — baseline regenerated
  39/39.
- `cargo fmt --all` — applied (one clippy
  `question_mark` fix in `read_url` after the first
  `just check`).
- Accept: `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  — 39/39 on the final tree.
- Accept: `just check` — first run stopped at clippy
  (`question_mark` in the new url reader); after the
  fix, re-run ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports and doc-drift
  audits: 0 findings). Note the first full run also
  hit this shell's 120s tool timeout mid-test-suite;
  the re-runs used a longer timeout and completed.
  Final `just check` after adding the follow-up task
  files and the feature-map row — ALL GREEN again.

Leftovers, each owned by a new task file in this PR:

- Mixed length-percentage `calc()` and non-px units
  carried to computed-value time:
  `tasks/M3-107-units-and-mixed-calc.md`.
- Empty `var()` fallbacks; `revert` end-to-end
  verification: `tasks/M3-108-var-fallbacks-and-revert.md`.
- Flex baseline alignment; RTL `direction` logical
  axes: `tasks/M3-109-baseline-and-rtl.md`.
- Sticky positioning under scroll offsets:
  `tasks/M3-110-sticky-scroll.md`.
- Per-fragment inline paint boxes:
  `tasks/M3-111-inline-fragments.md`.
- Complex-script dictionary line breaking; bidi data
  at Unicode 18: `tasks/M3-112-complex-scripts-bidi.md`.
- Full stacking-context paint order (Appendix E
  interleaving, fixed-escape interleave, spec-exact
  fixed clip once transform exists):
  `tasks/M3-113-stacking-order.md`.
- `text-decoration` resolution and painting:
  `tasks/M3-114-text-decoration.md`.
- `background-repeat`/`-size`/`-position` painting;
  `background` shorthand expansion and shorthand/
  longhand cascade order: `tasks/M3-115-backgrounds.md`.
- Auto-margin centring for replaced boxes:
  `tasks/M3-116-replaced-auto-margins.md`.
- Remaining media features (`scripting`,
  `overflow-block`/`overflow-inline`):
  `tasks/M3-117-media-features-remainder.md`.
- Iterative (non-recursive) style resolution and
  selector matching: `tasks/M3-118-iterative-style-resolution.md`.
- Grid auto-fit empty-track collapse, whole-list
  auto-repeat accounting, named-line fallback:
  `tasks/M3-119-grid-autofit-collapse.md`.

Review fix round (PR #212, 2026-12-29; supersedes the
media-feature and paint details above where they
conflict):

- **Fixed vs opacity layers** (`spiral-paint`):
  escaped `fixed` painting now wraps back in a
  `PushLayer`/`PopLayer` pair at each crossed opacity
  ancestor, so it escapes overflow clips above that
  ancestor while ancestor transparency still applies.
  Group compositing with the ancestor's own painting
  stays the per-subtree subset owned by M3-113.
  Regression test `fixed_descendant_stays_in_opacity_layer`
  (direct opacity parent, and opacity inside a
  clipping ancestor: red inside the 0.5 layer and
  outside every clip).
- **Flex/grid `z-index: 0`** (`spiral-paint`):
  `child_paint_key` now treats any applicable
  `z-index` (`z.is_some()`, i.e. `Some(0)` at that
  match arm) as stack level 0. Regression test
  `grid_item_z_index_zero_paints_above_in_flow_sibling`
  (overlapping later in-flow sibling paints first).
- **Media feature table** (`spiral-gyre::style`):
  `scan` value corrected to `interlace` (was
  `interlaced`); `environment-blending` value
  corrected to `subtractive` (was `multiply`);
  `dynamic-range` value `highest` removed (malformed,
  negates nothing); the non-standard `horizontal` /
  `vertical` feature arms removed, so both evaluate
  false as unsupported features (the real
  `horizontal-viewport-segments` /
  `vertical-viewport-segments` forms stay unsupported
  with the M3-117 remainder); `resolution: infinite`
  now parses (exact/`min-` false, `max-` true at
  1dppx), including range forms such as
  `(resolution < infinite)`, where `infinite` counts
  as the resolution value rather than a second
  feature, and range equality against infinity.
  Tests cover `not (scan: interlace)`,
  `not (environment-blending: subtractive)`,
  `not (resolution: infinite)`, the removed
  `horizontal` arm, and the malformed-value negations.

Commands run in this round, with outcomes:

- `cargo test -p spiral-paint --lib` — 23 passed
  (incl. the two new regression tests above).
- `cargo test -p spiral-gyre --lib media_` — 7 passed
  (incl. the expanded
  `media_range_and_remaining_features_evaluate`).
- `cargo fmt --all` — applied.
- Accept: `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  — 39/39.
- Accept: `just check` — ALL GREEN (fmt, clippy
  `-D warnings`, workspace tests, build,
  orphan-exports and doc-drift audits: 0 findings).
