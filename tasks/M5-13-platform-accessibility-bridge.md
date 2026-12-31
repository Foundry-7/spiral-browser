---
id: M5-13
title: Platform accessibility bridge and keyboard support
status: todo
branch:
agent:
depends_on:
  - M4-34
  - M3-70
owns:
  - crates/spiral-a11y/
  - crates/spiral-browser/
  - crates/spiral-browser/tests/page_accessibility.rs
  - docs/decisions/
  - tasks/M5-13-platform-accessibility-bridge.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-a11y platform_bridge"
  - "cargo test -p spiral-browser --test page_accessibility bridge"
  - "just check"
---

# M5-13 — Platform accessibility bridge and keyboard support

## Goal

1. Expose M4-34's accessibility tree + focus/selection/text edits to OS assistive technology on macOS (NSAccessibility), Windows (UI Automation) and Linux (AT-SPI) behind a platform adapter, with deterministic IDs/lifetime and no crash on renderer death/navigation.
2. Bidirectional actions from AT: set focus, activate/press, set value/text selection, scroll-into-view, expand/collapse where mapped; events (focus, value changed, live region announcements) are throttled/batched and origin-scoped.
3. Keyboard-only navigation of page and browser chrome with visible focus, full keyboard access to menus/omnibox/tabs/forms, screen-reader labels on shell controls, and forced-colours/reduced-motion/high-contrast honouring across chrome; IME composition integrates with M3-70.
4. Prove tree serialization/updates and action round-trips via a deterministic fake AT bridge in `platform_bridge` tests and `page_accessibility`; native OS smoke checks are documented with platform CI limits.

## Integration sketch

Renderer `spiral-a11y` tree updates over IPC to the browser's platform accessibility adapter (browser process calls OS AT APIs; sandboxed renderer never does), with existing IPC bounds; text/selection actions route through the browser to the owning renderer under origin checks. No new network or file path.

## Reachability

Renderer DOM/styles → `spiral-a11y` → IPC → browser platform adapter → OS screen reader; AT actions reverse path. Prove with fake bridge tests and `page_accessibility` cases.

## Result

_Not started._
