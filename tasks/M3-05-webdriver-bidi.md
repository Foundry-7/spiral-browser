---
id: M3-05
title: WebDriver BiDi subset
status: claimed
branch: task/M3-05
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-21
  - M3-01
  - M3-20
  - M3-27
owns:
  - crates/spiral-browser/
  - crates/spiral-agent/
  - docs/research/
  - docs/decisions/
  - tasks/M3-05-webdriver-bidi.md
accept:
  - "cargo test -p spiral-browser --test bidi_drives_shell"
  - "just check"
---

# M3-05 — WebDriver BiDi subset

WebDriver BiDi server subset (the M2-18 card's deferred packet): browse/navigate/snapshot/act commands reusing the MCP bridge's page-session primitives and gate posture behind the same enforcement (BiDi is a local automation surface, never an enforcement bypass). Exit: a named BiDi command subset drives the M3-01 shell in tests.

## Reachability

BiDi client → local BiDi server (off by default, loopback with the M3-20 client token) → the same gate and renderer-backed page sessions as MCP (M3-27). `bidi_drives_shell.rs` navigates, snapshots and clicks through BiDi and shows the gate denying a mutating command on an untrusted origin.

## Result

_Not started._
