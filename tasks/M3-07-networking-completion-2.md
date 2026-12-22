---
id: M3-07
title: Networking completion 2 — HTTP/2, PSL, hardening
status: claimed
branch: task/M3-07
agent: opencode/muse-ember-1.1
depends_on:
  - M2-10
  - M3-22
owns:
  - crates/spiral-network/
  - crates/spiral-net/
  - crates/spiral-core/
  - crates/spiral-filter/
  - docs/research/
  - docs/decisions/
  - tasks/M3-07-networking-completion-2.md
accept:
  - "cargo test -p spiral-network --test http2"
  - "cargo test -p spiral-network psl::"
  - "just check"
---

# M3-07 — Networking completion 2 — HTTP/2, PSL, hardening

Backlog from M2-02/M2-09/M2-10/M2-11: HTTP/2 support (spike note since M2-10); PSL/eTLD+1 registrable-domain reduction for cookie Domain=, COEP is_same_site and StorageKey top-site computation (replacing suffix approximation/caller-supplied values); spiral-filter extract_host migration onto spiral_core::Url; automatic CORS preflight once requester context exists; HSTS persistence beside the cookie jar; egress classifier reserved-range hardening (0/8, 192.0.0.0/24, 198.18/15, 240/4, fec0::/10); automatic ws:->wss: HSTS upgrade. Sequence inside the task; PSL and HTTP/2 are the headline gates.

Also in scope (added 2026-12-22, owner direction from
M3-06 measurement evidence): address-family racing in
dialling, so unreachable IPv6 (or IPv4) first addresses do
not consume the whole request timeout — measured on the
M3-06 machine where every sequential external fetch timed
out despite working IPv4 (`docs/research/2026-12-measurement-closure.md`).
This unblocks the corpus live-fetch variant in M3-46.

## Reachability

Shell navigate → renderer client (M3-19) → `Client` (HTTP/2 negotiated by ALPN; PSL used by the cookie jar and `StorageKey`). The `SecurityContext` wiring moved to M3-22 (ADR 0033). `http2.rs` fetches a loopback h2 fixture through the client the renderer uses.

## Result

_Not started._
