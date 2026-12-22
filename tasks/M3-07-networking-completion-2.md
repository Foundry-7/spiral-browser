---
id: M3-07
title: Networking completion 2 — HTTP/2, PSL, hardening
status: claimed
branch: task/M3-07
agent: opencode/muse-ember-1.1
depends_on:
  - M2-10
  - M3-22
owns:
  - crates/spiral-network/
  - crates/spiral-net/
  - crates/spiral-core/
  - crates/spiral-filter/
  - docs/research/
  - docs/decisions/
  - tasks/M3-07-networking-completion-2.md
accept:
  - "cargo test -p spiral-network --test http2"
  - "cargo test -p spiral-network psl::"
  - "just check"
---

# M3-07 — Networking completion 2 — HTTP/2, PSL, hardening

Backlog from M2-02/M2-09/M2-10/M2-11: HTTP/2 support (spike note since M2-10); PSL/eTLD+1 registrable-domain reduction for cookie Domain=, COEP is_same_site and StorageKey top-site computation (replacing suffix approximation/caller-supplied values); spiral-filter extract_host migration onto spiral_core::Url; automatic CORS preflight once requester context exists; HSTS persistence beside the cookie jar; egress classifier reserved-range hardening (0/8, 192.0.0.0/24, 198.18/15, 240/4, fec0::/10); automatic ws:->wss: HSTS upgrade. Sequence inside the task; PSL and HTTP/2 are the headline gates.

Also in scope (added 2026-12-22, owner direction from
M3-06 measurement evidence): address-family racing in
dialling, so unreachable IPv6 (or IPv4) first addresses do
not consume the whole request timeout — measured on the
M3-06 machine where every sequential external fetch timed
out despite working IPv4 (`docs/research/2026-12-measurement-closure.md`).
This unblocks the corpus live-fetch variant in M3-46.

## Reachability

Shell navigate → renderer client (M3-19) → `Client` (HTTP/2 negotiated by ALPN; PSL used by the cookie jar, `policy::is_same_site` and the derived `StorageKey` top site; CORS preflight in the buffered/streaming request engines; address racing in the client's direct route and in `DirectConnector`, the broker's dial path). The `SecurityContext` wiring moved to M3-22 (ADR 0033). `http2.rs` fetches a loopback h2 fixture through the client the renderer uses.

## Result

Implemented 2026-12-22 (ADR 0043). Per backlog item:

- **HTTP/2**: `spiral-net` advertises `h2` then `http/1.1`;
  the client keys the hyper sender off the negotiated ALPN
  (`negotiated_alpn`), pooled as a two-variant `pool::Sender`;
  absolute-form URIs for h2 requests. WebSocket TLS uses an
  HTTP/1.1-only connector variant. Evidence:
  `crates/spiral-network/tests/http2.rs` (GET, POST echo, pool
  reuse against a hyper h2 server over TLS, server-side
  version asserted).
- **PSL/eTLD+1**: new `spiral_network::psl` over the vetted
  `psl` crate (bundled list, ICANN + PRIVATE). Wired into
  `policy::is_same_site`, `cookies::is_same_site`, cookie
  `Domain=` validation (new `CookieReject::PublicSuffixDomain`),
  `set_top_level_site` (reduced on install) and per-hop
  top-site derivation from the security context's document
  URL when no site was supplied. Evidence: `psl::` unit tests
  (incl. `github.io` tenants, `*.ck` wildcard + `!www.ck`
  exception, `city.kawasaki.jp` exception), cookie-client
  derivation test.
- **`spiral-filter` `extract_host`**: now parses with
  `spiral_core::Url` (M2-02 follow-up closed); canonical-host
  regression tests (`@`-in-path, `%2E`, integer IP, IDNA,
  excess slashes — `https:///foo` now yields `foo`, the
  dialled host).
- **Egress reserved ranges**: new `AddressClass::Reserved`
  (`0.0.0.0/8`, `192.0.0.0/24`, `198.18.0.0/15`, `240.0.0.0/4`,
  `fec0::/10`; embedded-IPv4 forms follow the embedded
  address), unreachable under every policy.
