---
id: M4-23
title: CSS anchor positioning
status: todo
branch:
agent:
depends_on:
  - M3-113
  - M3-53
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-browser/tests/page_anchor.rs
  - tests/layout-wpt/
  - tasks/M4-23-anchor-positioning.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre anchor_position"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M4-23 — CSS anchor positioning

## Goal

1. Implement CSS anchor positioning (Interop 2026, Baseline late 2026): `anchor-name`, `position-anchor`, `anchor-scope`, `position-area`, `anchor()`/`anchor-size()`, `position-try-fallbacks`/`@position-try`, `position-visibility` and inset-area fallback behaviour.
2. Resolve anchored boxes after normal layout and reposition on resize/scroll/anchor movement without full-page relayout where avoidable; handle containing-block/transform interactions and ensure out-of-flow anchors do not loop.
3. Integrate `popover`/tooltip use from M4-19 where applicable; capped anchor lookups and invalid/unresolvable anchor references fall back like the spec.
4. Prove anchored placement and fallback chains with `anchor_position` unit tests, a `page_anchor.rs` scroll/resize case and layout-wpt reftests.

## Reachability

Gyre cascade/layout resolves anchor references → positioned layout computes anchor geometry → paint/Frame. Prove with unit tests, layout-wpt reftest and `page_anchor` loopback page.

## Result

_Not started._
