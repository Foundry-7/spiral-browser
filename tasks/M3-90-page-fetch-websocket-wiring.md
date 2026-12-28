---
id: M3-90
title: Wire page fetch()/WebSocket to a Connect context in the renderer
status: claimed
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

_Not started._
