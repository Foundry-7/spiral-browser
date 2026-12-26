---
id: M3-83
title: JS engine depth 3d — RegExp, typed arrays, iterator protocol, array-by-copy
status: todo
branch:
agent:
depends_on:
  - M3-09
owns:
  - crates/spiral-vortex/
  - docs/research/
  - docs/decisions/
  - tasks/M3-83-js-platform-surface-depth.md
accept:
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M3-83 — JS engine depth 3d — platform surface

Remainder of the M3-09 backlog not covered by M3-80..M3-82
(the M3-09 Result records the split). All items are absent
surfaces found by smoke-cluster analysis:

- **RegExp.** Regex literals do not lex (`Slash` token in
  expression position — the `String.prototype.matchAll` /
  `replace` / `search` smoke parse failures) and there is no
  `RegExp` constructor or prototype. Needs lexer
  context-sensitivity (division vs literal), a regex engine
  (the workspace `regex` crate is already in the tree via
  other crates; check the deny gate), `RegExp` + prototype
  (`exec`/`test`, `@@match`/`@@replace`/`@@search`/`@@split`/
  `@@matchAll` dispatch from the String methods, `lastIndex`
  and flag semantics subset stated honestly).
- **Typed arrays.** No `ArrayBuffer`/`Uint8Array`/`DataView`
  surface, which is also what blocks `TextEncoder.encode()`
  returning a `Uint8Array` and `encodeInto` (M3-09 left the
  Array-of-bytes subset). Land a byte-array core
  (`ArrayBuffer`, `Uint8Array`, `DataView` subset, byte-order
  rules) behind the `TextEncoder`/`TextDecoder` constructors,
  plus the deferred `TextDecoder` constructor options
  (`fatal`/`ignoreBOM` stored and exposed as getters;
  decode-time options landed in M3-09).
- **Custom iterator protocol.** `iterable_values` accepts
  only arrays/strings; user `@@iterator` objects are not
  driven by `for...of`, spread, `Array.from` or destructuring.
  `Array.prototype`/`String.prototype` `@@iterator` methods
  exist (M3-09); the protocol driver (get `@@iterator`, call,
  loop `next()` until `done`) is the missing half.
- **Change-array-by-copy.** `toReversed`, `toSorted`,
  `toSpliced`, `with` are absent (`Array.prototype.toSpliced`
  smoke failure). Spec forms create a plain array and never
  consult `@@species`/`constructor`.

## Reachability

Platform surface reaches pages through M3-24 (renderer →
Vortex globals installed in `install_globals`).

## Result

_Not started._
