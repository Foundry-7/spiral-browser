---
id: M3-111
title: Per-fragment inline paint boxes
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - tasks/M3-111-inline-fragments.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-111 — Per-fragment inline paint boxes

Leftover from M3-78 (M2-07 backlog). An inline element
split across lines (or across block-container
boundaries) currently paints from one box: its
background, borders and outline do not fragment per
line box the way CSS Inline Layout requires, and
`box-decoration-break: clone`/`slice` is not modelled.
Paint needs one fragment box per line fragment, sized
to the fragment's ink extent on that line.

## Goal

- Record per-fragment inline boxes in Gyre's layout
  output (x/y/width per line fragment).
- Paint backgrounds/borders per fragment, honouring
  `box-decoration-break` (slice default).

## Reachability

Renderer layout (Gyre inline formatting) → paint
element backgrounds/borders. Proof: a layout-wpt case
with a wrapped inline element carrying a background
and border, against a reference built from per-line
blocks.

## Result

_Not started._
