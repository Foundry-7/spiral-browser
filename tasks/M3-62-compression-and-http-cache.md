---
id: M3-62
title: Compressed responses and an HTTP cache
status: claimed
branch: task/M3-62
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-07
owns:
  - crates/spiral-network/
  - Cargo.toml
  - deny.toml
  - docs/decisions/
  - tasks/M3-62-compression-and-http-cache.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-network --test compression_and_cache"
  - "just check"
---

# M3-62 — Compressed responses and an HTTP cache

Found in the 2026-12-23 plan check. The client never asks for compressed
responses and cannot read them if a server sends one anyway. It also
caches nothing, so every page load fetches everything again. That starts
to matter once pages load stylesheets and images (M3-51, M3-52).

## Goal

1. gzip, Brotli and zstd responses are requested and decoded through
   vetted crates, with a limit on decompressed size.
2. A memory cache follows RFC 9111: freshness, `ETag` and
   `Last-Modified` checks, `no-store`, `Vary`.
3. Cache entries are separated by top-level site, like cookies and
   storage, so one site cannot tell what another has loaded.
4. The ADR decides whether a disk cache is worth having.

## Integration sketch

Renderer `Client` → cache lookup under the request's `StorageKey` →
network → decode → cache. The cache lives in the renderer's own client,
so it crosses no process boundary.

## Reachability

Every fetch in the window. The PNG slice uses the same client.

## Result

_Not started._
