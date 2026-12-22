---
id: M3-47
title: CORS/HSTS wire polish — preflight cache, actual-request Origin, wss STS recording
status: todo
branch:
agent:
depends_on:
  - M3-07
owns:
  - crates/spiral-network/
  - tasks/M3-47-cors-wire-polish.md
accept:
  - "cargo test -p spiral-network --test cors_preflight"
  - "just check"
---

# M3-47 — CORS/HSTS wire polish

Leftovers from M3-07 (ADR 0043), deliberately not in that
task's headline scope:

1. **Preflight response caching.** M3-07 ships automatic
   preflight on every non-simple cross-origin fetch under a
   document context, with no `Access-Control-Max-Age` cache.
   Cache successful preflights per (origin, URL, credentials,
   method, headers) for the server-advertised max-age (capped
   per Fetch §3.2.5), so repeat fetches do not re-preflight.
2. **Actual-request `Origin` header.** Preflights carry
   `Origin`; the actual cross-origin request under a document
   context does not yet. Add it per Fetch (CORS-mode and POST
   requests), keeping navigations and no-context fetches
   unchanged.
3. **Recording HSTS from `wss` handshakes.** `ws:` upgrades
   under a stored policy (M3-07), but a
   `Strict-Transport-Security` header on the wss handshake
   response is not recorded: `websocket::perform_handshake`
   does not surface response headers to the client. Surface
   them and record like the https path.

## Integration sketch

Renderer fetch → `spiral_network::Client` request engines
(M3-07 CORS gate, ADR 0043) → preflight cache lookup /
actual hop / `connect_websocket`. Boundary: the client's
per-hop CORS and HSTS surfaces, judged by the existing
`policy` predicates against the installed `SecurityContext`;
no new process boundary, no caller-supplied policy data.

## Reachability

Renderer `Client` (M3-07 CORS gate in the request engines,
ADR 0043) — same call path, no new wiring.
