---
id: M3-03
title: Workers and service workers
status: todo
branch:
agent:
depends_on:
  - M3-01
  - M3-19
  - M3-24
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - crates/spiral-ipc/
  - docs/research/
  - docs/decisions/
  - tasks/M3-03-workers-service-workers.md
accept:
  - "cargo test -p spiral-browser --test page_workers"
  - "just check"
---

# M3-03 — Workers and service workers

Dedicated workers first, then service-worker registration/lifecycle/interception sufficient for a named real-site corpus subset. Page script execution (M3-24) is a prerequisite: workers are only reachable from page script. PR #110 (parked 2026-12-21, ADR 0033) holds a first implementation built before that seam existed; rebase it onto M3-24, moving its timer work into M3-24 if that task has not already taken it. Exit: corpus worker/SW features pass in the windowed shell.

## Reachability

Shell navigate → renderer → page `<script>` (M3-24) → `new Worker(url)` / `navigator.serviceWorker.register(url)` → worker host / service-worker registry in the renderer or browser process as the ADR decides (a service worker intercepts fetches, so its process placement is a trust-boundary decision recorded first). `page_workers.rs` loads a loopback page whose script starts a worker and renders its reply.

## Result

_Not started._
