---
id: M3-13
title: Layout/CSS depth 2
status: todo
branch:
agent:
depends_on:
  - M2-07
owns:
  - crates/spiral-gyre/
  - crates/spiral-fmt/
  - crates/spiral-dom/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-gyre -p spiral-fmt"
  - "cargo deny check"
  - "just check"
---

# M3-13 — Layout/CSS depth 2

Backlog from M2-07/M2-08/M2-12: @media/@supports evaluation (media context in resolve), mixed length-percentage calc() and non-px units, empty var() fallbacks, origin stylesheets threaded through LayoutEngine::layout, revert tranche rollback (unverified), :not()/:is() matching; named grid lines as auto, repeat(auto-fill) single expansion, baseline alignment as flex-start, RTL direction, sticky scroll behaviour, per-fragment inline paint boxes; complex-script dictionary line breaking (segmenter is non-complex-scripts only); bidi Unicode 18 data when unicode-bidi next releases (currently verified 16.0.0 vs ICU4X 18). Sequence by M3-06 WPT layout/cascade harness yield.
