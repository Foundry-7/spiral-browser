---
id: M4-25
title: CSS typography, generated content and zoom
status: todo
branch:
agent:
depends_on:
  - M3-114
  - M3-112
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - tests/layout-wpt/
  - tasks/M4-25-css-typography-generated-content-zoom.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre generated_content"
  - "cargo test -p spiral-gyre text_wrap"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M4-25 — CSS typography, generated content and zoom

## Goal

1. Generated content: `content` strings/attr()/counters/quotes/open-quote/close-quote, `counter-reset`/`counter-increment`/`counter-set`/`counters()`, `::before`/`::after` boxes in layout/paint, and list markers (`::marker`, `list-style-*` including `@counter-style` basics).
2. Typography depth: `text-wrap: balance|pretty`, `text-indent: each-line|hanging` (Baseline 2026), `text-decoration-skip-ink`, new font-relative units `rcap`/`rch`/`rex`/`ric`, `baseline-shift`, `line-break`/`word-break`/`overflow-wrap`/`hyphens` subset and `user-select`.
3. CSS `zoom` property (Interop 2026) affecting layout geometry (distinct from transform), plus `::first-letter`/`::first-line`/`::selection`/`::placeholder` basic styling.
4. Prove counters/generated boxes, wrapping and zoom layout with Gyre unit tests and layout-wpt reftests; unsupported counter-style descriptors are named gaps.

## Reachability

CSS parser → Gyre computed/layout/paint → `SoftwareRenderer`; layout-wpt reftests. Prove with named tests.

## Result

_Not started._
