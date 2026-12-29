---
id: M3-61
title: Start the agent (MCP) server from the browser
status: done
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

`spiral-browser` with `--mcp-stdio` or `--mcp-http <port>`
(off by default): `main.rs` options → `settings.rs`
`AgentServerSettings::load` + `agent_ledger_location` →
`mcp.rs` `RunningMcpServer::start` (dedicated thread/runtime,
`McpBridge::new_with_operator_channel`, `serve_stdio` or
`serve_http_loopback`) → `call_tool_gated` → `window.rs`
`service_mcp`/`approval_key` prompt showing exact tool and
parameters → `operator_grant`/`operator_refuse` →
`AgentPageSession` (ADR 0042) → ledger; window status strip
`Stop MCP` → `stop_mcp_server`. `mcp_binary.rs` starts the real
program over stdio and loopback HTTP, drives it as a client,
starts the real shell with an in-process MCP server for the
approval prompt, and proves the status indicator and one-action
stop.

## Result

Implemented (M3-61, ADR 0053):

- `main.rs`: off-by-default `--mcp-stdio` / `--mcp-http <port>`
  options (mutually exclusive; refused alongside the unrelated
  one-shot modes). Headless runs start the server and wait
  (`--mcp-stdio` exits on client EOF); `--window` passes the
  server config to the shell. Profile settings come from
  `<history-dir>/agent-server.json` (`AgentServerSettings`:
  mode + validated, normalised trusted origins; malformed file
  refuses startup), the ledger is `<profile>/agent-ledger.jsonl`
  or a per-launch temporary file removed on stop, and the agent
  renderer gets `<profile>/agent-renderer` through
  `AgentRendererConfig::production`.
- `mcp.rs`: `RunningMcpServer` starts the session/runtime/bridge
  and transport on its own thread and current-thread runtime with
  synchronous startup errors, `stop`/`wait`/`Drop` shutdown, and
  `is_running`/`transport`/`bound_addr`. `McpBridge` now keeps
  each pending Ask with its exact tool and `Value` parameters
  (`PendingApproval`, oldest first), exposes `pending_approval`,
  adds `operator_refuse` (withdraws the token and denies retries of
  that reference), and `new_with_operator_channel(false)` refuses
  Asks immediately fail-closed when nobody can answer (with the
  broker swept and capped so tokens cannot accumulate).
- `window.rs`: `WindowConfig.mcp` starts the server in the shell;
  the approval prompt draws the exact action and parameters (ASCII
  escapes for non-ASCII, wrapped to fit, over-limit parameters
  refused fail-closed rather than shortened) and follows the Local
  Network Access rules (750 ms arming delay, no held keys,
  consumed prompt keys). Y grants, N/Esc refuses; only browser
  process methods call `operator_grant`/`operator_refuse`. While
  the server runs the status strip shows the transport/bound
  address and a Stop MCP action on any page; clicking it (or
  `stop_mcp_server`) stops the transport and clears the prompt.
  `about_to_wait` polls while the server exists so an Ask appears
  and a self-ended transport is reaped.
- `settings.rs`: `AgentServerSettings::load`,
  `AgentServerSettingsError`, `agent_ledger_location`;
  `mcp_binary.rs`: 7 tests covering off-by-default and exclusive
  options, the real binary's stdio JSON-RPC flow, real loopback
  HTTP with 401 without/200 with the per-launch token, the browser
  approval prompt (exact params shown, early key swallowed, grant
  executes, block denies retries), headless refusal with nobody to
  ask, and the status indicator plus one-action Stop MCP. Docs:
  ADR 0053 (+ index), `docs/architecture.md`, `SECURITY.md`,
  `CHANGELOG.md`; no new leftover task needed (grants manager and
  ledger viewer are explicitly out of scope; M3-73 already owns
  broker-attested origin/profile persistence and M3-88 shares the
  prompt surface).

Commands run and outcomes:

- `cargo test -p spiral-browser --test mcp_binary` — 7 passed,
  0 failed.
- `cargo test -p spiral-browser --lib` — 181 passed, 0 failed.
- `just check` — ALL GREEN: fmt, clippy `-D warnings`, full
  workspace test suite (previous task count plus the 7 new
  integration tests and new unit tests), build, orphan audits
  (0 orphans), tool-coverage, doc-drift (0 findings).
