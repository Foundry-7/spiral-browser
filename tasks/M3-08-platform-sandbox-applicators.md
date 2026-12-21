---
id: M3-08
title: Platform sandbox applicators (Linux/Windows) + spawn edge
status: claimed
branch: task/M3-08
agent: opencode/muse-ember-1.1
depends_on:
  - M2-13
  - M3-19
  - M3-25
owns:
  - crates/spiral-sandbox/
  - crates/spiral-sandbox-winlaunch/
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/Cargo.toml
  - crates/spiral-browser/tests/renderer_host_confined.rs
  - crates/spiral-ipc/
  - docs/research/
  - docs/decisions/
  - tasks/M3-08-platform-sandbox-applicators.md
accept:
  - "cargo test -p spiral-browser --test renderer_host_confined"
  - "cargo test -p spiral-sandbox --test confined_renderer"
  - "just check"
---

# M3-08 — Platform sandbox applicators (Linux/Windows) + spawn edge

Real applicators for the spec-as-data policies M2-13 shipped: Linux Landlock + seccomp-bpf enforcement, Windows restricted-token/Job-object enforcement, each fail-closed until its applicator exists; plus the recorded browser->sandbox spawn edge: `RendererHost` spawns every renderer through `spawn_confined` on all platforms (macOS with the M3-25 deny-default profile; the M2-13 allow-default profile is a blocklist and does not count as real). Exit: per-platform tests prove a blocked operation actually fails on that platform's CI runner (informational jobs already exist).

## Reachability

Shell navigate → `RendererHost::ensure_renderer` → `spawn_confined(renderer profile)` → confined `spiral-renderer`. `renderer_host_confined.rs` proves a renderer spawned by the host cannot write outside its root or open a TCP connection, on each platform's CI job. The `spiral-browser` → `spiral-sandbox` edge and `Cargo.lock` are pre-approved deviations (ADR 0033 rule 4).

## Result

_Not started._
