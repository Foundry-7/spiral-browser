---
id: M3-20
title: Agent trust derived from the page, and an MCP client token
status: claimed
branch: task/M3-20
agent: opencode/muse-ember-1.1
depends_on:
  - M2-21
  - M2-29
owns:
  - crates/spiral-agent/src/policy.rs
  - crates/spiral-agent/src/gate.rs
  - crates/spiral-agent/src/trust.rs
  - crates/spiral-agent/src/lib.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/agent.rs
  - crates/spiral-browser/tests/agent_trust_from_origin.rs
  - crates/spiral-browser/tests/mcp_http.rs
  - tasks/M3-20-agent-trust-from-origin.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test agent_trust_from_origin"
  - "cargo test -p spiral-browser --test mcp_http http_requires_bearer_token"
  - "just check"
---

# M3-20 — Agent trust derived from the page, and an MCP client token

Integration wave I-3 (ADR 0033; audit findings D4, D6).

1. **Trust from the page.** `McpBridge` passes the `trust` it was
   built with on every call (`self.trust`), so a bridge built
   `Trusted` stays trusted after navigating to an attacker's page:
   the indirect prompt-injection case Pillar 1 exists for. Nothing
   maps an origin to `OriginTrust`. Add a pure classifier
   (`spiral_agent::trust::classify(current_origin, redirect_final,
   operator_trusted_origins) -> OriginTrust`) and call it per tool
   call; the bridge keeps only the operator's list of trusted
   origins. Unknown, opaque or unparseable origins are `Untrusted`
   (fail closed). The trust used is recorded in the ledger entry.
2. **MCP client token.** The loopback Streamable HTTP transport has
   Host/Origin checks but no client authentication, so any local
   process (other users included) can open a session. Generate a
   per-launch 256-bit token from `spiral-crypto`, require it as a
   `Bearer` header (constant-time compare), and print it once to
   the operator, never to logs at info level.

## Integration sketch

MCP client → (`stdio` | loopback HTTP + Bearer) → `McpHandler` →
`McpBridge::call_tool_inner` → `trust::classify(session origin,
redirect-final URL, operator list)` → `EnforcementGate::authorize`
→ execute or Ask. Boundary: model/agent ↔ browser. Policy: the
existing trust × mode matrix (`policy.rs`), unchanged.

## Reachability

`McpBridge::serve_stdio` / `serve_http_loopback` are not started by
the binary today (off by default, M2-29); reachability is the MCP
handler path above, which the tests drive end to end.
`agent_trust_from_origin.rs`: a bridge whose operator list trusts
origin A navigates to untrusted origin B; a mutating tool is then
denied, and returns to Ask after navigating back to A.
`http_requires_bearer_token`: no token → 401 before any MCP
handling; wrong token → 401; right token → session opens.

## Result

_Not started._
