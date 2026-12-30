---
id: M4-34
title: Accessibility tree and ARIA semantics foundation
status: todo
branch:
agent:
depends_on:
  - M3-58
  - M3-45
owns:
  - crates/spiral-dom/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-vortex/
  - crates/spiral-a11y/
  - Cargo.toml
  - AGENTS.md
  - docs/architecture.md
  - docs/decisions/
  - crates/spiral-browser/tests/page_accessibility.rs
  - tasks/M4-34-accessibility-tree-aria-foundation.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-a11y accessibility_"
  - "cargo test -p spiral-browser --test page_accessibility"
  - "just check"
---

# M4-34 — Accessibility tree and ARIA semantics foundation

## Goal

1. New `spiral-a11y` crate computing an accessibility tree from DOM + computed styles: role mapping from HTML elements, accessible name/description per AccName, states/properties, live regions, headings, lists, tables and generic containers; hidden/inert/display:none/aria-hidden pruning.
2. ARIA reflection in DOM/Vortex (`role`, `aria-*`, `Element.aria*` where applicable), `ElementInternals` basics for custom elements, focus order/focusability (`tabindex`, inert, modal dialog), and keyboard focus/activation basics.
3. Media/feature preferences and accessibility CSS: `prefers-reduced-motion` (shared with M4-02), `prefers-contrast`, `prefers-reduced-transparency`, `prefers-reduced-data`, `forced-colors`/`forced-color-adjust`, `:focus-visible` and accessible focus styling.
4. Expose a deterministic internal tree for M5-13's platform bridge and test roles/names/states/pruning via `accessibility_` unit tests and `page_accessibility.rs`; no OS bridge in this task.

## Reachability

Renderer DOM + style → `spiral-a11y` tree builder → renderer/browser internal snapshot (M5-13 exposes it to OS assistive tech). Prove with unit tests and `page_accessibility` loopback pages.

## Result

_Not started._
