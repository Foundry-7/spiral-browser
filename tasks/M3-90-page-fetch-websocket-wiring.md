---
id: M3-90
title: Wire page fetch()/WebSocket to a Connect context in the renderer
status: todo
branch:
agent:
depends_on:
  - M3-47
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-network/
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

Vortex `install_globals` gains `fetch`/`WebSocket`
builtins → renderer request over IPC to the browser →
broker dials via `spiral-network` `Client` under a
`Connect` `SecurityContext` built from the document
(the browser-derived context, never renderer-claimed:
spawn/target/initiator records as in M3-56) → preflight,
CORS-mode `Origin`, actual-response check and STS
recording happen per hop in the client before dialling
→ response body/events stream back over the existing
broker socket path. Boundary crossed: renderer →
browser IPC (new fetch/WebSocket request shapes in
`spiral-core` if the ADR-worthy protocol change is
needed — record it in `docs/decisions/` in this PR),
then browser → network. The renderer never dials and
never supplies its own policy inputs beyond the
document URL the browser already recorded.

## Reachability

`main.rs --window` → page `fetch()`/WebSocket in
renderer → broker `Connect` dial → `spiral-network`
policy (preflight/CORS/STS) → response. Covered by
`page_fetch_connect.rs` through the user-driven window
path.

## Result

_Not started._
