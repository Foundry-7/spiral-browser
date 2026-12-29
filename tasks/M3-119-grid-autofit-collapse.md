---
id: M3-119
title: Grid auto-fit collapse and auto-repeat accounting
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - tests/layout-wpt/
  - tasks/M3-119-grid-autofit-collapse.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-119 — Grid auto-fit collapse and auto-repeat accounting

Leftover from M3-78. `repeat(auto-fill/auto-fit, …)`
expansion (M3-78) counts repetitions against the
definite container size and the tracks parsed before
the repetition. Remaining spec divergences:

- `auto-fit` empty tracks collapse to zero (gaps
  included) so remaining tracks re-distribute;
  today auto-fit shares auto-fill expansion.
- Tracks after an auto-repeat count toward the
  container when the repetition count is computed
  (whole-list accounting, not just the prefix).
- An unknown named line currently falls back to auto
  placement; verify against the spec fallback and
  align.

## Goal

- Collapse empty auto-fit tracks after placement
  (sizes and gaps) before track sizing/alignment.
- Compute the auto-repeat count over the whole
  template (prefix + pattern + suffix).
- Named-line fallback matches the spec for names with
  no occurrence in the explicit grid.

## Reachability

Renderer grid layout → paint. Proof: layout-wpt
cases for auto-fit with fewer items than tracks
under `justify-content: center`, plus grid unit tests
in `spiral-gyre::grid`.

## Result

_Not started._
