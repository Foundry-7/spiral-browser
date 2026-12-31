---
id: M4-29
title: Cache API and offline storage controls
status: todo
branch:
agent:
depends_on:
  - M3-03
  - M3-10
owns:
  - crates/spiral-storage/
  - crates/spiral-browser/
  - crates/spiral-vortex/
  - crates/spiral-browser/tests/page_storage.rs
  - tasks/M4-29-cache-api-offline-storage.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_storage cache"
  - "cargo test -p spiral-storage cache_"
  - "just check"
---

# M4-29 — Cache API and offline storage controls

## Goal

1. Cache API (`caches.open`/`match`/`matchAll`/`put`/`add`/`addAll`/`delete`/`keys`) backed by `spiral-storage`, origin-partitioned and quota-accounted, with Request/Response storage and Vary/credentials semantics matching fetch keys.
2. Service Worker fetch/offline integration using Cache API; `StorageManager` (`estimate`, `persist`, `persisted`) and quota/persistence UI hooks; OPFS root access from workers wired through M3-10 bindings.
3. Cache entries never bypass CSP/egress on fill; eviction follows the unified quota pool and persistent grants, and clearing site data removes Cache API storage with other origin data.
4. Prove offline reload served from Cache API, quota eviction, and cross-origin isolation in `page_storage.rs`/`cache_` tests.

## Reachability

Service worker/renderer script → Vortex Cache/Storage bindings → browser-mediated `spiral-storage` partition → loader/fetch path. Prove with `page_storage` loopback reload and `cache_` unit tests.

## Result

_Not started._
