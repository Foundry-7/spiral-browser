---
id: M3-123
title: Persistent (disk) HTTP cache tier behind the profile
status: todo
branch:
agent:
depends_on:
  - M3-62
owns:
  - crates/spiral-network/
  - crates/spiral-browser/
  - docs/decisions/
  - tasks/M3-123-persistent-http-cache.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-network --test compression_and_cache persistent"
  - "just check"
---

# M3-123 — Persistent (disk) HTTP cache tier

Recorded by M3-62 (ADR 0052 decision 4). M3-62 shipped a
private in-memory RFC 9111 cache in the renderer's client
and explicitly deferred any disk tier: the renderer is
sandbox-confined away from the profile directory
(ADR 0039/0046), so persistent cache state is
browser-owned and broker-mediated, like cookies. That
mediation, plus eviction, corruption handling, quota and
privacy-wipe semantics, is a design of its own and needs a
measurement first: how much repeat-load cost survives a
renderer/process restart on the real-site corpus?

## Goal

1. Measure: with the M3-62 memory cache cold (fresh
   renderer), repeat navigation/subresource fetches
   re-hit the network; quantify bytes/requests saved by a
   warm cache on the corpus harness before building
   anything persistent.
2. Decide (new ADR, or amend 0052): storage location
   under the profile, mediation shape over the broker
   (browser-owned store vs renderer-writable confined
   cache directory), entry format and integrity checks,
   eviction/quota, and wipe behaviour (profile clear,
   ephemeral profiles never persist).
3. Implement the decided tier behind the existing
   `HttpCache` surface so `Client` fetch paths are
   unchanged, with hermetic tests proving a hit across
   client restarts and no hit for ephemeral profiles.

## Reachability

`spiral-renderer` client fetches → mediated cache store
in `spiral-browser` → profile cache directory. Until this
lands, ADR 0052's memory cache is the whole cache.

## Result

_Not started._
