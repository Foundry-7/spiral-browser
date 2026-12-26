---
id: M3-47
title: CORS/HSTS wire polish — preflight cache, actual-request Origin, wss STS recording
status: done
branch: task/M3-47
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-07
owns:
  - crates/spiral-network/
  - tasks/M3-47-cors-wire-polish.md
accept:
  - "cargo test -p spiral-network --test cors_preflight"
  - "just check"
---

# M3-47 — CORS/HSTS wire polish

Leftovers from M3-07 (ADR 0043), deliberately not in that
task's headline scope:

1. **Preflight response caching.** M3-07 ships automatic
   preflight on every non-simple cross-origin fetch under a
   document context, with no `Access-Control-Max-Age` cache.
   Cache successful preflights per (origin, URL, credentials,
   method, headers) for the server-advertised max-age (capped
   per Fetch §3.2.5), so repeat fetches do not re-preflight.
2. **Actual-request `Origin` header.** Preflights carry
   `Origin`; the actual cross-origin request under a document
   context does not yet. Add it per Fetch (CORS-mode and POST
   requests), keeping navigations and no-context fetches
   unchanged.
3. **Recording HSTS from `wss` handshakes.** `ws:` upgrades
   under a stored policy (M3-07), but a
   `Strict-Transport-Security` header on the wss handshake
   response is not recorded: `websocket::perform_handshake`
   does not surface response headers to the client. Surface
   them and record like the https path.
4. **TLS-failure fallback across addresses.** `dial_any` and
   the WebSocket dial try TLS/handshake only on the TCP race
   winner; before racing, a TLS failure on one address fell
   through to the next. One broken node or IPv6 middlebox
   can now fail a request another address would have served
   (critical-review round 2 suggestion).
5. **Actual-response CORS check.** A preflighted request's
   actual response is not checked for
   `Access-Control-Allow-Origin`; it should be, before page
   script (`fetch`, M3-45) consumes responses
   (critical-review round 2 suggestion).
6. **Notes from the review of PR #153.** A preflight that follows a
   cross-origin redirect should send `Origin: null`. A form sent while
   an explicit top site is set is judged against that site, not the
   submitting page (`Client::prepare`; the browser never sets one).
   Whether public-suffix matching works for punycode names is untested.

## Integration sketch

Renderer fetch → `spiral_network::Client` request engines
(M3-07 CORS gate, ADR 0043) → preflight cache lookup /
actual hop / `connect_websocket`. Boundary: the client's
per-hop CORS and HSTS surfaces, judged by the existing
`policy` predicates against the installed `SecurityContext`;
no new process boundary, no caller-supplied policy data.

## Reachability

Renderer `Client` (M3-07 CORS gate in the request engines,
ADR 0043) — same call path, no new wiring. Both engines
(`request_inner`, `get_streaming_inner_kind`) and
`connect_websocket` carry the new surfaces per hop; the
browser binary reaches them unchanged through its existing
client calls.

## Result

All six items landed in `crates/spiral-network/`:

1. **Preflight response caching.** Successful preflights are
   cached in `SecurityState` keyed by (origin, URL,
   credentials, method, caller headers), expiring after the
   response's `Access-Control-Max-Age` via the new
   `policy::cors_preflight_cache_duration` (default 5 s when
   absent/unparseable, capped at the Fetch 7200 s cap). The
   cache is bounded (256 live entries, earliest-expiring
   evicted, expired pruned on consult) so a hostile server
   cannot grow it without bound. A hit skips the wire
   preflight and still counts as gated for the
   actual-response check.
2. **Actual-request `Origin`.** Both engines send `Origin`
   on actual requests under a document context for
   CORS-mode requests (`fetch_kind == Connect`, the
   `fetch()`/XHR model in this client; every other kind is a
   no-cors embed) and for non-GET/HEAD requests — form POSTs
   included, as browsers send. Navigations and no-context
   fetches send none (pinned by test). The WebSocket
   handshake likewise carries the document's `Origin` under
   a (non-navigation) document context.
