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

Fix round (PR #211 cross-vendor review, REQUEST CHANGES;
all six blocking items plus the two cheap suggestions):

- **Vary on wire headers** (`lib.rs`): the cache snapshot
  in both request loops now carries the effective
  `User-Agent` (the client's, unless the caller supplied
  one) and `Referer` (`prepared.referer`, unless the
  caller supplied one) via `cache_snapshot_wire_headers`,
  so `Vary: Referer`/`Vary: User-Agent` select on the
  values actually sent instead of empty strings.
- **304 live headers** (`lib.rs`, `http_cache.rs`): a
  revalidation's own `Set-Cookie`/`Strict-Transport-Security`
  now reach `store_cookies`/`record_hsts_for_hop` (the
  merged entry's stored `Set-Cookie` is not replayed). The
  §4.3.4 merge is split into `merge_after_304` (pure;
  re-keys on the merged `Vary` valued from the conditional
  request) and `commit_after_304` (installs it, or evicts
  on `no-store`/`Vary: *`/`Vary: Cookie`); both loops
  commit only after the CORS actual-response and COEP
  checks accept the hop, so a refused revalidation leaves
  the stored entry untouched.
- **No cache poisoning** (`lib.rs` buffered path): the
  wire body is decoded before storing; a decode failure
  returns the error without storing, so a healed origin is
  reached again on the next GET.
- **Trailing garbage** (`compression.rs`): buffered
  decode now requires exact consumption on every format —
  deflate via the bufread decoder's `total_in` (its
  `read` decoder's `BufReader` gulps trailing bytes, so an
  underlying-cursor position check cannot detect them;
  verified by probe), Brotli via a one-byte-at-a-time
  reader whose pulled count must equal the wire length
  (Brotli exposes no consumed count; the cost is one
  `read` call per wire byte on the buffered Brotli path),
  gzip via cursor position (garbage already errors), zstd
  via its own frame error. The streaming feed is capped
  at one byte per read when the outermost stage is
  deflate/Brotli, so their trailing bytes stay pending
  for the existing pending check instead of being gulped.
- **CORS gate on fresh hits** (`lib.rs`, both loops): a
  fresh cache serve still runs `maybe_cors_preflight`
  (OPTIONS only, or the preflight cache); a refused
  preflight fails the fetch instead of serving the entry.
- **`parse_http_date` panic** (`http_cache.rs`):
  `month_number` matches on `lower.get(..3)` instead of
  slicing, so non-ASCII months reject as `None`.
  Suggestions also taken: `remove_key` drops the key from
  the LRU list, and the integration-test header now cites
  ADR 0052. The review's PR-size note stands from the
  original PR; a fix round lands on this branch and does
  not restructure it.
- **Tests**: +2 colocated compression (buffered and
  streaming trailing garbage, all four formats), +1
  colocated cache (304 merge re-keying, deferred commit,
  `Vary: *` eviction; non-ASCII dates folded into the
  existing date test), +8 integration (`vary_referer`
  buffered and streaming, `vary_user_agent`,
  `revalidation_304_set_cookie` buffered and streaming,
  `decode_failure_does_not_poison_the_cache`,
  `fresh_cache_hit_still_runs_the_cors_preflight_gate`,
  `fresh_cache_hit_serves_after_a_granted_preflight`).

Fix-round verification (exact commands):

- `cargo test -p spiral-network --test compression_and_cache`
  — **27 passed, 0 failed** (19 pre-existing + 8 new;
  accept command 1).
- `cargo test -p spiral-network --lib` — **152 passed,
  0 failed** (149 pre-existing + 3 new colocated).
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings`,
  full test suite, build, both audits; accept command 2).

Fix round 2 (PR #211 cross-vendor review, REQUEST CHANGES;
all four blocking items plus the four cheap suggestions):

- **Standalone 304 never stored** (`http_cache.rs`):
  `response_storable` refuses status 304 outright (like
  206), so a 304 received with no stale entry to fold into
  cannot be stored on either path — the buffered
  `cache.store` and the streaming `PendingStore` gate both
  consult it. A conditional GET against an empty cache now
  leaves the following plain GET to reach the server.
- **Invalid `Expires` is already expired**
  (`http_cache.rs`): `freshness` distinguishes a missing
  `Expires` from a present-but-unparseable one; the latter
  yields lifetime 0 with no Last-Modified heuristic
  fall-through (RFC 9111 §5.3), and `has_explicit_freshness`
  counts only a parseable date. Every lifetime is now
  clamped to `MAX_FRESHNESS`, `Expires` included.
- **Streaming chain trailing garbage** (`compression.rs`):
  every Brotli/deflate stage's input — not only the stage
  adjacent to the feed — is capped at one byte per read
  through a shared handle, and the returned decoder is a
  `VerifyingReader` that, once the feed is complete,
  probes each such stage's input for leftover bytes and
  errors with `trailing bytes after compressed stream
  end` (an early end-of-stream before feed EOF reads as
  `WouldBlock` so the caller feeds more wire first). The
  reviewer shape `gzip(brotli(plaintext) || garbage)` now
  fails streaming exactly as buffered; every
  Brotli/deflate streaming stage pays the one-byte read
  cost the buffered Brotli path already paid.
- **Manual-mode redirects fetched live** (`http_cache.rs`):
  `response_storable` refuses redirect statuses carrying
  a `Location` (301/302/303/307/308), covering both the
  buffered store and the streaming tee, so redirect hops
  are fetched live in manual mode too — ADR 0052 decision
  5 and M3-124 now match the code again, with no record
  edits needed; caching redirect hops stays M3-124's work.
  A redirect status without a `Location` still stores.
- **Suggestions taken** (`http_cache.rs`, `lib.rs`):
  `max-stale=<unparseable>` is ignored instead of reading
  as unbounded; a 304 omitting `Date`/`Age` drops the
  stale copies in the merge so freshness renews from
  receipt time instead of the old apparent age; cache
  serves strip `Set-Cookie` from the caller-visible
  headers (it was applied at store time; the 304's own
  live `Set-Cookie` still reaches the jar).
- **Tests**: +1 colocated cache (304 merge without a
  `Date` renews from receipt), storable/invalid-Expires/
  clamp/max-stale cases folded into the existing colocated
  tests, +2 colocated compression (buffered and streaming
  chain trailing garbage, inner Brotli and inner deflate),
  +7 integration (`standalone_304_..._buffered`,
  `standalone_304_..._streaming`,
  `invalid_expires_is_already_expired_despite_last_modified`,
  `chains_reject_garbage_inside_the_outer_encoding_on_both_paths`,
  `manual_mode_redirects_are_fetched_live_buffered`,
  `manual_mode_redirects_are_fetched_live_streaming`,
  `cache_serves_strip_set_cookie`).

Fix-round-2 verification (exact commands):

- `cargo test -p spiral-network --lib` — **155 passed,
  0 failed** (152 pre-existing + 3 new colocated).
- `cargo test -p spiral-network --test compression_and_cache`
  — **34 passed, 0 failed** (27 pre-existing + 7 new;
  accept command 1; re-run after formatting, same result).
- `cargo fmt --all` then `just check` — **ALL GREEN**
  (fmt, clippy `-D warnings`, full test suite, build,
  orphan-exports 117 symbols wired, doc-drift 0 findings;
  accept command 2).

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

