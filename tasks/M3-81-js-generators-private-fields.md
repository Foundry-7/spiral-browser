---
id: M3-81
title: JS engine depth 3b — generators and private fields
status: todo
branch:
agent:
depends_on:
  - M3-09
owns:
  - crates/spiral-vortex/
  - docs/research/
  - docs/decisions/
  - tasks/M3-81-js-generators-private-fields.md
accept:
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M3-81 — JS engine depth 3b — generators and private fields

Remainder of the M3-09 backlog (its Result records the split).
Both items are explicit parse-time rejections today and the
largest single parse-failure clusters in the smoke harness
(`language/expressions` and `language/statements` class /
generator cases):

- **Generators.** `function*`, generator methods and `yield`
  / `yield*` are rejected by the parser ("generator functions
  are not supported"). Needs suspension/resume in the tree
  walker (the async `Suspend` machinery is the nearest model;
  it restarts at statement granularity) or in the bytecode
  VM, a `%GeneratorPrototype%` surface (`next`/`return`/
  `throw`, `Symbol.iterator` self-iteration), and `for...of`
  interop. Record the restart-limit deviations the way the
  async driver does.
- **Private fields and methods.** `#name` is an unknown lexer
  token today (class element parse failures across the smoke
  set). Needs a `#Identifier` token, class-element parsing for
  private fields/methods/accessors (including `static` blocks
  interplay), per-instance brand-checked storage invisible to
  property enumeration, `#x in obj` brand checks, and private
  names in the bytecode compiler's fallback set.

Sequence by measured smoke yield; either half may land alone
(readable behaviour through M3-24 either way).

## Reachability

Language work reaches pages through M3-24 (renderer →
Vortex `vortex_eval`).

## Result

_Not started._
