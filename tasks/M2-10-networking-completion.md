---
id: M2-10
title: Networking completion — redirects, pooling, TLS, cookies, WebSockets
status: claimed
branch: task/M2-10
agent: opencode/openrouter/meta/muse-ember-1.1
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
  - "test -f crates/spiral-net/src/egress_policy.rs && test -z \"$(grep -L ADR-0009 crates/spiral-net/src/egress_policy.rs)\""
---

# M2-10 — Networking completion — redirects, pooling, TLS, cookies, WebSockets

Everything after the M1-03 slice proves real I/O: redirect policy (max 5, method rewriting), connection pooling, rustls TLS with webpki-roots, cookie jar (SameSite/HttpOnly/Secure, partitioned), streaming bodies, WebSocket client. DNS moves to current hickory (0.26 train) behind the existing Resolver trait — advisory-laden 0.25 pins stay out. HTTP/2 by spike note in the PR; HTTP/3 deferred to M3. Miton lift (ADR-0009): `policy/network.rs` egress-confinement logic lands as `crates/spiral-net/src/egress_policy.rs`. The provenance check scopes to that file (pre-existing `spiral-net` files are not Miton-derived and carry no notice).

Provenance (ADR-0009): every copied or ported file carries an origin notice recording its Miton source and this grant; no file enters the tree without it.
