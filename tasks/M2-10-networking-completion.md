---
id: M2-10
title: Networking completion — redirects, pooling, TLS, cookies, WebSockets
status: todo
branch:
agent:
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
---

# M2-10 — Networking completion — redirects, pooling, TLS, cookies, WebSockets

Everything after the M1-03 slice proves real I/O: redirect policy (max 5, method rewriting), connection pooling, rustls TLS with webpki-roots, cookie jar (SameSite/HttpOnly/Secure, partitioned), streaming bodies, WebSocket client. DNS moves to current hickory (0.26 train) behind the existing Resolver trait — advisory-laden 0.25 pins stay out. HTTP/2 by spike note in the PR; HTTP/3 deferred to M3.
