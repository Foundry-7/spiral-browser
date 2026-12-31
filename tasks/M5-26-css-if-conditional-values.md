---
id: M5-26
title: CSS if() and conditional values
status: todo
branch:
agent:
depends_on:
  - M4-22
  - M4-06
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - tasks/M5-26-css-if-conditional-values.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre if_function"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M5-26 — CSS if() and conditional values

## Goal

1. Implement CSS `if()` conditional values (shipped in Safari 27.3, December 2026; tracking Baseline): condition syntax (`style()`, `media()`, `supports()`, `else`) and lazy branch evaluation with the same condition engine as M4-22/@media/@supports.
2. Support `if()` in custom properties and standard properties per spec, with cycle detection, invalid-branch fallback and computed-value serialization; unknown/unsupported condition functions fail as invalid declarations.
3. Prove conditional value resolution across media/style/supports and custom-property cycles with `if_function` Gyre tests and a layout-wpt case; record draft-spec deviations explicitly.

## Reachability

`spiral-fmt` parser → Gyre condition evaluation/computed values → paint/layout → layout-wpt case. Prove with `if_function` tests and reftest.

## Result

_Not started._
