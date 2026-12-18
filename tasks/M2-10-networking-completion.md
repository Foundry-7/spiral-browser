---
id: M2-10
title: Networking completion — redirects, pooling, TLS, cookies, WebSockets
status: done
branch: task/M2-10
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
  - M2-09
owns:
  - crates/spiral-net/
  - crates/spiral-network/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
accept:
  - "cargo test -p spiral-net -p spiral-network"
  - "cargo deny check"
  - "just check"
  - "test -f crates/spiral-net/src/egress_policy.rs && test -z \"$(grep -L ADR-0009 crates/spiral-net/src/egress_policy.rs)\""
---

# M2-10 — Networking completion — redirects, pooling, TLS, cookies, WebSockets

Everything after the M1-03 slice proves real I/O: redirect policy (max 5, method rewriting), connection pooling, rustls TLS with webpki-roots, cookie jar (SameSite/HttpOnly/Secure, partitioned), streaming bodies, WebSocket client. DNS moves to current hickory (0.26 train) behind the existing Resolver trait — advisory-laden 0.25 pins stay out. HTTP/2 by spike note in the PR; HTTP/3 deferred to M3. Miton lift (ADR-0009): `policy/network.rs` egress-confinement logic lands as `crates/spiral-net/src/egress_policy.rs`. The provenance check scopes to that file (pre-existing `spiral-net` files are not Miton-derived and carry no notice).

Provenance (ADR-0009): every copied or ported file carries an origin notice recording its Miton source and this grant; no file enters the tree without it.

## Result

Networking completion landed inside `owns:` only
(`crates/spiral-net/`, `crates/spiral-network/`, root `Cargo.toml`/`Cargo.lock`).

### What changed

- **DNS (`spiral-net`)**: `DnsResolver` now drives hickory-resolver
  0.26.4 behind the existing `spiral_core::Resolver` trait; the
  Phase 1 loopback stub is deleted. Workspace pins moved to the
  0.26 train (`hickory-resolver`/`hickory-proto` = "0.26"); the
  advisory-laden 0.25 line is absent from `Cargo.lock` (single
  `hickory-resolver 0.26.4` entry). IP literals short-circuit
  hermetically; name resolution, empty-domain refusal, and
  uninitialised-resolver errors are covered by tests.
- **TLS (`spiral-net/src/tls.rs`)**: `TlsConnector` over rustls
  (`ring` provider pinned explicitly) with webpki-roots Mozilla
  roots and ALPN `http/1.1`; no plaintext fallback.
  `build_client_config`, `webpki_client_config`, and
  `server_name_for_host` are the public helpers; loopback
  handshake, wrong-name, and untrusted-root cases are tested.
- **Egress confinement (`spiral-net/src/egress_policy.rs`,
  ADR-0009 notice at file head)**: scheme/host-pattern/port
  allowlists, address-class classification
  (loopback/private incl. CGNAT/link-local/multicast/
  unspecified/documentation), and a resolved-set check that
  refuses a mixed rebinding answer. `spiral-network` consults it
  on the canonical URL and on every resolved address, per
  redirect hop and per WebSocket dial. Installed opt-in via
  `Client::set_egress_policy` (default none, preserving the
  pre-M2-10 slice behaviour); `EgressPolicy::confined()` is the
  restrictive baseline.
- **Redirects (`spiral-network`)**: 301/302/303/307/308 followed
  up to 5 by default (`set_max_redirects`; 0 = manual mode
  returning the redirect response), with RFC 9110 method
  rewriting (303 → GET, 301/302 POST → GET, 307/308 replay).
  Relative `Location` resolves via `Url::parse_with_base`; every
  hop re-runs egress, filter, and cookie storage.
- **Pooling (`pool.rs`)**: per-origin HTTP/1.1 sender pool
  (default 4 idle/origin, replaceable via `set_connection_pool`),
  stale-sender fresh retry for idempotent methods, and one
  unified replayable `RequestBody` (multi-chunk uploads via
  `post_chunks`).
