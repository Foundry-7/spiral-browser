---
id: M3-60
title: Close unused page processes and recover from crashes
status: claimed
branch: task/M3-60
agent: antigravity-cli/gemini-4-hydrogen-medium
depends_on:
  - M3-19
  - M3-27
owns:
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-browser/tests/renderer_lifetime.rs
  - tasks/M3-60-renderer-lifetime.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test renderer_lifetime"
  - "just check"
---

# M3-60 — Close unused page processes and recover from crashes

Found in the 2026-12-23 plan check, by reading the code. When a tab
moves to another site, `attach_tab` revokes the old renderer's network
grants but leaves its process running. Neither the window nor the agent
session calls `close_tab`, so each site visited adds a process until the
browser exits.

## Goal

1. Reproduce: visit several sites and count the processes.
2. A renderer with no tab ends, after a short grace period if that makes
   going back quicker. The total is capped.
3. If a renderer dies, the window says so and offers to reload. A crash
   loop does not restart for ever.
4. A page that stops answering can be stopped. M3-45 owns the script
   time limit.

## Integration sketch

`RendererHost` tab and process records → shutdown or restart →
`spawn_confined` as today. A restarted renderer gets a new broker
connection and new grants, never the old ones.

## Reachability

`main.rs --window`, on every cross-site navigation.

## Result

_Not started._
