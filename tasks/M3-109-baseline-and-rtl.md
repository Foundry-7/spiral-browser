---
id: M3-109
title: Flex baseline alignment and RTL logical axes
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - tasks/M3-109-baseline-and-rtl.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-109 — Flex baseline alignment and RTL logical axes

Leftover from M3-78 (M2-07 backlog). Two alignment
gaps in Gyre:

- Baseline alignment is approximated as `flex-start`:
  `align-items: baseline` (and `align-self: baseline`,
  `first`/`last` variants) should align flex items by
  their first/last text baseline. Gyre measures text
  lines, so the baseline offset is derivable from the
  first line box of each item.
- `direction: rtl` is not modelled. `direction` is not
  even a resolved property today, and the logical
  inline axis is assumed left-to-right everywhere
  (flex row main axis and `justify-content` `start`/
  `end`, block/text alignment for `start`/`end`,
  floats, grid auto-placement and column line
  direction).

## Goal

- Baseline-aligned flex rows/columns offset items so
  their text baselines coincide.
- `direction` resolves (inherited, initial `ltr`) and
  flips the inline-start edge for flex, grid, float
  and text alignment under `rtl`.

## Reachability

Renderer layout → Gyre flex/grid/block → paint.
Proof: layout-wpt cases for a baseline-aligned row and
an RTL flex row, each against a plainer-mechanism
reference.

## Result

_Not started._
