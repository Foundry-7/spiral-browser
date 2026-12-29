---
id: M3-107
title: Non-px units and mixed calc() to computed-value time
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - tests/layout-wpt/
  - tasks/M3-107-units-and-mixed-calc.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-107 — Non-px units and mixed calc() to computed-value time

Leftover from M3-78 (M2-08 backlog). The fmt parser still
drops `em`/`rem`/`ex`/`ch` units to bare pixel numbers
(`css/parser.rs` `parse_single_value`) and turns
`vw`/`vh` and friends into keyword text, so `width: 2em`
lays out as 2px and mixed length-percentage `calc()` such
as `calc(100% - 10px)` cannot fold. Carrying units to
computed-value time is the real fix: the value model (or
a unit-preserving representation in the cascade) must
keep the unit until Gyre resolves it against the
element's font size (`em`, with `font-size` itself
against the parent), the root font size (`rem`), or the
viewport (`vw`/`vh`/`vmin`/`vmax`, available at layout
entry the way `MediaContext` already is).

## Goal

- `em`/`rem`/`ex`/`ch` and viewport units resolve
  correctly for the length-valued properties layout
  consumes, including inside `calc()`/`min()`/`max()`/
  `clamp()`.
- Mixed length-percentage `calc()` folds to a
  length-percentage value that layout resolves against
  the containing block (today only homogeneous operands
  fold).

## Reachability

Renderer layout → Gyre computed values → layout/paint.
Proof: new `tests/layout-wpt` cases (em-sized box,
viewport-sized box, mixed `calc()` width) through
`render_dom_frame_with_stylesheet`, plus colocated
cascade tests beside the existing `calc` tests in
`spiral-gyre::style`.

## Result

_Not started._
