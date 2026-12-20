---
id: M3-09
title: JS engine depth 2 — language gaps, GC path, DOM wiring
status: todo
branch:
agent:
depends_on:
  - M2-06
owns:
  - crates/spiral-vortex/
  - crates/spiral-dom/
  - crates/spiral-gyre/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-vortex -p spiral-dom -p spiral-gyre"
  - "cargo deny check"
  - "just check"
---

# M3-09 — JS engine depth 2 — language gaps, GC path, DOM wiring

Backlog from M2-04/M2-05/M2-06/M2-12: strict mode, Symbol/BigInt, generators, private fields, timers, derived-this TDZ, Function.prototype.toString source, Reflect.construct newTarget threading, unbounded array-like length loops; statement-granular async suspension + per-statement microtask draining; ?? lexer token; wire-format encoding of function templates; arena GC on the execution path (MaterializedFrame seam, reason recorded in M2-06); Dom lang/dir reflection methods + enumerated hidden=until-found + install_globals registration for encoding/navigator builders; TextDecoder full encoding_rs label table + UTF-16 decoding (named-gap TypeError today) and TextEncoder ArrayBuffer/Uint8Array surface (needs typed arrays). Sequence by Test262 failure-cluster yield (M3-06 expands measurement).
