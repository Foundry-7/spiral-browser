---
id: M3-116
title: Auto-margin centring for replaced boxes
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - tests/layout-wpt/
  - tasks/M3-116-replaced-auto-margins.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-116 — Auto-margin centring for replaced boxes

Leftover from M3-78 (M3-52 backlog). Block
auto-margin centring works for ordinary block boxes,
but replaced elements (`<img>` and friends) with a
definite width and `margin-left/right: auto` are not
centred: their used width comes from the intrinsic
size path, which drops the auto-margin distribution.

## Goal

- Distribute auto margins for replaced boxes with a
  definite used width exactly as for block boxes
  (equalsplit when both are auto), in both the block
  and inline formatting contexts Gyre supports.

## Reachability

Renderer layout (Gyre block/inline) → paint. Proof: a
layout-wpt case with a centred fixed-size image box
against a margin-offset reference.

## Result

_Not started._
