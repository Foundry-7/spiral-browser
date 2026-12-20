---
id: M2-29
title: MCP loopback Streamable HTTP transport (off by default)
status: done
branch: task/M2-29
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-21
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M2-29 — MCP loopback Streamable HTTP transport (M2-21 follow-on)

Follow-on ticketed 2026-12-20 after M2-21 Slice 1 landed
(PR #85, ADR 0021: rmcp stdio server behind the gate).
Depends on the stdio bridge, operator-grant consent flow,
and PageSession semantics from that slice.

Scope: add the loopback Streamable HTTP transport to the
same `McpBridge` handler, **off by default**:

- Bind loopback only (127.0.0.1/::1), explicit operator
  opt-in to serve; no LAN exposure path exists in the API.
- Host/Origin validation on every request (allowlist:
  loopback hosts + configured local origins; everything
  else refused before the MCP layer), per the M2-21 card.
- Same enforcement posture as stdio: server holds no
  enforcement state; gate authorises every call; Ask →
  operator grant in the browser process (ADR 0018 fatigue
  constraints apply unchanged — consider ask budgets as the
  default-on option for the network-facing transport and
  price it in the ADR amendment).
- The `__spiral_approval_ref` reserved-argument carrier and
  tool-binding checks from Slice 1 carry over unchanged;
  unknown tools fail closed identically.
- `rmcp` HTTP transport features enabled minimally at pin
  time (re-verify licence/MSRV, `cargo deny` clean); session
  handling and resource limits documented (max message
  sizes, idle timeouts), tests hermetic over loopback with
  a real MCP HTTP client: happy path, Ask/grant flow,
  wrong-Origin/Host refusal, unknown-tool fail-closed.

Kill gates (audit §8) apply: unledgered egress or silent
unauthorised execution in tests stops the slice claim.
Provenance (ADR-0009): every new `.rs` file carries the
origin notice. Sequencing note: claim serially vs
M2-20..M2-28 (all own `crates/spiral-agent/` /
`crates/spiral-browser/`).

## Result

**Outcome: shipped.** The dispatched Ember run died during
rmcp HTTP-transport API research (external-directory
permission rejections reading crate sources under `~/.cargo`)
before writing code; the orchestrator completed M2-29
manually in the same worktree on the dispatched run's survey
(rmcp 3.16 tower API verified via shell reads). Recorded per
the established manual-completion pattern.

What changed (all inside `owns:`):

- **`McpBridge::serve_http_loopback`** (`mcp.rs`): binds the
  configured address only if loopback (non-loopback refused
  as typed `InvalidConfig` before any socket), builds the
  rmcp `StreamableHttpService` with a per-session handler
  factory over the same bridge, `LocalSessionManager`
  (single page session behind all sessions, documented),
  Host allowlist = the bound loopback names and Origin
  allowlist = the matching `http://` origins with
  `enforce_origin_validation()`, 1 MiB body cap. Served via
  axum 0.8 on `/mcp`; returns the actual bound address and
  the serve task handle. **Off by default**: nothing binds
  until a browser-process caller invokes it.
- **Manifests**: workspace `axum 0.8` (http1+tokio, mirroring
  rmcp's own spec) and rmcp feature
  `transport-streamable-http-server`; `spiral-browser` gains
  `axum` (prod) and `reqwest` (dev, for the raw-JSON-RPC
  test client — no second reqwest version enters the tree).
- **ADR 0023** + decisions README index (next free 0024;
  the 0020 pillar-draft reservation note stands).
- **Hermetic e2e test** (`tests/mcp_http.rs`): fixture page
  server + MCP HTTP server on loopback ephemeral ports,
  raw JSON-RPC client — wrong-Origin and wrong-Host 403s,
  initialize/session-id, tools/list (6), navigate+snapshot,
  click Ask → operator grant → retry executes (stored-page
  marker verified), unknown tool JSON-RPC error,
  non-loopback bind refused. No external network.

Commands run (orchestrator completion, exact):

- `cargo test -p spiral-browser --lib mcp` — pass.
- `cargo test -p spiral-browser --test mcp_http` — pass
  (after tolerating the empty 202 body of the initialized
  notification in the test parser).
- `cargo test -p spiral-agent -p spiral-browser` — green.
- `cargo deny check` — clean (axum tree).
- `just check` — ALL GREEN (see hand-in verification).

Left open (recorded): shell enablement defaults + ask-budget
default for the network-facing path (ADR 0023/0018 pricing),
live-session binding and `redirect_final_url` supply
(shared ADR 0021 open items). Kill gates: no unledgered
egress path added (same ledgered bridge); no ASR/utility
re-measurement claimed for this transport change.
