---
id: M3-03
title: Workers and service workers
status: claimed
branch: task/M3-03
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-01
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - crates/spiral-ipc/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-vortex -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M3-03 — Workers and service workers

Dedicated workers first, then service-worker registration/lifecycle/interception sufficient for a named real-site corpus subset. Timers/event-loop primitives from the Vortex backlog (M3-09) are prerequisites where noted; sequence inside the task. Exit: corpus worker/SW features pass in the windowed shell.
