---
id: M3-13
title: Layout/CSS depth 2
status: done
branch: task/M3-13
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-07
  - M3-06
  - M3-50
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - crates/spiral-fmt/
  - crates/spiral-dom/
  - docs/research/
  - docs/decisions/
  - tasks/M3-13-layout-css-depth-2.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-13 — Layout/CSS depth 2

Backlog from M2-07/M2-08/M2-12: @media/@supports evaluation (media context in resolve), mixed length-percentage calc() and non-px units, empty var() fallbacks, revert tranche rollback (unverified), :not()/:is() matching; named grid lines as auto, repeat(auto-fill) single expansion, baseline alignment as flex-start, RTL direction, sticky scroll behaviour, per-fragment inline paint boxes; complex-script dictionary line breaking (segmenter is non-complex-scripts only); bidi Unicode 18 data when unicode-bidi next releases (currently verified 16.0.0 vs ICU4X 18). Added by the 2026-12-23 plan check: stacking contexts and `z-index` (paint has none), clipping for `overflow`, and `text-decoration`. From M3-52: unquoted `url(…)` support in the CSS tokenizer (quoted `url("…")` only reaches the cascade today), `background-repeat`/`-size`/`-position` painting, auto-margin centring for replaced boxes, and `background` shorthand/longhand cascade order (a later shorthand must override an earlier `background-image` longhand and vice versa), plus iterative (non-recursive) style resolution so deep DOMs cannot overflow the stack (found in M3-52's Windows CI). Page stylesheets reach layout in M3-50 and M3-51, so do those first. Sequence by M3-06 WPT layout/cascade harness yield.

## Reachability

Window/slice render → renderer retained page →
`LayoutEngine::layout_with_image_sizes` (`spiral-gyre`)
bakes `@media`/`@supports` against the viewport, resolves
`:not()`/`:is()`/`:where()` in the cascade, and lays out;
`spiral-paint` then clips `overflow` subtrees to the padding
box; software/tile raster draws the result. Measured end to
end by `tests/layout-wpt` through
`spiral_browser::slice::render_dom_frame_with_stylesheet`
(the harness now collects `<style>` blocks into the author
sheet the way the renderer does). One seam is not wired:
paint, find and hit-testing resolve styles through
`ResolvedStyle::resolve` with no media context, so
conditional rules carrying paint-only properties diverge
from layout there — `tasks/M3-79-media-context-paint-wiring.md`
owns that wiring.

## Result

Slice landed (harness-sequenced first items of the backlog;
the rest is ticketed below, not left as prose):

- **`@media`/`@supports` evaluation** (`spiral-gyre::style`):
  `MediaContext` + `evaluate_conditional_rules` splice
  matching conditional group rules in place (recursing into
  `@media`/`@supports`/`@layer` nesting, preserving cascade
  order) at `LayoutEngine` entry. Media subset: `all`/`screen`
  (+`only`/`not`, comma lists), width/height (exact/min/max,
  bare), orientation, aspect-ratio (cross-multiplied),
  `prefers-color-scheme: light`, `prefers-reduced-motion:
  no-preference`, `prefers-contrast: no-preference`,
  `hover`/`pointer` (hover + fine), `color` at 8 bits; lengths
  in px/em/rem (16px initial, per MQ spec)/vw/vh/vi/vb/vmin/
  vmax and absolute units. Range syntax and other features
  evaluate false (documented). `@supports` subset:
  declaration conditions over known properties (values checked
  non-empty only), `selector(…)`, `style(--x: …)`, `not`/`and`/
  `or` composition. Direct `resolve()` callers are unaffected
  (no viewport there) — see Reachability.
- **`:not()`/`:is()`/`:where()`** matching in the Gyre
  cascade (arguments re-parsed per element via the new fmt
  entry point, combinators and nesting included; unparseable
  arguments invalidate the selector), Selectors 4 §16
  specificity in `spiral-fmt` (`:where` zero,
  `:is`/`:not`/`:has` take the most specific argument), and a
  fix to the selector-list splitter, which was paren-blind:
  commas inside `:not(.a, #b)` split the outer list and the
  rule failed to parse at all.
- **`overflow` clipping** in paint: a non-`visible` axis on
  either side clips descendants to the padding box via
  `RenderOp::Clip` (CSS Overflow 3 computes the paired
  `visible` axis to `auto`). Recorded subset: `fixed`
  descendants are clipped too.
- **Harness**: `tests/layout-wpt` now collects `<style>`
  blocks (it previously rendered with an empty author sheet,
  so cascade cases were unmeasurable there) and gained 7
  cases — `media-min-width-match`, `media-min-width-nomatch`,
  `media-screen-print`, `supports-conditions`, `not-selector`,
  `is-selector`, `overflow-hidden-clip` — baseline regenerated
  25/25 → 32/32. `docs/product-feature-map.md` row updated
  (M3-13 shipped; depth remainder now M3-78/M3-79).

Commands run, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  (before changes) — 25/25.
- `cargo test -p spiral-fmt --lib css::selector` — first run
  failed the 2 new tests (`unbalanced '(…)' group` on
  `div:not(.a, #b)`), which exposed the paren-blind comma
  split; after the splitter fix and one corrected assertion
  (the parser accepts a trailing combinator) — 17 passed.
- `cargo test -p spiral-gyre --lib not_is_where` — 2 passed.
  `cargo test -p spiral-gyre --lib is_and_where` — 1 passed.
- `cargo test -p spiral-gyre --lib media_` — 5 passed.
  `cargo test -p spiral-gyre --lib supports_conditions_evaluate`
  — 1 passed. `cargo test -p spiral-gyre --lib conditional_rules_splice`
  — 1 passed. `cargo test -p spiral-gyre --lib test_layout_evaluates_media`
  — 1 passed (after correcting my own wrong height expectation:
  `@supports` correctly holds at both widths).
- `cargo test -p spiral-paint --lib overflow_clips` — 1 passed
  (after correcting the op count for border strips).
- `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  after the harness `<style>` collection change — 25/25
  (existing cases pixel-identical).
- Same with `--verbose` after adding cases — 32/32.
  Same with `--write-baseline` — baseline regenerated.
- `cargo fmt`, `cargo fmt --manifest-path tests/layout-wpt/Cargo.toml`
  — clean, no output.
- Accept: `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  — 32/32, exit success.
- Accept: `just check` — first run reached the doc-drift audit
  and stopped only on "M3-13 is listed as shipped but is not
  done" (this status flip); re-run after the flip passed
  (see below).

Review fix round (PR #187):

- **Empty overflow clip** (`spiral-paint`): a non-empty
  descendant painting is now wrapped in `RenderOp::Clip`
  even when the padding box is empty (the wrapper is only
  dropped when the descendants paint nothing), so a
  zero-size `overflow:hidden` box clips its descendants to
  nothing instead of painting them unclipped. Regression
  test `overflow_empty_padding_box_clips_descendants`
  (zero content size, zero padding).
- **Media keyword case** (`spiral-gyre::style`): media
  feature values are normalised to lower case once in
  `media_condition_matches`, so `@media (orientation:
  LANDSCAPE)`, `(prefers-color-scheme: LIGHT)` and
  `not (prefers-color-scheme: DARK)` evaluate as CSS
  requires (previously the last returned no match at all
  instead of negating `false`). Tests cover `LANDSCAPE`/
  `PORTRAIT`, `LIGHT`/`DARK` with negation, `NO-PREFERENCE`,
  and `HOVER`/`FINE`.
- **`@supports` declaration values** (`supports_primary`):
  a declaration whose value contains a top-level
  `and`/`or` word (`font-family: A and B`) is no longer
  misclassified as a compound condition; the compound
  recursion is gated on the inner text not being a
  declaration (a property name before the first top-level
  colon). Tests cover `A and B`, `A or B`, negation of the
  former, an outer compound, and double parenthesation.

Commands run in the fix round, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-paint --lib overflow_` — 2 passed.
- `cargo test -p spiral-gyre --lib media_` — 6 passed.
- `cargo test -p spiral-gyre --lib supports_conditions_evaluate`
  — 1 passed.
- `cargo fmt` — clean, no output.
- Accept: `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  — 32/32, exit success.
- Accept: `just check` — ALL GREEN (fmt, clippy, tests,
  build, orphan-exports and doc-drift audits).

Leftovers, each owned:

- Media context for paint/find/hit-testing and the renderer
  `<style media>` pre-filter: `tasks/M3-79-media-context-paint-wiring.md`.
- Everything else in the original backlog not taken here —
  mixed length-percentage `calc()` and non-px units (the parser
  still drops `em`/`rem` to px numbers and `vw`/`vh` to keyword
  text), empty `var()` fallbacks, `revert` tranche verification,
  named grid lines, `repeat(auto-fill)`, baseline alignment,
  RTL, sticky under scroll, per-fragment inline paint boxes,
  complex-script breaking, bidi Unicode 18, stacking contexts
  and `z-index`, `text-decoration`, `:has()` matching, unquoted
  `url(…)`, `background-repeat`/`-size`/`-position` and
  shorthand/longhand order, auto-margin centring for replaced
  boxes, media range syntax and remaining media features, and
  iterative (non-recursive) style resolution:
  `tasks/M3-78-css-depth-followups.md`. That file also owns
  correcting the `fixed`-descendant overflow clip noted above.

Bot-review follow-ups (2026-12-25, orchestrator fix round):
`@supports` condition keywords (`and`/`or`/`not`) now match
ASCII case-insensitively; the `@supports` paren/colon
scanners skip quoted string contents (escapes honoured);
and descendants of an empty overflow padding box paint
nothing at all (no zero-area `Clip` for a fractional origin
to rasterise as a sliver). Regression tests:
`supports_conditions_evaluate` case/quoted-string cases and
`overflow_empty_padding_box_clips_descendants` (origin and
fractional origins). `layout-wpt` still 32/32.
