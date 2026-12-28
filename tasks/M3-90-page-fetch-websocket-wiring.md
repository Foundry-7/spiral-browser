---
id: M3-90
title: Wire page fetch()/WebSocket to a Connect context in the renderer
status: done
branch: task/M3-90
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-47
owns:
  - crates/spiral-vortex/
  - crates/spiral-core/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-network/
  - docs/decisions/
  - crates/spiral-browser/tests/page_fetch_connect.rs
  - docs/product-feature-map.md
  - tasks/M3-90-page-fetch-websocket-wiring.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fetch_connect"
  - "cargo test -p spiral-network --test cors_preflight"
  - "just check"
---

# M3-90 — Wire page fetch()/WebSocket to a Connect context in the renderer

Ticketed at the I-9/I-10 closeout from M3-47's Result
(there proposed as "M3-86"; that id was taken by the
renderer-profiling tickets in PR #192, hence M3-90).
M3-47's Reachability records the gap precisely: no
production path sets `CspFetchKind::Connect` (document
contexts default to `ScriptElem`), the binary has no
`connect_websocket` caller (only tests call it), and the
only production POSTs are `Form`/navigation contexts,
which are never preflighted. The preflight cache,
CORS-mode `Origin`, actual-response check and WebSocket
`Origin`/STS surfaces M3-47 built are exercised only
under an installed `Connect` context in
`spiral-network` integration tests.

## Goal

1. Page `fetch()` (and the WebSocket dial path) in the
   renderer runs under a `Connect` security context
   derived from the document, so preflight, CORS-mode
   `Origin`, and actual-response checks apply on the
   production path. Note the JS surface itself does not
   exist yet: Vortex has no page `fetch()` or `WebSocket`
   global (`install_globals` registers neither), so this
   task includes implementing the minimal spec-shaped
   `fetch()`/`WebSocket` script APIs in Vortex on top of
   the existing `connect_websocket`/broker dial paths —
   wiring alone cannot reach Goal 1.
2. `connect_websocket` gains a binary caller through the
   same broker-mediated dialling as every other renderer
   connection (renderer never dials directly).
3. Regression tests drive the windowed path: a
   cross-origin `fetch()` preflights and sends the
   document `Origin`; a WebSocket dial records STS and
   sends `Origin` on the production path.

## Integration sketch

Current architecture (verified): the renderer runs its
own `spiral-network::Client` with a `SecurityContext`
installed at navigation/session bind
(`navigation_security_context`/`document_security_context`
in `spiral-network`, applied via `set_security_context`
in `spiral-renderer.rs`); documents default to
`ScriptElem`. The broker never speaks HTTP — it only
resolves and dials raw TCP (`BrokeredConnector` →
`BrokerClient::connect`) and hands the connected socket
to the renderer, which then runs the full client
(including CORS/preflight/STS policy) over it per hop.

Required design: Vortex `install_globals` gains
`fetch`/`WebSocket` builtins that call into the renderer
session, which executes them through its existing
client under a `Connect` context installed alongside
the document context. The context is derived
renderer-side from the document URL and the response
headers/meta policies the renderer itself received
(the browser records URLs and spawn/target/initiator
state for dial confinement; it never sees response
headers). Per hop, in order: preflight (its own broker
dial, cache-checked) → actual request with CORS-mode
`Origin` (broker dial) → actual-response CORS check and
STS recording on the received response → redirect taint
and hop counting per the M3-47 rules, then the next hop.
WebSocket completes `connect_websocket` under the same
`Connect` context through the same connector. Boundary
crossed: renderer → browser IPC only if context
installation needs a new shape (record the decision in
an ADR under `docs/decisions/` in this PR); bodies and
events never transit the browser. The renderer still
never dials or resolves directly.

## Reachability

`main.rs --window` → page `fetch()`/WebSocket in
renderer → renderer `spiral-network` client under the
installed `Connect` context: per hop it preflights
(broker dial), sends the actual request with `Origin`
(broker dial), then checks the actual response and
records STS in the renderer → response body/events in
the renderer. Covered by `page_fetch_connect.rs`
through the user-driven window path.

## Result

Page `fetch()`/`WebSocket` run in the renderer under a
`Connect` security context (ADR 0049). What changed, by
crate:

- **`spiral-vortex` — new `builtins/fetch.rs`.** Minimal
  spec-shaped `fetch`, `WebSocket`, `Response` and
  `Headers` builtins installed per page realm by
  `Vortex::attach_page_network` (the `attach_page_dom`
  shape: the natives need the host queue). `fetch()`
  validates/normalises (forbidden headers filtered,
  forbidden methods and GET/HEAD bodies rejected,
  non-`cors` modes, non-`follow` redirects, `signal` and
  non-http(s) URLs refused by name), enqueues a
  `PendingFetch` with the returned Promise's resolving
  functions and returns it pending. `WebSocket` enqueues
  dial/send/close operations against a socket id in the
  object's internal slot; `Response` (buffered body,
  `text()`/`json()`/`arrayBuffer()`) and `Headers`
  (get/has/set/append/delete/forEach/entries/keys/values)
  are built Vortex-side. Host surface:
  `create_fetch_response`, `fetch_type_error`,
  `deliver_websocket_event` (readyState + `on*` handlers
  + registered listeners). Five colocated tests cover
  enqueue→settle chains, by-name rejections, header
  forms, the WebSocket open/message/close flow, and the
  Headers/Response constructors. Deviation from the
  sketch's letter: the globals arrive via the attach
  call rather than `install_globals`, because the
  natives must capture the host queue (recorded in
  ADR 0049); no new IPC shape was needed, so the
  sketch's ADR condition is met by recording the bridge
  decision itself.