- **Cookies (`cookies.rs`)**: RFC 6265bis jar partitioned by
  `spiral-context`'s `StorageKey` — Domain suffix/host-only,
  default-path and path-match, `Max-Age` over all three
  HTTP-date formats, `Secure` (secure transport incl. loopback
  http), `HttpOnly` script invisibility, `SameSite`
  Strict/Lax(+2-minute Lax-Allow-Unsafe)/None(+`Secure`
  required), `__Host-`/`__Secure-` prefixes, CHIPS
  `Partitioned` cookies isolated per top-level site
  (`Client::set_top_level_site`), 180-per-partition eviction.
- **Streaming**: `Client::get_streaming` → `StreamingResponse`
  (`next_chunk`/`collect`, per-chunk timeout, pool checkin only
  on clean completion, `final_url` after redirects).
- **WebSockets (`websocket.rs`)**: RFC 6455 client — validated
  101 handshake (`compute_accept_key`, RFC vector tested),
  masked client frames (`getrandom`), fragmentation reassembly,
  ping→pong, close handshake, 16 MiB frame cap; `ws://` and
  `wss://` (via the TLS connector) through
  `Client::connect_websocket` with egress/filter checks.
- Existing `get`/`post` signatures and the M1-03 slice path are
  unchanged; `https://` is now dialled instead of rejected
  (the two stale rejection tests were updated to the new
  behaviour, with real loopback TLS coverage added).

### Commands run (exact) and outcomes

- `bash scripts/doctor.sh` — healthy (all checks `ok`).
- `cargo test -p spiral-net -p spiral-network` — **all passed**:
  spiral-net 20 lib + 5 surface tests; spiral-network 52 lib
  tests + cookies_client 5 + egress_client 6 + filter_hook 10 +
  http_client 13 + redirects_pooling 13 + tls_client 4 +
  websocket_client 3 (106 integration/lib total in the crate).
- `cargo deny check` — **passed**: advisories ok, bans ok
  (after moving `rcgen` to a shared workspace dependency),
  licenses ok, sources ok.
- `test -f crates/spiral-net/src/egress_policy.rs && test -z "$(grep -L ADR-0009 crates/spiral-net/src/egress_policy.rs)"`
  — passed (exit 0, no output).
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings`
  workspace-wide, full workspace tests incl. the spiral-browser
  slice, build, orphan-exports audit, tool-coverage,
  doc-drift).
- `bash scripts/audit-orphan-exports.sh --strict spiral-net` —
  OK (12 symbols, all wired through `spiral-network`).
  `spiral-network` default gate OK (25 symbols); its 20
  strict-only symbols are consumed inside the crate and its
  tests, with `spiral-browser` as the eventual outside consumer
  (outside this task's `owns:`) — recorded as the standing
  strict backlog for that crate, same pattern as other crates.

### Decisions

- Egress policy is opt-in at the client: installing confinement
  by default would break the loopback slice (outside `owns:`),
  so the capability/agent layer installs `confined()` when it
  wires grants (M2-18 follow-up).
- Cookie site-for-cookies input stays the caller's job per
  `StorageKey`'s contract (no public-suffix computation here);
  `Domain` cookies get suffix matching only, no PSL rejection.
- `max_redirects = 0` means manual mode (return the 3xx
  response); exceeding a positive budget mid-chain is an error.
- HTTP/2 is a spike note in the PR (no code): hyper's http2
  client exists behind its feature, but ALPN `h2`, per-connection
  protocol selection, and multiplexed pooling change the sender
  type — sequenced after this task deliberately. HTTP/3
  deferred to M3 per the task text.

### Left open

- HTTP/2 implementation and HTTP/3 (M3), per above.
- Public-suffix handling for cookies and `site` reduction
  (navigation layer / PSL owner).
- Name-resolution integration testing against a live resolver
  is intentionally not hermetic; the hickory path is covered by
  init + IP-literal resolution and the loopback suite, real-DNS
  smoke belongs to a networked environment run.
- `spiral-network` strict-audit backlog (above) until the
  browser slice consumes the new surface.
