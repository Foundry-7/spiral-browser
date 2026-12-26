---
id: M3-90
title: Wire page fetch()/WebSocket to a Connect context in the renderer
status: todo
branch:
agent:
depends_on:
  - M3-47
owns:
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
   production path.
2. `connect_websocket` gains a binary caller through the
   same broker-mediated dialling as every other renderer
   connection (renderer never dials directly).
3. Regression tests drive the windowed path: a
   cross-origin `fetch()` preflights and sends the
   document `Origin`; a WebSocket dial records STS and
   sends `Origin` on the production path.

## Reachability

`main.rs --window` → page `fetch()`/WebSocket in
renderer → broker `Connect` dial → `spiral-network`
policy (preflight/CORS/STS) → response. Covered by
`page_fetch_connect.rs` through the user-driven window
path.

## Result

_Not started._
