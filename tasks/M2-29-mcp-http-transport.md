---
id: M2-29
title: MCP loopback Streamable HTTP transport (off by default)
status: claimed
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
