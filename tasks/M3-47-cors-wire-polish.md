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
6. **Notes from the review of PR #153.** A preflight that
   follows a redirect which taints the request origin under
   Fetch's redirect-taint rule should send `Origin: null`. A form sent while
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

Split by surface (PR #194 review round, verified against the
binary's callers):

- **Reachable today:** the actual-request `Origin` on agent
  form POSTs (`agent_submit_post` → `submit_post_core`:
  `Form` kind under a non-navigation document context),
  including its referrer-policy and redirect-taint behaviour;
  the HTTP(S) TLS-failure dial fallback (`dial_any` on the
  direct route); the form top-site judging in
  `Client::prepare`; and the PSL site reduction behind them.
  Window form POSTs run under a navigation context
  (`window_submit_post_core`, `is_navigation = true`) and
  send no `Origin`, unchanged.
- **Not reachable from the binary today:** the preflight
  cache, CORS-mode `Origin`, the actual-response CORS check
  (redirect responses included), and the WebSocket surfaces
  (`connect_websocket`'s `Origin` and `wss` STS recording,
  the WebSocket dial fallback). No production path sets
  `CspFetchKind::Connect` (document contexts default to
  `ScriptElem`; the overrides are `StyleElem` and `Img`),
  the binary has no `connect_websocket` caller (only tests
  call it), and the only production POSTs are `Form` or
  navigation contexts, which are never preflighted. These
  surfaces are exercised by the `spiral-network` integration
  tests under an installed `Connect` context.
- **Leftover:** Left open → M3-90 (page fetch/WebSocket
  wiring in the renderer, with a binary caller for
  `connect_websocket`): the task file exists on `main`
  (orchestrator glue, merged separately), so it is not
  proposed or created here.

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
   included, as browsers send. For non-CORS requests the
   value follows Fetch §3.2's referrer-policy switch
   (`policy::origin_header_value`): `no-referrer` sends
   `null`, `same-origin` sends `null` cross-origin, and the
   strict-* policies send `null` on an https→http downgrade;
   CORS-mode requests send the real origin regardless.
   Navigations and no-context fetches send none (pinned by
   test). The WebSocket handshake likewise carries the
   document's `Origin` under a (non-navigation) document
   context — a surface with no binary caller today (see
   Reachability).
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
   on every response of preflighted or CORS-mode requests —
   redirect responses included, checked at the hop that
   produced them before they are followed (Fetch "HTTP
   fetch" runs the CORS check before redirect handling), so
   an ungranted redirect refuses the fetch instead of being
   followed. A chain gated at any hop stays gated after
   redirects. No-cors embeds (script/style/image kinds) and
   form navigations stay exempt.
6. **Review notes.** (a) When a redirect taints the request
   origin under Fetch's redirect-taint rule — the hop
   crosses origin *and* the redirecting URL is already
   cross-origin with the document origin — the effective
   origin is the literal `null`: later preflights, actual
   `Origin` headers and actual-response grants all use it
   (the pre-existing    `null` test pins the wire `Origin: null`
   on both for a chain that starts cross-origin). A first
   redirect from the document's own origin keeps the real
   origin (A→B tests, GET and 307 PUT). (b) `Client::prepare` now judges a form submission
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
the post-redirect final hop and the document origin on the
redirect responses that precede it (themselves now checked).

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

Leftover: Left open → M3-90 (page fetch/WebSocket wiring in
the renderer, with a binary caller for `connect_websocket`,
which would make the preflight cache, CORS-mode `Origin`, the
actual-response check and the WebSocket `Origin`/STS surfaces
reachable — see Reachability). The task file exists on
`main` (orchestrator glue, merged separately). No other
leftovers.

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

Fix round (PR #194 review, REQUEST CHANGES on `df9d9367`):

All four blocking items fixed; the Fetch behaviour was
confirmed against the Fetch standard's text (§3.2 "append a
request `Origin` header", the redirect-taint computation,
and "HTTP fetch" running the CORS check before redirect
handling) before implementing.

1. **Referrer policy on `Origin`.** New
   `policy::origin_header_value` implements the §3.2 switch
   (CORS-mode unchanged; non-CORS POSTs: `no-referrer` →
   `null`, `same-origin` → `null` cross-origin, the
   strict-* trio → `null` on https→non-https, other policies
   unchanged — including `origin`, which Fetch does not
   list) and `cors_hop_context` precomputes it per hop.
   Integration test: a `no-referrer` (and `same-origin`)
   form POST sends `Origin: null` and no `Referer`.
2. **Redirect taint.** `redirect_taints_origin` taints only
   when the hop crosses origin *and* the redirecting URL is
   already cross-origin with the document origin, in both
   engines. New A→B tests (GET and 307 PUT, each redirecting
   from the document origin A directly to B) expect
   `Origin: A` at B; the existing chain-starting-cross-origin
   `Origin: null` test remains.
3. **CORS check on redirects.** Both engines now run the
   actual-response check on every gated/CORS-mode response,
   followed redirects included, ahead of `Set-Cookie`
   storage. The two existing redirect fixtures now grant the
   document origin on their 302/307; the new refusal test
   pins the rest: an ungranted preflighted 307 fails the
   fetch, is not followed (nothing arrives at the target),
   and its cookie is not stored.
4. **Reachability/Result truthfulness.** Reachability now
   splits reachable surfaces (agent form POST `Origin`,
   HTTP(S) dial fallback, form top-site, PSL) from the
   surfaces no binary path reaches today (preflight cache,
   CORS-mode `Origin`, actual-response check, WebSocket
   `Origin`/STS and dial fallback — no `Connect` context
   and no `connect_websocket` caller in production), items
   2/5/6 and the closing leftover paragraph are corrected
   to match, and the wiring work is ticketed as the
   proposed M3-86 (see the leftover paragraph above for why
   the task file itself is the orchestrator's to create;
   superseded this round by the merged M3-90 — see below).

Commands run this round (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-network --lib` — 124 passed
  (including the new `origin_header_value` unit matrix).
- `cargo test -p spiral-network --test cors_preflight` —
  first run after the engine changes: 17 passed, the two
  redirect fixtures failing exactly where the new redirect
  check refuses them; after granting those fixtures and
  adding the four review tests: 23 passed.
- `cargo test -p spiral-network` — every suite green.
- `cargo fmt -p spiral-network` — clean (no output).
- `bash scripts/audit-doc-drift.sh` — 0 findings.
- `just check` — ALL GREEN (fmt, clippy, workspace tests,
  build, orphan-exports, tool-coverage and doc-drift audits).

Fix round (PR #194 review, REQUEST CHANGES by foundryseven on
`b918ca04`):

All four remaining items fixed, inside the task's `owns:`:

1. **Zero max-age cache store.** `store_preflight_cache` in
   `crates/spiral-network/src/lib.rs` now returns early on a
   zero duration, so a preflight advertising
   `Access-Control-Max-Age: 0` neither evicts a live grant for
   the same key nor inserts an already-expired entry. Unit
   test `zero_max_age_cache_store_neither_evicts_nor_inserts`:
   a live 600 s grant survives a zero-duration store for the
   same key, and a zero store into an empty cache stores
   nothing.
2. **All-digit overflow saturates to the cap.**
   `policy::cors_preflight_cache_duration` now falls back to
   the 7200 s Fetch cap when an all-digits value overflows
   `u64` (the 5 s default is only for absent/unparseable
   values). Unit assertion in
   `cors_preflight_cache_duration_defaults_and_caps`:
   `"99999999999999999999"` gives 7200 s.
3. **Cache-key dimensions integrated.** Three new tests in
   `crates/spiral-network/tests/cors_preflight.rs` pin the
   remaining key dimensions beyond URL (URL-miss already
   covered): differing credentials mode, method, or caller
   headers each miss and re-preflight, while identical keys
   hit — `preflight_cache_misses_when_credentials_mode_differs`
   (uncredentialed grant cached, credentialed fetch
   preflights on its own, each repeat hits),
   `preflight_cache_misses_for_a_different_method` (PUT and
   DELETE each preflight once; repeat DELETE hits), and
   `preflight_cache_misses_for_different_caller_headers`
   (body-bearing PUT naming `content-type` vs bodyless PUT
   naming none).
4. **Leftover wording.** The proposed "(M3-86, ...)" wording
   is replaced throughout: the closing leftover and the
   Reachability `**Leftover:**` bullet now name the merged
   follow-up as "Left open → M3-90"
   (`tasks/M3-90-page-fetch-websocket-wiring.md` on `main`,
   orchestrator glue merged separately); the prior-round
   item 4 note carries a "superseded this round by the merged
   M3-90" pointer so the history stays accurate. The
   A→B redirect test naming is aligned: the task now says
   "A→B tests" and the prior-round note spells out that each
   test redirects from the document origin A directly to B
   (no A→A→B chain exists). No references to M3-86 remain
   outside that historical note.

Commands run this round (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-network --lib -- zero_max_age_cache_store_neither_evicts_nor_inserts cors_preflight_cache_duration_defaults_and_caps`
  — 2 passed.
- `cargo test -p spiral-network --test cors_preflight -- preflight_cache`
  — 4 passed (the new method/headers/credentials miss tests
  plus the existing URL miss).
- `cargo test -p spiral-network --test cors_preflight` —
  26 passed.
- `cargo test -p spiral-network --lib` — 125 passed.
- `cargo fmt --check -p spiral-network` — clean (no output).
- `bash scripts/audit-doc-drift.sh` — 0 findings.
- `just check` — ALL GREEN (fmt, clippy, workspace tests,
  build, orphan-exports, tool-coverage and doc-drift audits).
- `git status --short` / `git diff --stat` — only the three
  `crates/spiral-network/` files and this task file modified;
  no files outside `owns:`.

Fix round (PR #194 review, REQUEST CHANGES by foundryseven on
`742936fd`):

Test-coverage blockers only; no behaviour change. All inside
the task's `owns:` (`crates/spiral-network/`).

1. **WebSocket `Origin` coverage.** New recording server
   (`spawn_recording_ws_server` in `tests/common/mod.rs`,
   storing the upgrade request) drives `connect_websocket`
   under an installed `SecurityContext` in
   `tests/websocket_client.rs`:
   `websocket_under_document_context_sends_serialised_origin`
   (non-navigation document sends `Origin: <serialised
   origin>`, and the echo still works),
   `websocket_under_opaque_document_context_sends_null_origin`
   (opaque `data:` document sends `Origin: null`),
   `websocket_under_navigation_context_sends_no_origin`
   (navigation context sends no `Origin`), and
   `websocket_without_context_sends_no_origin` (no context
   sends no `Origin`). The handshake layer itself is pinned
   by `handshake_sends_origin_when_supplied` in
   `src/websocket.rs` (`perform_handshake` with
   `Some(origin)` emits that exact value). Probe-verified
   this round: forcing the `ws_origin` computation to `None`
   fails the two send cases; guarding the `perform_handshake`
   emission with `false` fails the handshake unit test; both
   probes were reverted before the final runs.
2. **Streaming engine CORS coverage.** Three new cases in
   `tests/cors_preflight.rs` drive `get_streaming` /
   `get_streaming_for_kind` under a `Connect` document
   context: `cors_streaming_sends_actual_origin_and_delivers_granted_body`
   (actual-request `Origin` emission on both entry points, granted
   body delivered), `cors_streaming_refuses_ungranted_response_before_delivery`
   (ungranted cross-origin response fails the call before any
   `StreamingResponse` is handed out), and
   `cors_streaming_redirect_taints_origin_to_null_after_cross_origin_hop`
   (`Origin` becomes `null` after a cross-origin hop from an
   already cross-origin URL). Probe-verified this round:
   dropping the streaming `Origin` header fails all three;
   dropping the streaming actual-response check fails the
   refusal case; dropping the streaming redirect-taint update
   fails the taint case; all probes reverted before the final
   runs.
3. The leftover paragraph is unchanged, per the review (M3-90
   naming already correct; nothing proposed or created here).

Commands run this round (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-network --test websocket_client -- websocket_` — 7 passed.
- `cargo test -p spiral-network --lib -- handshake_sends_origin_when_supplied handshake_surfaces_response_headers` — 2 passed.
- `cargo test -p spiral-network --test cors_preflight -- cors_streaming` — 3 passed.
- The five mutation probes above (streaming `Origin`, streaming
  check, streaming taint, `ws_origin`, handshake emission) —
  each failed the named cases as expected; every probe
  reverted afterwards.
- `cargo test -p spiral-network --test cors_preflight` — 29 passed.
- `cargo test -p spiral-network --test websocket_client` — 7 passed.
- `cargo test -p spiral-network` — every suite green (126 lib
  tests, including the new handshake unit test).
- `cargo fmt -p spiral-network` — applied; `cargo fmt --check
  -p spiral-network` — clean (no output).
- `bash scripts/audit-doc-drift.sh` — 0 findings.
- `just check` — ALL GREEN (fmt, clippy, workspace tests,
  build, orphan-exports, tool-coverage and doc-drift audits;
  first invocation was cut off by the shell timeout mid-suite,
  the rerun with a longer timeout completed green).
- `git status --short` — only the four
  `crates/spiral-network/` files modified (plus this task
  file); no files outside `owns:`.
