---
id: M3-125
title: Shell reload revalidates instead of serving the HTTP cache fresh
status: todo
branch:
agent:
depends_on:
  - M3-62
owns:
  - crates/spiral-browser/
  - tasks/M3-125-reload-cache-revalidation.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser reload"
  - "just check"
---

# M3-125 — Reload must revalidate, not serve fresh cache

Recorded by M3-62 (ADR 0052 decision 5). Since M3-62 the
renderer client serves fresh cache entries without
touching the network. The window's Reload action still
issues an ordinary navigation, so a reload inside the
freshness lifetime presents the cached document — the
opposite of what Reload means in every other browser
(revalidate, fetching a new body when the server says it
changed).

## Goal

1. A user Reload (window button/keyboard) makes the
   navigation fetch revalidate: cached entries are
   refreshed (conditional request when validators exist)
   or refetched, never served fresh silently. Ordinary
   navigations and subresource loads keep M3-62
   behaviour.
2. The reload signal travels shell → renderer → client
   fetch without widening trust: it can only force *more*
   network validation, never bypass a security check.
   Per-fetch `Cache-Control: no-cache` through the
   existing caller-header path is one honest shape; a
   dedicated client knob is another — pick one and record
   why.
3. Hermetic proof: loopback reload against a counting
   server shows the revalidation/new body, pinned in a
   `spiral-browser` integration test.

## Reachability

Window Reload → renderer navigation fetch
(`spiral-renderer` `get_streaming` path, ADR 0052 cache
in `spiral-network`). Until this lands, Reload serves
fresh cache entries within their freshness lifetime.

## Result

_Not started._
