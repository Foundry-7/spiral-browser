---
id: M2-07
title: Layout completeness — flex, grid, inline formatting, positioning
status: todo
branch:
agent:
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
