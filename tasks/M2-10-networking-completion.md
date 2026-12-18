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

### Review fix round (PR #56, `.agent/fix.md`)

Cross-vendor review (REQUEST CHANGES) found one blocking defect:
egress confinement was bypassed by IPv4-mapped IPv6 literals, and
the URL-time literal-IP check was dead for every IPv6 literal
because the bracketed serialised host never parsed as an IP.
Fixed inside `owns:` only, with colocated regression tests:

- **`crates/spiral-net/src/egress_policy.rs`**:
  `classify_address` now classifies IPv6 addresses embedding an
  IPv4 address by that embedded IPv4 — IPv4-mapped
  (`::ffff:0:0/96`), deprecated IPv4-compatible (`::/96`, excluding
  `::`/`::1`), 6to4 (`2002::/16`), Teredo (`2001:0000::/32`, server
  address) and the NAT64 well-known prefix (`64:ff9b::/96`) — via a
  shared `classify_ipv4` helper; the NAT64 local-use prefix
  (`64:ff9b:1::/48`) is `Private`-class. So
  `::ffff:127.0.0.1` is `Loopback` and
  `::ffff:169.254.169.254` is `LinkLocal`, never `Public`.
  `check_url` now takes the host from the parsed `Host` (unbracketed)
  instead of the bracketed serialisation, and `check_host` /
  `is_loopback_host_name` strip one bracket pair defensively;
  `is_loopback_host_name` classifies via `classify_address` so
  mapped loopback names are recognised. New tests:
  `classify_ipv4_embedded_ipv6_forms` and
  `confined_refuses_ipv4_mapped_ipv6_literals`
  (`check_url`/`check_host`/`check_addresses` refuse
  `[::ffff:127.0.0.1]` and `[::ffff:169.254.169.254]`; public
  mapped stays allowed).
- **`crates/spiral-network/src/websocket.rs`** (review suggestion):
  `Sec-WebSocket-Accept` is now compared case-sensitively (base64
  is case-sensitive, RFC 6455 §4.1); only the `Upgrade`/`Connection`
  token checks remain case-insensitive. New test
  `handshake_rejects_case_mismatched_accept`.

Commands run (exact) and outcomes:

- `bash scripts/doctor.sh` — healthy (all checks `ok`).
- `cargo test -p spiral-net -p spiral-network` — **all passed**:
  spiral-net 22 lib + 5 surface; spiral-network 53 lib + cookies
  5 + egress 6 + filter 10 + http_client 13 + redirects_pooling 13
  + tls_client 4 + websocket_client 3.
- `cargo deny check` — **passed** (exit 0; `advisories ok, bans ok,
  licenses ok, sources ok`; captured via `.agent/run-deny.mjs`
  because the direct run's output was truncated by the harness).
- `test -f crates/spiral-net/src/egress_policy.rs && test -z "$(grep -L ADR-0009 crates/spiral-net/src/egress_policy.rs)"`
  — passed (exit 0, no output).
- `just check` — first attempt stopped at `cargo fmt --check`
  (exit 1, one over-wrapped condition); ran
  `cargo fmt -p spiral-net -p spiral-network`, then re-ran
  `just check` — **exit 0, all green** (fmt, clippy, full workspace
  tests, build, orphan-exports + tool-coverage + doc-drift audits;
  captured via `.agent/run-check.mjs`).

### Review fix round 2 (PR #56, `.agent/fix.md`)

Cross-vendor review round 2 (REQUEST CHANGES) confirmed the
round-1 egress fix and found one remaining blocking defect: the
comment claiming no `aws-lc-rs` build was false because
`tokio-rustls`'s default features enabled `aws_lc_rs`, re-enabling
`rustls/aws-lc-rs` despite the explicit `ring` pin on `rustls`
itself. Fixed inside `owns:` only (`Cargo.toml`/`Cargo.lock`),
with no drive-by changes to the review's non-blocking notes:

- **`Cargo.toml`**: `tokio-rustls` is now pinned the same way as
  `rustls` —
  `tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "logging", "tls12"] }` —
  so the documented "no aws-lc-rs build" state is now true.
- **`Cargo.lock`** (refreshed by Cargo): `aws-lc-rs 1.20.0` and
  `aws-lc-sys 0.48.0` are gone, along with their now-orphaned
  `cmake`, `dunce` and `jobserver` entries; `rustls` and
  `rustls-webpki` no longer list `aws-lc-rs` as a dependency.

Commands run (exact) and outcomes:

- `bash scripts/doctor.sh` — healthy (all checks `ok`).
- `cargo tree -e features -i tokio-rustls --locked` (before the
  fix) — showed `tokio-rustls feature "aws_lc_rs"` via
  `"default"` from `spiral-net`, confirming the finding.
- `cargo tree -i aws-lc-sys` — `error: package ID specification
  aws-lc-sys did not match any packages` (absent from the tree;
  also refreshed `Cargo.lock`).
- `cargo tree -e features -i tokio-rustls --locked` (after) —
  only `logging`, `ring` and `tls12` features remain, all via
  `spiral-net`. `cargo tree -e features -i rustls --locked` —
  `ring`/`logging`/`std`/`tls12` only, no `aws-lc-rs` feature.
  `cargo tree -i aws-lc-sys --locked` — same "did not match any
  packages" error.
- `cargo test -p spiral-net -p spiral-network` — **all passed**:
  spiral-net 22 lib + 5 surface tests; spiral-network 53 lib +
  cookies_client 5 + egress_client 6 + filter_hook 10 +
  http_client 13 + redirects_pooling 13 + tls_client 4 +
  websocket_client 3.
- `cargo deny check` — **passed**: `advisories ok, bans ok,
  licenses ok, sources ok` (duplicate-entry warnings for
  pre-existing crates unchanged).
- `test -f crates/spiral-net/src/egress_policy.rs && test -z "$(grep -L ADR-0009 crates/spiral-net/src/egress_policy.rs)"`
  — passed (exit 0, no output).
- `node .agent/run-check.mjs just check` — wrapper spawns
  `just check` (captured because the direct output is truncated
  by the harness) — **exit 0, all green** (fmt, clippy, full
  workspace tests, build, orphan-exports + tool-coverage +
  doc-drift audits). The wrapper and its log under `.agent/`
  were deleted before hand-in.
