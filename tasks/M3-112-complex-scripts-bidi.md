---
id: M3-112
title: Complex-script line breaking and bidi Unicode 18
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - tests/layout-wpt/
  - tasks/M3-112-complex-scripts-bidi.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-112 — Complex-script line breaking and bidi Unicode 18

Leftover from M3-78 (M2-12 backlog). Gyre's line
segmenter covers non-complex scripts only: scripts
needing dictionary-based breaking (Thai, Lao, Khmer
and similar) and complex-context shaping breaks are
not handled, and the `unicode-bidi` data is verified
at Unicode 16.0.0 against ICU4X 18 (the skew is
documented in the text module).

## Goal

- Dictionary (or pair-table) line breaking for the
  complex scripts the bundled fonts actually shape,
  wired into inline formatting without regressing the
  non-complex segmenter.
- Re-verify/upgrade `unicode-bidi` data at Unicode 18
  when the crate releases it, and refresh any pinned
  expectations.

## Reachability

Renderer layout → Gyre text/inline → paint. Proof:
Gyre text tests over Thai/Lao samples plus a
layout-wpt case with a wrapping Thai line.

## Result

_Not started._
