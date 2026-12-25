---
id: M3-13
title: Layout/CSS depth 2
status: claimed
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

Layout runs in the renderer after M3-19; behaviour reaches users through shell navigate. Sequence by the M3-06 layout harness: each slice raises its pass count with the baseline updated in the same PR.

## Result

_Not started._
