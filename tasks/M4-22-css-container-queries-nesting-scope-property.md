---
id: M4-22
title: Modern CSS layout: container queries, nesting, @scope and @property
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - tasks/M4-22-css-container-queries-nesting-scope-property.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre container_queries"
  - "cargo test -p spiral-gyre scope_"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M4-22 — Modern CSS layout: container queries, nesting, @scope and @property

## Goal

1. CSS nesting (`&` selector, nested declarations/at-rules, relative selectors, `@nest`-free syntax) and `@scope` with scoping limits/proximity (`@scope (.card) to (.content)`), including cascade specificity per CSS Nesting/Cascade 6.
2. Container queries: `container-type`/`container-name`/`container` shorthand, `@container` size queries with all relevant features (width/height/inline-size/block-size/aspect-ratio/orientation), container query units (`cqw`/`cqh`/`cqi`/`cqb`/`cqmin`/`cqmax`), and **container style queries** (`style(--x: value)`, Interop 2026); selectors cannot style query the container itself.
3. `@property` registration (syntax, inherits, initial-value), typed custom property parsing/computed values and animation interpolation hooks; invalid or cyclic registrations fail closed.
4. Prove container-driven layout, nesting/scope cascade order and registered properties via `container_queries`/`scope_` Gyre tests and layout-wpt reftests.

## Reachability

`spiral-fmt` CSS parser → Gyre cascade/selector matching/containment sizing → layout/paint → layout-wpt reference. Prove with the named tests and reftests.

## Result

_Not started._
