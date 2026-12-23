---
id: M3-54
title: Click links, and go back, forward and reload
status: claimed
branch: task/M3-54
agent: opencode/muse-ember-1.1
depends_on:
  - M3-49
  - M3-53
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/event_loop.rs
  - crates/spiral-browser/src/tab.rs
  - crates/spiral-browser/src/shell.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-gyre/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-ui/
  - crates/spiral-browser/tests/window_links.rs
  - tasks/M3-54-links-and-history.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test window_links"
  - "just check"
---

# M3-54 — Click links, and go back, forward and reload

The window handles no mouse input, so the only way to move between
pages is to type an address. There is no back, forward or reload, though
history is recorded (M3-02) and the renderer already accepts `Reload`.

## Goal

1. Clicking a link opens it. The pointer and a status line show where it
   leads.
2. Back, forward and reload work from the keyboard and from buttons, and
   back returns to the previous scroll position.
3. The page that holds the link is the navigation's starting page, so
   `SameSite=Strict` cookies follow M3-49. Back, forward and reload
   repeat the original one.
4. The page-started route refuses trusted hosts using one list. The
   window's host worker makes that list today (`window.rs`, empty) and
   gives it to `RendererHost`; the same list goes to whatever handles
   `RequestNavigate`. `event_loop.rs` checks its own empty list (review
   of PR #155) and only a test runs it, through `BrowserShell`: either
   the window uses it with the shared list, or it is removed.
5. A page cannot send the window to `file:` or a shared-trusted address,
   and `javascript:` links do nothing.
6. Clicks reach the renderer with the element they hit. Running page
   listeners for them is M3-45.
7. Trusted fixture/`about:` surfaces scroll and resize with the
   window (their in-process session renders at the shell
   viewport), and trackpad/momentum input is modelled on the
   M3-53 scroll path (leftover from M3-53 review round 1).

## Integration sketch

Click (browser process) → IPC → renderer finds the link →
`RequestNavigate { url }` → browser checks the address, adds the
starting page from its own record (`TabState::page_url`) →
`RendererHost::ensure_renderer_from`. Boundary: the renderer proposes an
address and never says where the request came from.

## Reachability

`main.rs --window` → `ShellApp` mouse and key handling.

## Result

_Not started._
