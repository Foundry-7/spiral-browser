---
id: M3-73
title: Broker-attested agent session origin and profile persistence
status: todo
branch:
agent:
depends_on:
  - M3-27
  - M3-61
owns:
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/main.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/settings.rs
  - crates/spiral-browser/src/agent.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/agent_origin_attestation.rs
  - docs/product-feature-map.md
  - tasks/M3-73-agent-origin-attestation.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test agent_origin_attestation"
  - "just check"
---

# M3-73 — Broker-attested agent session origin and profile persistence

M3-45's Result records this M3-27 leftover: no task owns
broker-attested agent session origin or agent renderer
profile persistence. Agent/MCP page sessions run in the
per-site renderer (M3-27, ADR 0042) with gate, trust and
ledger in the browser, but the origin an agent session is
bound to must be attested by the browser/broker records —
never by the renderer serving the page, which a hostile
page controls.

## Goal

1. An agent session's origin is derived browser-side from
   broker spawn/target and presented-page records (the
   M3-54/M3-56 derivation pattern), and the gate judges
   the session by that attested origin.
2. A renderer claim naming a different origin cannot widen
   the session: mismatched claims fail closed (session
   refused or downgraded to the fail-closed sentinel), as
   with click initiators after M3-54 round 3.
3. Agent renderer profile persistence follows the profile
   rules explicitly: what persists across restarts for
   agent sessions is named in the Result, and ephemeral
   profiles persist nothing (M2-09 semantics).

## Integration sketch

`main.rs`/`window.rs` startup (M3-61 starts the MCP
server from the browser and owns the shell profile dir
plumbing) passes the profile dir through
`AgentRendererConfig` into `mcp.rs` session bind
(`AgentPageSession`, whose `current_origin()` today feeds
`McpBridge` trust classification; `AgentPageSession::new`
hard-codes `profile_dir: None` until this wiring) →
attested origin derived browser-side
from `RendererHost::navigation_document` and the broker
records (`broker.rs` per-spawn token, spawn/target sites,
M3-56 dial records) → the attested origin, not
`current_origin()`, is handed to the gate with the
session. Boundary crossed: renderer → browser (the
session request itself); the attestation never travels
renderer→browser as a claim — it is computed browser-side
from records the broker already keeps, so a compromised
renderer gains nothing by lying.

## Reachability

`main.rs --window` / MCP session → `mcp.rs` binds the
`AgentPageSession` to the broker-attested origin (via
`RendererHost::navigation_document`) → gate judges by
it. `agent_origin_attestation.rs` covers: an honest
session binds to the presented origin, a forged origin
claim fails closed, and ephemeral profiles leave nothing
persisted.

## Result

_Not started._
