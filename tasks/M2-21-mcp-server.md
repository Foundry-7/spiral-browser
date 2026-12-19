---
id: M2-21
title: MCP server via rmcp behind the enforcement gate
status: todo
branch:
agent:
depends_on:
  - M2-18
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent"
  - "cargo test -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M2-21 — MCP server (M2-18 follow-on slice, item 6)

Follow-on to M2-18 Slice 1. Ticketed 2026-12-19 per the M2-18
slicing amendment (PR #71).

Scope (audit item 6): an MCP server via the official `rmcp`
crate (pinned) exposing engine tools — navigation, snapshot,
act — to external MCP clients, **behind** the Slice 1
enforcement gate:

- Enforcement (policy matrix, parameter-bound approvals,
  egress ledger) lives in the browser process
  (`EnforcementGate`); the MCP server holds no enforcement
  state of its own and every tool call is authorised through
  the gate. Approvals are minted/consumed in-process; a client
  can never approve its own call.
- stdio transport first; loopback Streamable HTTP second, with
  Host/Origin validation, **off by default**, per-tool consent.
- Tool surface reuses the `AgentRuntime` default registry
  semantics (read/navigate vs mutating vs egress kinds); no new
  tool kinds without a policy-matrix entry and tests.
- Failure modes fail closed: unknown tool, schema violation,
  gate Deny, expired/replayed approval → typed MCP/tool error,
  ledgered by digest.

Kill gates (audit §8) apply per slice. Provenance (ADR-0009):
every new `.rs` file carries the origin notice.

Sequencing note: the M2-18 follow-ons all own `crates/spiral-agent/` — claim serially, one at a time (AGENTS §4.1).
