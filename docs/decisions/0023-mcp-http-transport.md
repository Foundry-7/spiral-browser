# ADR 0023 — MCP loopback HTTP transport (off by default)

- **Date:** 2026-12-20
- **Status:** Accepted (transport ships; enablement is the
  operator's explicit opt-in)
- **Task:** M2-29; follow-on to ADR 0021 (MCP server Slice 1)
- **Amends:** ADR 0021 (adds the deferred transport; ADR
  0018 fatigue constraints carried over unchanged)

## Context

ADR 0021 shipped the MCP bridge over stdio and deferred the
loopback Streamable HTTP transport: a network-facing surface
needs its own validation story before external clients can
reach the same tool effects. The gate posture is unchanged —
this ADR covers only how requests arrive.

## Decision

**Serve the same `McpBridge` handler over rmcp's Streamable
HTTP (tower) transport, bound to loopback only, off by
default.** Nothing listens until a browser-process caller
invokes `serve_http_loopback`:

- **Loopback bind enforced in our API**: non-loopback bind
  addresses are refused (`InvalidConfig`) before any socket
  opens. Port 0 (ephemeral) is supported for embedders/tests.
- **Host/Origin allowlists from the bound address**: rmcp's
  `StreamableHttpServerConfig` validation is configured
  with exactly the loopback hosts for the bound port (`127.0.0.1:port`,
  `localhost:port`, `[::1]:port`) and the matching
  `http://` origins, with `enforce_origin_validation()` set
  so the empty-allowlist bypass cannot engage. Requests
  with a foreign Host or Origin are refused (403) before
  MCP handling; absent Origin (non-browser clients) is
  allowed, per rmcp semantics.
- **Identical enforcement**: the HTTP service factory hands
  each rmcp session the same bridge handler as stdio —
  gate authorisation, tool binding, operator-grant consent
  and ledgering are transport-independent (ADR 0021). The
  reserved `__spiral_approval_ref` argument remains the
  sole approval carrier. Ask budgets (ADR 0018, opt-in)
  remain the shell's configuration choice; this ADR does
  **not** flip them default-on — that decision stays with
  the shell-wiring task that prices it against real
  session shapes.
- **Resource limits**: 1 MiB max request body (rmcp
  config); stateful sessions via rmcp's local session
  manager, one bridge (one page session) behind all
  sessions — documented, deliberate single-session semantics
  for a headless pass.
- **Dependencies**: `axum` 0.8 minimal features (`http1`,
  `tokio`) mirroring rmcp's own axum spec, plus rmcp's
  `transport-streamable-http-server` feature. `cargo deny
  check` clean; the rmcp HTTP client transport is not
  compiled into production code (tests speak raw JSON-RPC
  over loopback HTTP with the workspace reqwest).

## Consequences

- A local IDE/agent harness can now drive the browser over
  HTTP MCP without spawning the browser as a stdio child —
  behind the same operator-grant consent as stdio. The
  attack surface added is a loopback socket with host/origin
  validation, not a LAN listener: there is no API path to
  bind elsewhere.
- Browser-originated pages cannot reach the transport:
  cross-origin browser requests carry a foreign Origin and
  are refused at the transport layer before MCP handling.
- Shell wiring (when to call `serve_http_loopback`, which
  port, ask-budget defaults for the network-facing path)
  remains the consumer's recorded decision, per ADR 0018's
  pricing.

## Wiring

Implemented by **M2-29** (`crates/spiral-browser/src/mcp.rs`;
tests in `crates/spiral-browser/tests/mcp_http.rs`). Open
wiring, recorded not claimed: shell enablement defaults and
live-session binding (shared with ADR 0021's open items).
