# ADR 0052 — Compressed responses and the HTTP cache

- **Date:** 2026-12-29
- **Status:** Accepted (implemented on branch `task/M3-62` for owner review; not yet merged)
- **Task:** M3-62
- **Builds on:** ADR 0039 (renderer socket broker), ADR 0043
  (networking completion 2), ADR 0046 (browser-owned cookies)

## Context

The HTTP client never asked for compressed responses and
could not read them if a server sent one anyway, and it
cached nothing, so every page load re-fetched stylesheets,
scripts and images unchanged. Production fetches mostly use
the streaming path (`get_streaming` in the renderer, the
subresource loader, downloads), so compression and caching
had to cover buffered and streaming fetches alike, inside
the renderer's own client, crossing no process boundary.

## Decision

1. **Advertise, then decode, fail closed.** Every request
   without a caller `Range` and without a caller-supplied
   `Accept-Encoding` carries `Accept-Encoding: gzip,
   deflate, br, zstd`. `Content-Encoding` chains decode in
   reverse order through vetted crates (`flate2` for
   gzip/deflate — multi-member gzip included — `brotli`,
   `zstd`); `identity` is a no-op. An unknown token is an
   error on both paths, never a pass-through of compressed
   bytes to a consumer expecting the decoded body. After a
   decode, `Content-Encoding` and `Content-Length` are
   removed from the caller-visible headers because both
   describe bytes the caller no longer has. HEAD answers,
   bodiless statuses (204/205/304), empty wire bodies,
   range requests and manual-mode redirect responses are
   not decoded.
2. **A decompressed-size limit on every path.** Decoded
   output is capped (default 64 MiB,
   `compression::DEFAULT_MAX_DECOMPRESSED_BYTES`, per-client
   via `Client::set_max_decompressed_bytes`, `0` =
   unlimited) so a zip bomb fails with an error instead of
   filling memory. Buffered bodies decode stage by stage
   under the cap; streamed bodies decode incrementally —
   wire chunks are fed to the pull decoder, which answers
   `WouldBlock` until the next chunk (colocated tests drive
   the bridge one byte at a time for every format) — and
   the cap counts cumulative output there too. Truncated
   streams and trailing garbage after a finished stream
   are errors. The cap is client-wide, so the downloads
   path (which streams to disk, where memory is not the
   risk) inheriting it is a recorded leftover, M3-126.
3. **A private, bounded, in-memory RFC 9111 cache in the
   client.** Entries hold the wire representation (still
   encoded, original headers) keyed by
   `(StorageKey, URL, Vary values)`: partitioned by
   top-level site exactly like cookies and storage, so one
   site cannot use or probe another's entries. The cache
   is LRU-bounded by bytes (default 32 MiB total, 4096
   entries; an oversized entry is never stored) and can be
   replaced or disabled with `Client::set_http_cache`.
   Implemented: freshness from `max-age`, `Expires`, and
   the `Last-Modified` heuristic for default-cacheable
   statuses; age from `Date`/`Age`, replayed as a refreshed
   `Age` header on serves; request directives `no-store`,
   `no-cache`, `max-age`, `min-fresh`, `max-stale`,
   `only-if-cached` (504, no network); response directives
   `no-store`, `no-cache`, `must-revalidate`, `public`;
   the RFC 9111 §3 default-cacheable status set plus any
   status with explicit freshness (206 excepted);
   `Vary` variant selection (`Vary: *` never stores); the
   §3.5 Authorization rule; conditional revalidation with
   `ETag`/`Last-Modified` and §4.3.4 header merging on 304
   (hop-by-hop fields and `Content-Length` /
   `Content-Encoding` are never merged over the stored
   representation). Lookup happens after the hop's
   security preparation (mixed content, CSP, egress, filter
   all still judge the URL), and a cache serve still runs
   the CORS actual-response and COEP checks against the
   current context; cookies and HSTS are recorded only from
   live answers, never replayed from cache. Streaming
   fetches tee their wire body into the cache on clean
   completion and serve hits from memory, decoded.
4. **No disk cache — for now.** A persistent cache would
   have to live with the profile, but the renderer client
   that owns this cache today is sandbox-confined away
   from the profile directory (ADR 0039/0046: persistent
   state is browser-owned and broker-mediated), so a disk
   tier means a new mediated store with its own eviction,
   corruption, quota and privacy-wipe semantics — a design
   of its own, bought only when repeat-load cost is
   measured to matter. The memory cache is the accepted
   first tier; the re-gate is M3-123, which owns the
   persistent-cache design (including wipe semantics with
   the profile) and the measurement that justifies it.
5. **Named subsets are leftovers, not silent gaps.**
   Redirect hops are fetched live (their final targets
   cache normally), `HEAD` does not update entries,
   ranges/206 are never cached, `s-maxage` counts only as
   explicit freshness for the Authorization rule (this is
   a private cache), request `immutable` is ignored, and a
   shell reload does not yet force revalidation. These are
   owned by M3-124 (cache completeness) and M3-125 (reload
   bypass) respectively.

## Consequences

- Compressed pages, scripts, stylesheets and images decode
  transparently on the paths the renderer actually drives,
  and repeat loads within a renderer lifetime stop
  re-fetching fresh entries (validated behaviour pinned by
  `crates/spiral-network/tests/compression_and_cache.rs`).
- A hostile or broken encoder can no longer smuggle
  compressed bytes or an unbounded expansion into parsers:
  unknown encodings and over-limit output are errors.
- Cache state is per-client memory: renderer restarts
  start cold, and nothing persistent is written. The
  partition key means a cached response is only ever
  served to the same storage partition it was stored
  under, under the same `Vary` snapshot.

## Wiring

M3-62 (`crates/spiral-network/src/compression.rs`,
`crates/spiral-network/src/http_cache.rs`, client wiring
in `crates/spiral-network/src/lib.rs`); behavioural proof
in `crates/spiral-network/tests/compression_and_cache.rs`.
Leftovers: M3-123 (persistent disk tier), M3-124
(redirect/HEAD/range cache completeness), M3-125 (shell
reload revalidation), M3-126 (downloads out of the
decompressed cap).
