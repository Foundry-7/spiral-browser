---
id: M5-12
title: WebTransport API
status: todo
branch:
agent:
depends_on:
  - M4-30
  - M3-90
owns:
  - crates/spiral-vortex/
  - crates/spiral-network/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_webtransport.rs
  - docs/decisions/
  - tasks/M5-12-webtransport-api.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_webtransport"
  - "cargo test -p spiral-network --test http3"
  - "just check"
---

# M5-12 — WebTransport API

## Goal

1. WebTransport API (Baseline 2026, Interop 2026): `new WebTransport(url, options)`, `ready`/`closed`, unidirectional/bidirectional stream creation/acceptance, datagrams, `WebTransportError`/close codes, `serverCertificateHashes` handling, and backpressure/bounded queues.
2. Runs over M4-30's HTTP/3/QUIC stack in the browser brokered socket model: renderer JS gets only a WebTransport session handle, never raw UDP; origin/Connect-CSP/egress policy and certificate checks are enforced before dialling, and sessions close on navigation/destroy.
3. Streams bridge to `ReadableStream`/`WritableStream` (M4-32) with bounded buffers and cancellation; network errors fail closed without panic; no WebRTC dependency.
4. Prove connect/streams/datagrams/close and policy refusal against a loopback HTTP/3 WebTransport endpoint via `page_webtransport.rs` and `http3` tests.

## Integration sketch

Renderer page `WebTransport` bindings → host/broker request under document Connect policy/egress → browser QUIC/HTTP/3 session → pumped streams/datagrams over bounded IPC to renderer; no direct socket access. Any new IPC message bumps `PROTOCOL_VERSION` and keeps framing caps.

## Reachability

Renderer script → Vortex WebTransport bindings → broker/browser HTTP/3 session → loopback server. Prove with `page_webtransport` and `http3` tests.

## Result

_Not started._
