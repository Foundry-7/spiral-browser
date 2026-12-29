---
id: M3-124
title: HTTP cache completeness — redirect hops, HEAD updates, ranges
status: todo
branch:
agent:
depends_on:
  - M3-62
owns:
  - crates/spiral-network/
  - tasks/M3-124-cache-completeness.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-network --test compression_and_cache"
  - "just check"
---

# M3-124 — HTTP cache completeness (redirects, HEAD, ranges)

Recorded by M3-62 (ADR 0052 decision 5). The shipped cache
covers final GET responses only: redirect hops are always
fetched live (their targets cache normally), a `HEAD`
response does not refresh a stored `GET` entry (RFC 9111
§4.3.5), and ranges/206 partial content are never cached
(requests with `Range` bypass the cache and the encoding
advertisement entirely).

## Goal

1. Cache redirect hops (301/308 and explicitly fresh
   302/307 responses) in both the buffered and streaming
   loops, so a cached redirect is followed without a
   network hop; the per-hop cookie/HSTS/CORS handling for
   cache-served redirects matches the M3-62 rules.
2. Apply `HEAD` responses to stored entries: merge
   headers and freshness from a 200 `HEAD` for the same
   target/variant (RFC 9111 §4.3.5), without storing a
   body.
3. Decide and, if sound, implement partial-content
   caching for single-range 206 responses (stored ranges
   served only to a matching `Range` request; never
   decoded unless the range covers the full representation
   the client would decode). If the decision is "not yet",
   record why in the task Result — do not leave a silent
   gap.

## Reachability

`Client` buffered (`request_inner`) and streaming
(`get_streaming_inner_kind`) hop loops in
`crates/spiral-network/src/lib.rs`.

## Result

_Not started._
