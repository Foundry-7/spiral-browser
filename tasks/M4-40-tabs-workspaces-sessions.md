---
id: M4-40
title: Tabs, workspaces and session management
status: todo
branch:
agent:
depends_on:
  - M3-53
  - M3-56
  - M3-60
  - M4-38
owns:
  - crates/spiral-browser/src/tabs.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/shell.rs
  - crates/spiral-browser/tests/tabs.rs
  - tasks/M4-40-tabs-workspaces-sessions.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test tabs"
  - "just check"
---

# M4-40 — Tabs, workspaces and session management

## Goal

1. Basic tabs: open/switch/close, pinned tabs, tab groups, ctrl/cmd-click and middle-click open, close-undo, duplicate, drag reorder and move between windows, vertical tab list, and side-by-side two-tab panes (both 2026 browser baselines).
2. Sessions and recovery: persisted tab/window sets per profile, restore last session, mark unclean shutdown, crash recovery, lazy restore and tab discard/freeze UI over the M3-60 renderer lifecycle; bounded renderer count and restore resource use.
3. Workspaces: named tab sets in one profile with separate cookies/storage per workspace (shared history/bookmarks/settings), built on the browser-owned cookie/store and persisted across restart; prove two workspaces signed in to one site never see each other's cookies/storage.
4. "Where a tab came from": each tab records user/page/agent opener and source, set only by the browser; views reflect it; tests cover tab open/close/restore/side-by-side and workspace isolation.

## Integration sketch

Browser window/tab manager owns tab identity, opener provenance, workspace partitions and renderer attachment; renderer never chooses another tab's origin/storage. Session restore recreates browsing contexts through `ShellApp` navigation policy; any new IPC tab metadata/bounds is validated browser-side and bumps `PROTOCOL_VERSION` if changed.

## Reachability

`main.rs --window` → tab/workspace manager → per-tab renderer host/views → window layout/input routing. Prove with `tabs` tests (open/close/restore/workspace cookies, crash restore).

## Result

_Not started._
