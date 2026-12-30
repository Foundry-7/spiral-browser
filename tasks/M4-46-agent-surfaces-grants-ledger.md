---
id: M4-46
title: Agent surfaces: settings widgets, grants and ledger UI
status: todo
branch:
agent:
depends_on:
  - M3-61
  - M3-20
  - M3-27
  - M2-18
owns:
  - crates/spiral-browser/src/agent.rs
  - crates/spiral-browser/src/settings.rs
  - crates/spiral-browser/src/shell.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-agent/
  - crates/spiral-browser/tests/agent_surfaces.rs
  - tasks/M4-46-agent-surfaces-grants-ledger.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test agent_surfaces"
  - "just check"
---

# M4-46 — Agent surfaces: settings widgets, grants and ledger UI

## Goal

1. Human-facing agent surfaces over the M3-61 MCP server and M2-18 runtime: provider/model picker bounded by ADR 0040 supported shapes, ask-budget/trust defaults, one-press Bonsai/voice component install/remove with pinned hash verification, MCP server on/off status and Stop action.
2. Grants manager: per-task/per-origin capability grant list with revoke, pending approvals and parameter summary; per-site agent policy (allow/deny agents per origin) layered under M3-20's page-derived trust.
3. Ledger viewer/export: read the hash-chained append-only egress ledger (tamper-evident on open), filter by origin/task and export JSON; deletions/clears are themselves recorded or explicitly refused per design.
4. Prove grants revocation affects live requests, ledger tamper detection, settings persistence and agent policy isolation via `agent_surfaces` tests; no credential-class data is ever shown to agents.

## Integration sketch

Shell UI ↔ `spiral-agent` runtime/MCP server in the browser process; renderer/agent effects remain behind the existing EnforcementGate and broker/egress ledger. UI never grants on an agent's behalf and never reads credential-class data; all mutations carry a user action and origin binding.

## Reachability

`main.rs --window` → agent surfaces UI → `spiral-agent` gate/ledger/MCP runtime → browser/renderer effects. Prove with `agent_surfaces` tests.

## Result

_Not started._
