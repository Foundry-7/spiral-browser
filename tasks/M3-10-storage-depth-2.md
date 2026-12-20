---
id: M3-10
title: Storage depth 2 — JS bindings and IndexedDB completeness
status: todo
branch:
agent:
depends_on:
  - M2-09
owns:
  - crates/spiral-storage/
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-storage -p spiral-vortex"
  - "cargo deny check"
  - "just check"
---

# M3-10 — Storage depth 2 — JS bindings and IndexedDB completeness

JS bindings for the M2-09 storage suite (localStorage, sessionStorage, indexedDB, OPFS from script) and IndexedDB depth: indexes, cursors, inline keyPath keys, multi-request transactions. Exit: script-driven storage works in the windowed shell with the M3-06 storage harness subsets green.
