---
id: M4-28
title: Workers depth: SharedWorker, messaging, OffscreenCanvas and Web Locks
status: todo
branch:
agent:
depends_on:
  - M3-03
  - M3-83
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - crates/spiral-browser/tests/page_workers.rs
  - crates/spiral-dom/
  - tasks/M4-28-workers-depth-messaging-offscreen.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_workers shared"
  - "cargo test -p spiral-vortex worker"
  - "just check"
---

# M4-28 — Workers depth: SharedWorker, messaging, OffscreenCanvas and Web Locks

## Goal

1. SharedWorker (including module workers from Baseline 2026) and `BroadcastChannel`/`MessageChannel`/`MessagePort` with structured clone, transferable ArrayBuffers/ports, origin-scoped routing and clean shutdown.
2. OffscreenCanvas 2D in dedicated/shared workers (using M4-16's backend), `canvas.transferControlToOffscreen()`, and scheduled main-thread commit; Web Locks API (`navigator.locks`) across same-origin contexts.
3. Worklets: evaluate the paint/audio worklet surface; deliver at least the hook architecture and ticket the specific worklet types with their owning APIs (AudioWorklet with M5-15, PaintWorklet follow-up) instead of a silent gap.
4. Reuse M3-03 service-worker runtime and origin/process isolation; worker termination, error propagation and memory caps are tested.

## Integration sketch

Renderer-owned workers share the page's origin/process budget (or a sandboxed worker thread/context); messaging stays browser-mediated for cross-document SharedWorker routing and origin checks. No worker gets raw network/file access beyond the broker/loader policy; any new IPC bumps `PROTOCOL_VERSION`.

## Reachability

Page script → Vortex Worker/SharedWorker/MessageChannel/OffscreenCanvas APIs → renderer worker runtime → main-thread DOM/Canvas/frame. Prove with `page_workers.rs` and Vortex `worker` tests.

## Result

_Not started._
