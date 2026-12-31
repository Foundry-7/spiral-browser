---
id: M5-14
title: WebAssembly JavaScript integration and JSPI
status: todo
branch:
agent:
depends_on:
  - M2-16
  - M3-83
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/tests/page_wasm.rs
  - docs/decisions/
  - tasks/M5-14-webassembly-js-integration-jspi.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-vortex wasm_"
  - "cargo test -p spiral-browser --test page_wasm"
  - "just check"
---

# M5-14 — WebAssembly JavaScript integration and JSPI

## Goal

1. Wire the JS-facing `WebAssembly` global to the M2-16 `WasmEngine` trait: `Module`, `Instance`, `Memory`, `Table`, `Global`, `Tag`, compile/instantiate (including streaming from fetch), imports/exports, traps/errors, `externref` bridging and JS↔Wasm numeric/string/array interop.
2. Implement JavaScript Promise Integration (JSPI, Interop 2026) over the async runtime: `WebAssembly.promising`/`Suspending`, stack switching/suspension with promise resolution, cancellation/limits; add Wasm GC/exceptions/threads only as the ADR 0015 re-gate conditions/owner decisions allow (name gaps otherwise).
3. Enforce wasmi fuel/memory/table limits and renderer sandbox rules; no native code/JIT or filesystem/network access from Wasm except via imported JS functions under policies; bounded instantiation/compilation.
4. Prove JS↔Wasm calls, memory growth/limits, imports/exports, streaming compile and JSPI async suspension via `page_wasm.rs` and Vortex `wasm_` tests; measure performance vs ADR 0015 thresholds where applicable.

## Reachability

Renderer page script → Vortex `WebAssembly` built-ins → M2-16 wasmi engine in renderer → JS functions/DOM; memory/time limits enforced in engine. Prove with `page_wasm` loopback page and Vortex tests.

## Result

_Not started._
