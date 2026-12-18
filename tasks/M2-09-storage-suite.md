---
id: M2-09
title: Storage suite and spiral-storage crate
status: claimed
branch: task/M2-09
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - crates/spiral-storage/
  - Cargo.toml
  - Cargo.lock
  - crates/spiral-context/
accept:
  - "cargo test -p spiral-storage"
  - "just check"
---

# M2-09 — Storage suite and spiral-storage crate

New spiral-storage crate: origin-keyed storage with partitioning, quota and eviction, LocalStorage/SessionStorage, IndexedDB, OPFS (Cache Storage/Service Workers deferred until workers exist). Ephemeral/disposable-tab semantics from June packet 5.3.1 land here as a profile mode. Cookie jar proper lives in M2-10; durable-storage policy is defined here and consumed there.
