---
id: M3-108
title: Empty var() fallbacks and revert verification
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - tests/layout-wpt/
  - tasks/M3-108-var-fallbacks-and-revert.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-108 — Empty var() fallbacks and revert verification

Leftover from M3-78 (M2-08 backlog). The fmt value
parser drops commas as separators, so `var(--x,)` is
indistinguishable from `var(--x)` today: an empty
fallback substituting an empty token stream (leaving
the surrounding value list intact, e.g.
`margin: 1px var(--missing,) 2px`) cannot be expressed,
and substitution-failure handling never sees the
difference. Separately, `revert` tranche rollback has
only unit coverage (`revert-layer` has tests; `revert`
itself is recorded unverified end to end since M2-08).

## Goal

- Preserve the presence of an empty `var()` fallback
  through parsing into substitution, so an empty
  fallback splices nothing instead of invalidating the
  declaration (and a whole-value empty substitution
  still behaves as `unset`).
- End-to-end tests (cascade + one layout-wpt case) for
  `revert` rolling back across UA/user/author tranches.

## Reachability

Renderer cascade → Gyre computed values → layout.
Proof: colocated `var()`/`revert` tests in
`spiral-gyre::style` plus a layout-wpt case for the
empty-fallback splice.

## Result

_Not started._