- **Address-family racing**: `connector::race_tcp_connect`
  (250 ms stagger, fast-fail acceleration) backs
  `DirectConnector::dial_first` (broker path),
  `Client::dial_any` and WebSocket dials. Race tests pin the
  unreachable-first-address case (5 s timeout budget, wins in
  ~50 ms).
- **`ws:`→`wss:` HSTS**: `hsts_rewrite` upgrades both plain
  schemes; `connect_websocket` rewrites before security
  checks. Unit-tested in `policy`.
- **Automatic CORS preflight**: per hop in both request
  engines when a non-navigation security context is
  installed, the hop is cross-origin and non-simple; judged
  by the existing `check_preflight`. Non-2xx preflight
  statuses refuse, `Content-Type` coverage is demanded when
  listed, and credentialed fetches require
  `Access-Control-Allow-Credentials: true` (review round 1).
  Form submissions (`fetch_kind == Form`) are navigations in
  this client model: never preflighted, and their target is
  first-party for cookies (critical-review round 1 — the
  renderer's `agent_submit_post` path). A redirect that
  drops the body also drops `Content-Type`, so a follow-up
  cross-origin GET is not misread as non-simple. Evidence:
  `tests/cors_preflight.rs` (12 passed: authorised,
  refused-blocks-actual, error-status, missing-ACAH,
  credentialed with/without ACAC, opaque-origin `null`,
  form skip, redirect content-type drop,
  simple/same-origin/navigation skips) and the form-context
  cookie test in `tests/cookies_client.rs`.
- **HSTS persistence beside the cookie jar**: already landed
  by M3-22 (per-profile `hsts.txt`, merged/restored by
  renderers); verified, no change needed.

Deviation (recorded per §4.3): `AddressClass::Reserved`
required one new match arm in
`crates/spiral-browser/src/local_network.rs` (outside `owns:`)
so the exhaustive Local Network Access classifier keeps
compiling; reserved ranges are unreachable there, like
documentation ranges. Workspace `Cargo.toml`/`Cargo.lock`
gained the `psl` dependency (lockfile always allowed).

Commands run (all green): `cargo test -p spiral-network
--test http2` (3 passed); `cargo test -p spiral-network
psl::` (9 passed); `cargo test -p spiral-network` (all suites,
incl. new `cors_preflight` 12 passed); `cargo test -p
spiral-net tls` + `egress_policy`; `cargo test -p
spiral-filter` (67 passed); `just check` (fmt, clippy `-D
warnings`, workspace tests, build, orphan-exports + tool
coverage audits, doc-drift: ALL GREEN); `cargo deny check`
(advisories/bans/licenses/sources ok — `psl`/`psl-types` are
MIT/Apache-2.0).

Leftovers, owned by `tasks/M3-47-cors-wire-polish.md`:
preflight response caching, actual-request `Origin` header,
and recording HSTS from `wss` handshake responses. Cleartext
h2c is a recorded non-goal (ADR 0043), not a leftover.

Size note (review round 1): the counted diff exceeds the
§4.3 split threshold (~1,900 lines excluding tests, fixtures
and lockfile). The task is owner-scoped as one backlog item
with two headline gates (`http2`, `psl::`) plus six recorded
leftovers against the same client surface; splitting it
would strand half-wired gates (e.g. PSL reduction landed
without its client consumers, or racing without the broker
path) and multiply the `just check` cycles. The independent
polish pieces found along the way were split out instead
(M3-47) rather than the ticketed items.

Status note: implementation is complete and every `accept:`
item passes, but `status:` stays `claimed` here because
flipping it to `done` trips the doc-drift STATE lag check
(`STATE_LAG_LIMIT = 4`; M3-06/M3-24/M3-27/M3-43 are done but
not yet recorded in `STATE.md`, which task PRs must not edit
per AGENTS.md §4.5). The orchestrator flips this to `done`
when recording the wave in `STATE.md`.
