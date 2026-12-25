---
id: M3-09
title: JS engine depth 2 — language gaps, GC path, DOM wiring
status: claimed
branch: task/M3-09
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-06
  - M3-24
owns:
  - crates/spiral-vortex/
  - crates/spiral-dom/
  - crates/spiral-gyre/
  - docs/research/
  - docs/decisions/
  - tasks/M3-09-js-engine-depth-2.md
accept:
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M3-09 — JS engine depth 2 — language gaps, GC path, DOM wiring

Backlog from M2-04/M2-05/M2-06/M2-12: strict mode, Symbol/BigInt, generators, private fields, timers, derived-this TDZ, Function.prototype.toString source, Reflect.construct newTarget threading, unbounded array-like length loops; statement-granular async suspension + per-statement microtask draining; ?? lexer token; wire-format encoding of function templates; arena GC on the execution path (MaterializedFrame seam, reason recorded in M2-06); Page-level DOM bindings and timers belong to M3-24 (do not duplicate). Dom lang/dir reflection methods + enumerated hidden=until-found + install_globals registration for encoding/navigator builders; TextDecoder full encoding_rs label table + UTF-16 decoding (named-gap TypeError today) and TextEncoder ArrayBuffer/Uint8Array surface (needs typed arrays). Sequence by Test262 failure-cluster yield (M3-06 expands measurement).

## Reachability

Language work reaches pages through M3-24 (renderer → Vortex). The Test262 smoke harness must move up from 148/326 with the baseline file updated in the same PR; a PR that moves no number says why in its Result.

## Result

_Not started._
