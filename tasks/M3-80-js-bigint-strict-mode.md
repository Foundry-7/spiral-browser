---
id: M3-80
title: JS engine depth 3a — BigInt and strict mode
status: todo
branch:
agent:
depends_on:
  - M3-09
owns:
  - crates/spiral-vortex/
  - docs/research/
  - docs/decisions/
  - tasks/M3-80-js-bigint-strict-mode.md
accept:
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M3-80 — JS engine depth 3a — BigInt and strict mode

Remainder of the M3-09 backlog (its Result records the split;
Symbol landed there, BigInt did not). Sequence by Test262
failure-cluster yield in the smoke harness (M3-46 owns the
baseline refresh):

- **BigInt.** `JsValue::BigInt` is still a payload-free
  reserved variant: no literals (`1n` lexes as a number then an
  identifier — see the `bigint-toprimitive` and
  `Object/create/properties-arg-to-object-bigint` smoke
  failures), no `BigInt` constructor, no arithmetic or
  comparison rules (mixed Number/BigInt `+` throws, relational
  comparison coerces, `==` compares mathematically,
  `ToNumber`/`ToString` conversions, `typeof` already reports
  `bigint`). Needs an arbitrary-precision representation
  behind the value (a vetted crate, not hand-rolled bignum
  arithmetic) and the abstract-operation rules in the
  interpreter, compiler and bytecode VM.
- **Strict mode.** No strict-mode parsing or execution:
  `"use strict"` directives are inert, `onlyStrict` smoke
  cases fail closed in the harness, and strict-only early
  errors (duplicate parameters, octal literals, `with`,
  unresolvable assignment in destructuring, `eval`/`arguments`
  bindings) are missing. Threads through lexer/parser
  (directive prologues, per-function and per-script mode),
  the interpreter (assignment to unresolvable references
  throws, `this` stays primitive in plain calls, function
  `length`/name rules) and the harness flag support in M3-46.

## Reachability

Language work reaches pages through M3-24 (renderer →
Vortex `vortex_eval`). Each slice must move the smoke number
or record why it cannot (harness-owned clusters stay with
M3-46).

## Result

_Not started._
