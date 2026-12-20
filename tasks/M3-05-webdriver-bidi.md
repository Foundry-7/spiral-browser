---
id: M3-05
title: WebDriver BiDi subset
status: todo
branch:
agent:
depends_on:
  - M2-21
  - M3-01
owns:
  - crates/spiral-browser/
  - crates/spiral-agent/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M3-05 — WebDriver BiDi subset

WebDriver BiDi server subset (the M2-18 card's deferred packet): browse/navigate/snapshot/act commands reusing the MCP bridge's page-session primitives and gate posture behind the same enforcement (BiDi is a local automation surface, never an enforcement bypass). Exit: a named BiDi command subset drives the M3-01 shell in tests.