3. **HSTS from `wss`.** `websocket::perform_handshake` now
   collects the 101 response headers onto the socket
   (`WebSocket::handshake_headers`), and `websocket_over`
   records them through `Client::record_hsts`, which now
   accepts `wss` as well as `https` (both direct and
   connector routes, since both funnel through
   `websocket_over`).
4. **TLS-failure fallback across addresses.** `dial_any`
   and the direct WebSocket dial now fall through to each
   remaining address (one TCP connect plus TLS/handshake
   attempt each) when the race winner's TLS/handshake fails;
   the first failure is surfaced only when every address
   fails. The brokered-connector route returns a single
   stream by design (the broker owns address choice), so no
   client-side address list exists there to fall through.
5. **Actual-response CORS check.** The new
   `policy::check_cors_actual_response` (exact-origin or
   non-credentialed `*`, plus the credentials grant when
   credentialed) runs per hop, before `Set-Cookie` storage,
   on final responses of preflighted or CORS-mode requests;
   a chain gated at any hop stays gated after redirects.
   Followed redirect responses are checked at their final
   hop instead (browsers follow cross-origin redirects whose
   302 carries no grant). No-cors embeds (script/style/image
   kinds) and form navigations stay exempt.
6. **Review notes.** (a) After a cross-origin redirect the
   effective origin is the literal `null`: later preflights,
   actual `Origin` headers and actual-response grants all
   use it (307 replay test pins the wire `Origin: null` on
   both). (b) `Client::prepare` now judges a form submission
   against the submitting page even when an explicit top
   site is installed (regression test in `cookies_client`:
   a Strict cookie rides the follow-up form POST that the
   explicit-site reading would have withheld). (c) PSL
   punycode coverage added in `psl.rs`: encoded hosts
   (`www.xn--bcher-kva.de`), a Unicode URL's site reduction,
   and a punycode suffix (`.xn--p1ai`) all match correctly —
   asked-for test evidence; no behaviour change was needed.

Existing `cors_preflight.rs` fixtures that returned actual
responses without `Access-Control-Allow-Origin` now grant it
(the responses the new check refuses), including `null` for
the post-redirect final hop.

Commands run (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-network --lib` — 123 passed
  (new `policy` unit tests for the max-age parse and the
  actual-response verdict; `websocket` handshake-headers
  test; `psl` punycode test).
- `cargo test -p spiral-network --test cors_preflight` —
  19 passed: the 12 pre-existing cases (fixtures updated)
  plus cache hit, cache URL-miss, zero max-age, actual-refusal
  (preflighted and simple), Origin-by-context/method, and
  the post-redirect `null` preflight.
- `cargo test -p spiral-network` — every suite green,
  including new `cookies_client` form/top-site test and
  `tls_client` tests: https and wss TLS-failure fallback to
  the second address, and wss STS recorded as an HSTS
  upgrade for the host.
- `just check` — ALL GREEN (fmt, clippy, workspace tests,
  build, orphan-exports and doc-drift audits).

No leftovers: every item above is wired through the
existing renderer `Client` call paths.

Fix round (runner verification on `b60174f`):

- `just check` failed at the `docs` recipe: `docs/product-feature-map.md:62`
  listed M3-47 as open while the task is `done`. Moved M3-47 from the
  row's Open column to its Shipped column (the audit-named doc
  correction AGENTS.md §4 permits in the same PR).
- `bash scripts/doctor.sh` — healthy.
- `bash scripts/audit-doc-drift.sh` — 0 findings after the move
  (was 1: M3-47 listed open but done).
- `cargo test -p spiral-network --test cors_preflight` — 19 passed.
- `just check` — ALL GREEN (fmt, clippy, workspace tests, build,
  orphan-exports, tool-coverage and doc-drift audits).
