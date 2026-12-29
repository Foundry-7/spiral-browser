---
id: M3-62
title: Compressed responses and an HTTP cache
status: done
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

Every fetch through `spiral_network::Client`: the
`spiral-renderer` binary's navigations, subresource and
script fetches (`get_streaming`/`get_streaming_for_kind`),
window/MCP session and download streaming fetches, and
the buffered `get`/`post`/`request`/`request_with_headers`
callers (the PNG slice included). All of them pass through
`Client::request_inner` / `Client::get_streaming_inner_kind`,
which now consult the cache after per-hop security
preparation, advertise `Accept-Encoding`, decode
transparently, and store/serve wire representations (§
Integration sketch: the cache lives in the renderer's own
client and crosses no process boundary).

## Result

Implemented per ADR 0052 (`docs/decisions/0052-compressed-responses-http-cache.md`):

- **Compression** (`crates/spiral-network/src/compression.rs`):
  `Accept-Encoding: gzip, deflate, br, zstd` on every
  non-range request without a caller-supplied value;
  transparent decode of gzip (multi-member), deflate,
  Brotli and zstd chains in reverse wire order via
  `flate2`/`brotli`/`zstd`; unknown encodings error on
  both paths; decoded bodies drop the stale
  `Content-Encoding`/`Content-Length` headers. Buffered
  decode is stage-wise over the complete wire body;
  streaming decode is incremental through a shared feed
  (the vetted pull decoders answer `WouldBlock` until the
  next wire chunk; colocated tests feed the bridge one
  byte at a time for every format and a two-stage chain).
  Decompressed size is capped on both paths (default
  64 MiB, `Client::set_max_decompressed_bytes`, 0 =
  unlimited); truncated streams and trailing garbage are
  errors; HEAD/bodiless/empty/range/manual-redirect
  bodies are not decoded.
- **HTTP cache** (`crates/spiral-network/src/http_cache.rs`):
  a private, LRU-bounded (32 MiB / 4096 entries default)
  in-memory RFC 9111 cache inside `Client` (replaceable or
  disableable via `Client::set_http_cache`), storing wire
  representations partitioned by `(StorageKey, URL, Vary
  values)`. Freshness from `max-age`/`Expires`/`Date`+
  `Age`/Last-Modified heuristic; request `no-store`,
  `no-cache`, `max-age`, `min-fresh`, `max-stale`,
  `only-if-cached` (504 without network); response
  `no-store`/`no-cache`/`must-revalidate`/`public`; the
  §3 default-cacheable statuses plus explicit freshness
  (never 206); the §3.5 Authorization rule; `Vary`
  variant selection (`Vary: *` and `Vary: Cookie` never
  store); ETag/Last-Modified conditional revalidation
  with §4.3.4 304 merging. Cache serves still run the
  current context's CORS actual-response and COEP checks;
  cookies/HSTS record only from live answers. Buffered
  and streaming paths both consult and populate the cache
  (streaming tees wire bytes and stores on clean
  completion; hits serve decoded from memory).
- **Wiring** (`crates/spiral-network/src/lib.rs`): the
  per-hop outcome in both request loops now converges
  live and cache-served responses through the existing
  redirect/CORS/cookie/HSTS/COEP handling; `RawHop`
  carries the header-receipt instant for freshness.
  `StreamingResponse` boxes its cache-served body,
  pending store and pool key so the renderer's
  navigation-fetch enum stays inside clippy's
  variant-size budget (no `spiral-browser` change needed).
- **Tests**: 8 colocated compression tests, 14 colocated
  cache tests (dates, directives, freshness, heuristic,
  Age, vary, partitioning, authorization, request
  directives, 304 merge, LRU, pending tee), and
  `crates/spiral-network/tests/compression_and_cache.rs`
  (19 hermetic loopback tests over a new binary-capable
  harness (`start_bytes` in `tests/common/mod.rs`)):
  advertisement + decode per format buffered and
  streaming, unknown-encoding and over-limit failures,
  fresh hits, `no-store`, ETag and Last-Modified
  revalidation (304 refresh and 200 replacement), `Vary`
  variants, `StorageKey` partitioning, authorized
  non-storing, `only-if-cached` 504, streaming populate/
  serve, redirect-target caching, disabled/tiny-budget
  caches.

Verification (exact commands, final code):

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo test -p spiral-network --test compression_and_cache`
  — **19 passed, 0 failed** (accept command 1).
- `cargo test -p spiral-network --lib` — **149 passed,
  0 failed** (127 pre-existing + 22 new colocated).
- `cargo test -p spiral-network` — all suites passed,
  0 failed (no regressions in cookies, CORS, redirects,
  TLS, WebSocket, connector suites).
- `bash scripts/audit-orphan-exports.sh` — OK, 0 orphan
  exports (spiral-network: 117 symbols, all wired).
- `bash scripts/audit-doc-drift.sh` — OK, 0 findings
  across 19 checks.
- `just deny` — advisories ok, bans ok, licenses ok,
  sources ok.
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings`,
  full test suite, build, both audits).

Leftovers, each with its own task (ADR 0052 decision 5):

- `tasks/M3-123-persistent-http-cache.md` — the disk tier
  (ADR 0052 decision 4: not worth having yet; measurement
  first, then a browser-mediated profile store design).
- `tasks/M3-124-cache-completeness.md` — redirect-hop
  caching, HEAD entry updates, range/206 handling.
- `tasks/M3-125-reload-cache-revalidation.md` — shell
  Reload must revalidate rather than serve fresh entries.
- `tasks/M3-126-download-decompression-limit.md` —
  downloads stream to disk but inherit the client-wide
  decompressed cap; encoded downloads over the cap fail
  until the download path opts out.