- **`spiral-browser` — `spiral-renderer.rs`.** A
  `PageNetworkHost` (queue, socket writers, reader
  tasks, closed set; dropped with the retained runtime,
  tasks aborted in `Drop`) plus `drain_page_network`:
  executes queued fetches through the session client
  under a `Connect` context (document context clone with
  `fetch_kind` swapped, restored after the batch;
  bare document context synthesised when none is
  installed), settles Promises, processes dial/send/
  close operations, answers pings and delivers reader
  events, and pumps microtasks between bounded rounds.
  Drained after each script stage and lifecycle dispatch
  during load, and on every retained-loop pump
  (`pump_retained` is now async; the `Pump` IPC arm
  awaits it). Response headers exposed to script are
  filtered renderer-side (`set-cookie` never;
  cross-origin safelist + `Access-Control-Expose-Headers`).
  `connect_websocket` thereby gains its binary caller
  through the broker like every renderer connection.
- **`spiral-network`.** `request_with_headers` (caller
  headers into preflight planning/cache key/actual hops;
  first `content-type` becomes the hop type; `Authorization`
  dropped on cross-origin redirects; generalised
  preflight header naming), `HttpResponse::final_url`
  (in `spiral-core`, populated by both engines), and a
  split `WebSocket` (`WebSocketReader`/`WebSocketWriter`
  via `WebSocket::split`, frame helpers extracted) so
  the renderer receives on a task while sending from its
  own loop without cancelling a pending `recv` mid-frame.
  New tests: caller-header preflight in
  `tests/cors_preflight.rs`; split-halves unit test in
  `src/websocket.rs`.
- **Docs.** ADR 0049 (bridge decision, alternatives,
  subset gaps); `docs/product-feature-map.md` moves
  M3-90 to Shipped (Networking + Page JavaScript rows)
  and lists M3-103/M3-104 open; CHANGELOG entry.

Regression evidence (`page_fetch_connect.rs`, through
the windowed shell against two loopback origins): a
cross-origin PUT `fetch()` preflights with the document
`Origin` naming `x-custom`/`content-type`, the actual
request carries `Origin`, caller headers and body, and
the presented frame shows the granted body plus the
exposed header with the unexposed one hidden; a
preflighted fetch whose actual response has no grant
rejects (`Refused:yes`) instead of reaching script; a
page WebSocket dials the echo server through the broker
carrying the document `Origin` and delivers the echo to
`onmessage`. The WebSocket `wss` STS recording itself is
M3-47's `connect_websocket` behaviour — now reachable
from the binary, but a windowed test cannot present a
certificate the renderer's webpki roots trust, so
recording stays covered by `spiral-network`'s TLS tests
(`wss_handshake_records_hsts`, green in `just check`).

