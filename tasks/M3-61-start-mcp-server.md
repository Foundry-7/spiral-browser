---
id: M3-61
title: Start the agent (MCP) server from the browser
status: claimed
branch: task/M3-61
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-20
  - M3-27
owns:
  - crates/spiral-browser/src/main.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/settings.rs
  - crates/spiral-browser/tests/mcp_binary.rs
  - docs/decisions/
  - docs/architecture.md
  - SECURITY.md
  - tasks/M3-61-start-mcp-server.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test mcp_binary"
  - "just check"
---

# M3-61 — Start the agent (MCP) server from the browser

The MCP server, its gate, approvals and ledger work in tests, but
nothing in the shipped program starts it (`docs/architecture.md`). M3-20
left this to "a shell command" that no task owned. Agent safety is
Spiral's first pillar, and today no one can use it.

## Goal

1. An explicit option starts the server over stdio, or over loopback
   HTTP with the per-launch token. It is off by default.
2. Actions that need approval ask the person at the browser, showing the
   exact action and parameters. The agent cannot answer, and with nobody
   to ask the action is refused.
3. While the server runs the window says so, and one action stops it.

Out of scope: the grants manager and ledger viewer
(`docs/product-feature-map.md` §7).

## Integration sketch

`main.rs` option → `McpBridge::serve_stdio` or `serve_http_loopback` →
`EnforcementGate` → approval prompt in the browser process →
`AgentPageSession` (ADR 0042) → ledger. Boundary: agent → browser. The
prompt follows the Local Network Access prompt's rules (delay before it
accepts a key, no held keys).

## Reachability

`spiral-browser` with the new option. `mcp_binary.rs` starts the real
program and drives it as a client.

## Result

_Not started._
