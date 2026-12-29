# ADR 0053 — Starting the MCP server from the browser

- **Date:** 2026-12-29
- **Status:** Accepted (implemented on branch `task/M3-61` for owner review; not yet merged)
- **Task:** M3-61
- **Builds on:** ADR 0021 (MCP server behind the gate), ADR 0023
  (loopback HTTP transport), ADR 0036 (page-derived trust and bearer
  token), ADR 0042 (agent sessions in renderer processes)

## Context

The MCP server, its gate, parameter-bound approvals and egress
ledger worked in tests, but the shipped binary never started the
server and no browser-process code answered an Ask. A client could
ask, the gate could mint a token, and nothing in the program could
grant it.

## Decision

1. **Explicit, off-by-default options.** `--mcp-stdio` serves the
   existing `rmcp` stdio server; `--mcp-http <port>` serves the
   existing loopback Streamable HTTP transport (port 0 binds an
   ephemeral port, the per-launch bearer token printed once to
   stderr as in ADR 0036). Both are refused together. Neither starts
   unless named.
2. **Dedicated server thread and runtime.** `RunningMcpServer` starts
   the session, runtime, bridge and transport on its own thread and
   current-thread Tokio runtime, so stdio and HTTP never share the
   winit event loop's runtime. Startup failures return synchronously;
   `stop()` cancels the transport and joins the thread.
3. **The operator answers in the browser, never the client.** With a
   window, the server is started with an operator channel. Pending
   asks are shown over the page with the exact tool name and
   parameters (non-ASCII values shown as `\uXXXX` escapes, wrapped to
   fit), using the Local Network Access prompt's rules: a 750 ms
   arming delay and no held keys. Y grants through
   `McpBridge::operator_grant`; N/Esc calls `operator_refuse`, which
   withdraws the pending token and denies retries of that reference.
   Parameters too large to show in full are refused fail-closed
   rather than presented shortened. Without a window
   (`operator_available = false`), every Ask is refused immediately:
   with nobody to ask, the action is refused.
4. **The window says so and stops it in one action.** While the
   server runs, the status strip is shown (even on trusted pages)
   with the transport/bound address and a Stop MCP action; clicking
   it calls `stop_mcp_server`. A transport that ends on its own
   (stdio client disconnect) is reaped and the strip cleared.
5. **Profile configuration, temporary ledgers for ephemeral runs.**
   `<profile>/agent-server.json` (optional; malformed refused)
   configures agent mode (`observe`/`suggest`/`act`, default `act`)
   and enrolled origins (validated and normalised). A persistent
   profile keeps `<profile>/agent-ledger.jsonl` and passes
   `<profile>/agent-renderer` to the agent renderer config; no
   profile or `--ephemeral` uses a per-launch temporary ledger
   removed when the server stops.

## Consequences

- Agent safety is usable from the shipped binary, with the same gate,
  per-call trust, approvals and ledger already tested in M2/M3; no
  enforcement state moves into a transport.
- Headless automation gets the same gate and transports but can
  never execute an Ask, because there is no operator to ask.
- `window.rs` owns one prompt surface and one status/stop surface;
  M3-88 (BiDi server start) is the named follow-up that shares them.
- Profile-persisted agent renderer state and broker-attested origin
  hardening remain M3-73.

## Wiring

M3-61: `main.rs` options → `settings.rs` profile settings/ledger
location → `mcp.rs` `RunningMcpServer`/`McpBridge` →
`window.rs` approval prompt, status strip and Stop MCP;
`tests/mcp_binary.rs` starts the real binary over stdio and HTTP and
drives the approval prompt through the shell.