Commands run (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-network --lib websocket` — 17 passed.
- `cargo test -p spiral-network --test cors_preflight` —
  30 passed (29 pre-existing + new caller-header case).
- `cargo test -p spiral-vortex --lib fetch` — 5 passed.
- `cargo test -p spiral-browser --test page_fetch_connect`
  — 1 passed.
- `cargo check -p spiral-browser --all-targets` — clean.
- `cargo fmt --all` — applied (no unrelated files touched).
- `just check` — ALL GREEN (fmt, clippy, workspace tests,
  build, orphan-exports, tool-coverage and doc-drift
  audits). An earlier run in the same session reached the
  docs audit and named exactly the expected pre-flip drift
  (M3-90 listed shipped while `claimed`); after this status
  flip the rerun is fully green, doc-drift at 0 findings.

Fix round (PR #207 review, 2026-12-29) — both blocking
findings fixed, with regressions:

- **WebSocket handlers ran outside the execution
  deadline.** `deliver_ws_event` now sets a fresh
  `PAGE_EXEC_BUDGET` deadline immediately before the
  synchronous `on*`/`addEventListener` dispatch and clears
  it after, so every `open`/`message`/`error`/`close`
  delivery is bounded in every drain round (the retained
  pump's outer deadline covers only round 1 and the
  in-drain pump cleared it). Fetch Promise settling
  (resolve and reject `call_value`s, plus response
  construction) sets and clears the same fresh deadline,
  set after each network wait so a slow hop does not
  consume script budget; the microtask pump keeps its
  own fresh per-round deadline. Regression: the windowed
  test now ends with a runaway page whose `onmessage`
  marks the DOM then loops forever — the handler aborts
  (`Internal("script execution budget exceeded")` logged
  by the renderer), the marked frame presents, and the
  same shell navigates back and echoes again, proving
  the renderer was not wedged.
- **Preflight cache key collided across header sets.**
  `PreflightCacheKey.headers` is now the sorted
  `Vec<(String, String)>` itself instead of a
  comma-joined `"{name}:{value}"` string, so distinct
  caller header sets whose values contain commas/colons
  (`{a: '1,b:2'}` vs `{a: '1', b: '2'}`) can never share
  a key. Regression:
  `preflight_cache_key_distinguishes_comma_containing_values`
  grants only header `a` with `Max-Age: 600`, then proves
  the colliding set preflights on the wire and is refused
  (no actual request sent), while an exact repeat of the
  granted shape still hits the cache.

Fix-round commands run (each as its own call):

- `cargo test -p spiral-network --test cors_preflight preflight_cache_key_distinguishes_comma_containing_values`
  — 1 passed.
- `cargo test -p spiral-browser --test page_fetch_connect`
  — 1 passed (includes the runaway-handler phase; the
  renderer logged the budget-exceeded abort above).
- `cargo fmt --all` — applied; `git status --porcelain`
  showed only the four touched files, all inside `owns:`.
- `cargo test -p spiral-browser --test page_fetch_connect`
  — 1 passed (post-fmt rerun).
- `cargo test -p spiral-network --test cors_preflight`
  — 31 passed (30 pre-existing + the new collision case).
- `just check` — ALL GREEN (fmt, clippy, workspace tests,
  build, orphan-exports, tool-coverage and doc-drift
  audits at 0 findings).

The review's non-blocking notes were left as recorded
there (windowed `wss` STS assertion, the unreachable
`connect_context` fallback, socket-map pruning, and
M3-103's `owns:` list — that file is outside this task's
`owns:`, so the feature-map path note belongs to whoever
claims M3-103, per its own scope) — no new leftovers from
this fix round.

Leftovers (each named in the code/docs beside the gap):

- Left open → M3-103 (`tasks/M3-103-page-fetch-depth.md`,
  created here): `Request` constructor, `FormData`/`Blob`/
  `URLSearchParams` bodies, `no-cors`/`manual` modes,
  `data:` fetch, exact `credentials` modes and the
  expose-headers wildcard credential rule, `AbortSignal`,
  streamed response bodies.
- Left open → M3-104 (`tasks/M3-104-websocket-depth.md`,
  created here): subprotocol negotiation, `Blob`/
  `ArrayBuffer` payloads and `binaryType`, backpressure
  honesty for `bufferedAmount`, close code/reason on the
  wire.

No other leftovers. `broker.rs` needed no change: the
broker already carries the `WebSocket` purpose M3-34
built.
