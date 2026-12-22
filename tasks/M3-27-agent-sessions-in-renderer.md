---
id: M3-27
title: Agent and MCP page sessions in renderer processes
status: claimed
branch: task/M3-27
agent: opencode/muse-ember-1.1
depends_on:
  - M3-19
  - M3-20
owns:
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/agent.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/mcp_stdio.rs
  - crates/spiral-browser/tests/mcp_http.rs
  - crates/spiral-browser/tests/agent_session_isolation.rs
  - crates/spiral-core/src/
  - tasks/M3-27-agent-sessions-in-renderer.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test agent_session_isolation"
  - "just check"
---

# M3-27 — Agent and MCP page sessions in renderer processes

Leftover of M3-19, ticketed per ADR 0033 rule 4. `PageSession`
(the MCP bridge's stored-DOM session) fetches and parses agent
pages in the browser process. Agent-visited pages are the most
hostile input the browser sees.

## Goal

MCP/agent page sessions use the same per-site renderer path as the
shell: navigate, snapshot, click, type and submit become renderer
IPC requests; the gate and the ledger stay in the browser process
(enforcement never moves into the untrusted process).

## Integration sketch

MCP client → `McpBridge::call_tool_inner` → gate decides in the
browser process → tool effect sent to the site's renderer over IPC
→ renderer acts on its DOM and returns a result (snapshot text,
page signals) → browser process ledgers and replies. Boundary:
browser ↔ renderer, and agent ↔ browser (unchanged).

## Reachability

As the integration sketch (MCP handler path; the transports stay
off by default). `agent_session_isolation.rs`: an MCP `navigate`
spawns a renderer for the site, `snapshot` returns text produced in
that process, and the browser process never parses the page bytes.

## Result

_Not started._
