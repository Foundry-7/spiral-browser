---
id: M3-89
title: WebDriver BiDi depth — contexts, navigation ids, gated evaluate and standard input
status: todo
branch:
agent:
depends_on:
  - M3-05
owns:
  - crates/spiral-browser/src/bidi.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-core/src/
  - crates/spiral-browser/tests/bidi_depth.rs
  - docs/decisions/
  - tasks/M3-89-bidi-depth.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test bidi_depth"
  - "just check"
---

# M3-89 — WebDriver BiDi depth

Leftover of M3-05 (ADR 0048, decision 4), ticketed per
ADR 0033 rule 4. The M3-05 subset drives one context with
synchronous navigation, no events, and selector-based
extension commands; the standard commands it refuses by
name need real depth behind them, not socket-layer
shortcuts.

## Goal

1. Multiple browsing contexts: `browsingContext.create` /
   `close` / `getTree` over the session's tabs, with wrong
   ids still `no such browsing context`.
2. Navigation identity: `browsingContext.navigate` returns
   a navigation id (IPC/agent-session supply), `wait`
   modes behave as named, and the subset's first events
   (`browsingContext.navigationStarted`/`load`,
   `log.entryAdded` if claimed) are emitted only after a
   client subscribes.
3. `script.evaluate` behind the gate: a new gated tool
   (registry, schema, trust×mode cell, ledger) whose
   effect runs in the renderer over IPC (ADR 0042 shape),
   with BiDi `undefined`/`exceptionDetails` mapping named
   in the ADR amendment. Untrusted origins deny as today;
   no evaluate path may bypass CSP eval verdicts.
4. Standard `input.performActions` for the action kinds
   the session can honestly perform (key/pointer sequences
   resolved to the renderer's DOM/input path), refusing
   the rest by name with the same discipline.

Each numbered item lands behind its own test in
`bidi_depth.rs` driving the real socket; an item that
cannot be made honest stops at its named refusal and
records why, rather than faking a success.

## Integration sketch

BiDi client → `BidiServer` → `McpBridge::call_tool_gated`
(new evaluate tool gated identically) → `AgentPageSession`
IPC → per-site renderer. Context/navigation facts are
supplied browser-side from the host records (the M3-73
attestation pattern), never from renderer claims alone.
Boundary: agent/BiDi ↔ browser ↔ renderer, as ADR 0042.

## Reachability

`BidiServer` over `McpBridge` (binary start is M3-88);
`bidi_depth.rs` drives each landed command over loopback
and shows the gate denying `script.evaluate` on an
unenrolled origin with nothing executed.

## Result

_Not started._
