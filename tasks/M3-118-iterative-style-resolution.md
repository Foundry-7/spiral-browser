---
id: M3-118
title: Iterative style resolution and selector matching
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - tests/layout-wpt/
  - tasks/M3-118-iterative-style-resolution.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-118 — Iterative style resolution and selector matching

Leftover from M3-78 (found in M3-52's Windows CI; the
layout-wpt harness's 256 MB thread masks it). Style
resolution recurses up the ancestor chain and
selector matching recurses over selector steps and
`:has()` relative chains, so a sufficiently deep DOM
can overflow the stack on a normal thread.
`StyleCache` already resolves deep chains iteratively
in one path; the remaining recursive walks (matching,
custom-property environments, tree walks in style
collection) need the same treatment or an explicit
depth budget with a defined degradation.

## Goal

- No unbounded recursion over DOM depth or selector
  length on the style/matching path: iterative walks,
  or a documented depth cap that fails closed (rule
  does not match / style falls back to inherited)
  instead of overflowing.
- A deep-DOM regression test on a small-stack thread
  proving the bound.

## Reachability

Renderer style resolution/matching → layout. Proof:
the deep-DOM test plus the layout-wpt corpus staying
green at a reduced harness stack if the harness is
adjusted.

## Result

_Not started._
