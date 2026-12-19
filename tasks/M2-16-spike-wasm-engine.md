---
id: M2-16
title: "SPIKE: Wasm engine decision — embed behind a trait"
status: claimed
branch: task/M2-16
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-02
owns:
  - crates/spiral-vortex/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/decisions/
accept:
  - "cargo test -p spiral-vortex"
  - "cargo deny check"
  - "just check"
---

# M2-16 — SPIKE: Wasm engine decision — embed behind a trait

Decision spike producing an ADR plus a working embed: if Wasm GC/exceptions are required at launch, embed Wasmtime (current 51 train) behind a Spiral-owned trait and prove JS-to-Wasm interop for numeric kernels and externref values; if MVP+SIMD suffices, wasmi interim with the same trait. Spectre mitigations and instantiation limits are part of the report. Writing an own Wasm engine is out of scope until a shared bytecode DSL exists.
