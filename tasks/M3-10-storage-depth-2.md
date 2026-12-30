---
id: M3-10
title: Storage depth 2 — JS bindings and IndexedDB completeness
status: claimed
branch: task/M3-10
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M2-09
  - M3-24
owns:
  - crates/spiral-storage/
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
  - tasks/M3-10-storage-depth-2.md
accept:
  - "cargo test -p spiral-browser --test page_storage"
  - "just check"
---

# M3-10 — Storage depth 2 — JS bindings and IndexedDB completeness

JS bindings for the M2-09 storage suite (localStorage, sessionStorage, indexedDB, OPFS from script) and IndexedDB depth: indexes, cursors, inline keyPath keys, multi-request transactions. Exit: script-driven storage works in the windowed shell with the M3-06 storage harness subsets green.

## Reachability

Page script (M3-24) → storage bindings → the profile's origin-partitioned engine (renderer requests storage from the browser process over IPC; partitions are never decided by the renderer). `page_storage.rs` writes `localStorage` from one page load and reads it back after a reload, and shows a second origin cannot see it.

## Result

_Not started._
