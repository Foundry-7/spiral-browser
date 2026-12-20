---
id: M3-08
title: Platform sandbox applicators (Linux/Windows) + spawn edge
status: todo
branch:
agent:
depends_on:
  - M2-13
owns:
  - crates/spiral-sandbox/
  - crates/spiral-browser/
  - crates/spiral-ipc/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-sandbox -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M3-08 — Platform sandbox applicators (Linux/Windows) + spawn edge

Real applicators for the spec-as-data policies M2-13 shipped: Linux Landlock + seccomp-bpf enforcement, Windows restricted-token/Job-object enforcement, each fail-closed until its applicator exists; plus the recorded browser->sandbox spawn edge (RendererHost spawning confined renderers on Linux/Windows, macOS Seatbelt already real). Exit: per-platform tests prove a blocked operation actually fails on that platform's CI runner (informational jobs already exist).
