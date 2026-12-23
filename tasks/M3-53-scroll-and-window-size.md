---
id: M3-53
title: Scroll pages and fit them to the window
status: claimed
branch: task/M3-53
agent: opencode/muse-ember-1.1
depends_on:
  - M3-19
  - M3-34
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-core/src/lib.rs
  - crates/spiral-render/
  - crates/spiral-browser/tests/window_scroll.rs
  - tasks/M3-53-scroll-and-window-size.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test window_scroll"
  - "just check"
---

# M3-53 — Scroll pages and fit them to the window

Found in the 2026-12-23 plan check. A page is laid out for a fixed
1024×768 and drawn once. Nothing scrolls, so anything below the first
screen cannot be seen. Resizing the window does not lay the page out
again, and screens with more than one pixel per point are ignored.

## Goal

1. Mouse wheel, trackpad, Page Up/Down, Space, Home, End and arrow keys
   scroll the page, within its real height.
2. Resizing lays the page out again for the new size.
3. Pages draw sharply at the display's scale factor.
4. Find-in-page scrolls to its match, and `#fragment` addresses scroll
   to their target.
5. Frame size stays bounded however tall the page is.

## Integration sketch

Window input (browser process) → `Resize` or a new scroll message over
IPC → renderer paints the visible tiles → `Frame`. Boundary: the
renderer reports the page height, so the browser clamps it. A frame may
not exceed the existing size check.

## Reachability

`main.rs --window` → `ShellApp` input handling → renderer.

## Result

_Not started._
