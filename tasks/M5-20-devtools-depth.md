---
id: M5-20
title: DevTools depth: network, inspector and automation
status: todo
branch:
agent:
depends_on:
  - M4-37
  - M3-88
  - M3-89
owns:
  - crates/spiral-browser/src/devtools.rs
  - crates/spiral-browser/src/bidi.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/tests/devtools_depth.rs
  - docs/decisions/
  - tasks/M5-20-devtools-depth.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test devtools_depth"
  - "just check"
---

# M5-20 — DevTools depth: network, inspector and automation

## Goal

1. Network panel: per-tab request list (method/URL/status/type/size/timing), headers, cookies (redacted where policy requires), cache/blocked reason, waterfall from browser observations; no separate network stack, no secrets/cookies for other origins exposed unredacted.
2. Inspector depth: live DOM tree updates, computed styles/cascade source (selector/sheet/rule), box model/highlight, console context selection and pretty view; read-only or explicitly user-edited with DOM mutation going through the page's normal origin.
3. Automation surface: expose DevTools protocol only through the existing M3-05/M3-88 gated WebDriver BiDi/MCP loopback surfaces (never a raw debugging port by default); evaluate/click/network interception commands respect agent gate/trust/ledger and origin scoping.
4. Prove network event capture, DOM/style inspection and gated automation handshake via `devtools_depth` tests; disabling DevTools in private/agent contexts follows profile policy.

## Integration sketch

Browser aggregates request metadata from its network client/broker (no renderer sockets) and requests DOM/style snapshots from the renderer over read-only IPC; automation commands enter via the existing gated BiDi/MCP server, never a new unauthenticated port. Any IPC addition bumps `PROTOCOL_VERSION`.

## Reachability

`main.rs --window` → DevTools UI ↔ browser network log/renderer inspector; BiDi/MCP automation → browser/renderer. Prove with `devtools_depth` tests.

## Result

_Not started._
