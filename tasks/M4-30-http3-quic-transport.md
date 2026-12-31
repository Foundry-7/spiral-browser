---
id: M4-30
title: HTTP/3 and QUIC transport
status: todo
branch:
agent:
depends_on:
  - M2-10
  - M3-07
owns:
  - crates/spiral-network/
  - crates/spiral-net/
  - crates/spiral-browser/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-network/tests/http3.rs
  - docs/decisions/
  - tasks/M4-30-http3-quic-transport.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-network --test http3"
  - "cargo test -p spiral-network --test tls_client"
  - "just check"
---

# M4-30 — HTTP/3 and QUIC transport

## Goal

1. ADR and implementation of HTTP/3 over QUIC (TLS 1.3) using a vetted Rust QUIC crate under the licence/deny gate: ALPN `h3`, Alt-Svc discovery/cache and HTTPS DNS record hints, connection migration/idle timeout, 0-RTT policy, and fallback to HTTP/2 on failure.
2. Route every HTTP/3 connection through the same egress policy, DNS/resolved-address checks, filter hook, cookie jar and security context as HTTP/1.1/2; no UDP direct-connect path bypasses the broker or egress ledger.
3. Stream/flow-control caps, header size limits and redirect/method rules match the existing client; errors surface as typed network failures and never panic on malformed QUIC frames.
4. Prove real loopback HTTP/3 exchange, Alt-Svc upgrade/fallback, egress refusal and cookie handling in `http3` tests.

## Integration sketch

`spiral-network` client selects HTTP/3 via QUIC transport; renderer fetches still send broker requests through the browser, which dials UDP/QUIC under `spiral-net` egress policy and passes the connected socket/streams to the renderer over `spiral-socket-handoff`. Sandbox rules permit only brokered sockets; any IPC addition bumps `PROTOCOL_VERSION`.

## Reachability

`main.rs --window` → renderer request → broker → browser `spiral-network` HTTP/3/QUIC dial → streamed response → renderer. Prove with `http3` loopback server and `tls_client` regression tests.

## Result

_Not started._
