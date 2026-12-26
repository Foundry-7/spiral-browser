---
id: M3-88
title: Start the WebDriver BiDi server from the browser
status: todo
branch:
agent:
depends_on:
  - M3-05
  - M3-61
owns:
  - crates/spiral-browser/src/main.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/bidi.rs
  - crates/spiral-browser/src/settings.rs
  - crates/spiral-browser/tests/bidi_binary.rs
  - docs/decisions/
  - docs/architecture.md
  - SECURITY.md
  - tasks/M3-88-start-bidi-server.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test bidi_binary"
  - "just check"
---

# M3-88 — Start the WebDriver BiDi server from the browser

Leftover of M3-05 (ADR 0048), ticketed per ADR 0033 rule 4.
`BidiServer::serve_loopback` works behind the MCP gate in
tests, but nothing in the shipped program starts it — the
same gap M3-61 owns for MCP. An Ask answer is also useless
in binary mode today: the operator grant it needs
(`McpBridge::operator_grant`) has no browser-process caller
outside tests.

## Goal

1. An explicit option starts the BiDi server on loopback
   with its per-launch token (printed once, as today),
   configured from the shell profile: ledger path,
   trusted-origin enrolment, agent mode. Off by default.
2. Approval-required answers present the plain-language
   summary at the browser (the M3-61 prompt surface, shared
   with MCP), and the operator's decision calls
   `operator_grant` in the browser process only. With
   nobody to ask, Asks fail closed as errors.
3. While the server runs the window says so, and one action
   stops it (the M3-61 surface, shared).

Out of scope: grants manager and ledger viewer (shared
with M3-61).

## Integration sketch

`main.rs` option / window toggle → profile-configured
`AgentRuntime` + `AgentPageSession` → `McpBridge` →
`BidiServer::serve_loopback` (ADR 0048) → prompt →
`operator_grant` → bridge → renderer (ADR 0042). Boundary:
BiDi client → browser. Token handling follows M3-20.

## Reachability

`spiral-browser` with the new option (or the window
toggle). `bidi_binary.rs` starts the real program, drives
it as a BiDi client over loopback, and shows an Ask
surfacing at the (test) prompt and executing only after
the recorded grant.

## Result

_Not started._
