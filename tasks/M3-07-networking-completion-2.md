---
id: M3-07
title: Networking completion 2 — HTTP/2, PSL, security wiring
status: todo
branch:
agent:
depends_on:
  - M2-10
owns:
  - crates/spiral-network/
  - crates/spiral-net/
  - crates/spiral-core/
  - crates/spiral-filter/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-network -p spiral-net"
  - "cargo deny check"
  - "just check"
---

# M3-07 — Networking completion 2 — HTTP/2, PSL, security wiring

Backlog from M2-02/M2-09/M2-10/M2-11: HTTP/2 support (spike note since M2-10); PSL/eTLD+1 registrable-domain reduction for cookie Domain=, COEP is_same_site and StorageKey top-site computation (replacing suffix approximation/caller-supplied values); spiral-filter extract_host migration onto spiral_core::Url; SecurityContext installed from the browser navigate path with Vortex-side inline/eval CSP checks; automatic CORS preflight once requester context exists; HSTS persistence beside the cookie jar; egress classifier reserved-range hardening (0/8, 192.0.0.0/24, 198.18/15, 240/4, fec0::/10); automatic ws:->wss: HSTS upgrade. Sequence inside the task; PSL and HTTP/2 are the headline gates.
