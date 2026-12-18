---
id: M2-05
title: JS language completion — globals, Promise, classes, Proxy/Reflect, structuredClone
status: done
branch: task/M2-05
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-02
owns:
  - crates/spiral-vortex/
accept:
  - "cargo test -p spiral-vortex"
  - "just check"
---

# M2-05 — JS language completion — globals, Promise, classes, Proxy/Reflect, structuredClone

globalThis registration, Promise + async/await completion, class semantics (closures capture-by-reference, fixing the current capture-by-copy deviation), Proxy + Reflect (GAP priority item with no June packet), and structuredClone. Gate: Test262 smoke subset (M1-02) improves or holds per-area percentages; no area regresses.

# Result

Worked in `crates/spiral-vortex/` only.

## What changed

- **Shared object and environment records.** `JsObject` is now an
  `Rc` handle to shared property storage with full property
  descriptors (data/accessor, writable/enumerable/configurable),
  insertion-ordered own keys with ECMAScript integer-index
  ordering, prototype links, extensibility, and internal slots
  for callable payloads, Proxy target/handler, Promise state
  and boxed primitives. Cloning a value now shares the object,
  as in JS. Environments are shared `Rc` records, so closures
  capture bindings **by reference** (the documented
  capture-by-copy deviation is fixed), including per-iteration
  `let` loop bindings.
- **Parser** (`parser/expr.rs`, `parser/stmt.rs`, `parser/pratt.rs`):
  function declarations/expressions (async included), arrow
  functions (parenthesised, single-parameter and async forms),
  classes (declarations and expressions, `extends`, methods,
  getters/setters, statics, constructors, fields including
  computed keys), `await`, `new`, conditional, compound
  assignment, prefix/postfix update, `delete` as an expression,
  bitwise/shift/`in`/`instanceof` operators, spread in calls,
  arrays and objects, object shorthand/methods/getters/setters/
  computed keys, binding patterns with defaults and rest
  (variables, parameters, catch), `for` with declaration heads,
  `for...of` / `for...in` / `for await...of`, `do...while`,
  `switch`, and labelled statements. Reserved-word shorthand
  properties (`({this})`) remain a SyntaxError.
  Generators/`yield` and private fields (`#x`) are rejected at
  parse time with a named error.
- **Interpreter** (`vm/interpreter.rs`): member access and calls
  with correct `this` (methods, sloppy substitution, arrow
  capture), `new` for user/native/class constructors, closures,
  defaults/rest/`arguments`, hoisting, block scoping,
  `try`/`catch`/`finally` binding the actual thrown value,
  loops with break/continue/return and labels, `instanceof`,
  ToPrimitive-based equality/coercion, class construction and
  `super` (property and constructor calls, default derived
  constructors, field initialisation), and a microtask queue
  drained at the end of each `run()` with a bounded drain.
- **Async driver**: async functions return a Promise and run
  synchronously until the first `await`, then suspend; resumption
  re-enters the suspended statement with memoised await operands.
  `await` of settled promises and plain values resumes in one
  microtask hop; rejections replay as throws at the await point.
- **Builtins**: `globalThis` (mirroring global bindings, and
  identifier fallback through the global object), `Object`
  (constructor, `Object.prototype`, keys/values/entries/assign/
  create/defineProperty/defineProperties/descriptors/
  getPrototypeOf/setPrototypeOf/freeze/seal/preventExtensions/
  isFrozen/isSealed/isExtensible/fromEntries), `Array` (ctor,
  `isArray`, `from`, `of`, and prototype push/pop/shift/unshift/
  join/toString/slice/concat/indexOf/includes/map/filter/find/
  findIndex/some/every/reduce/reduceRight/fill/reverse/flat/
  flatMap/sort and snapshot values/keys/entries iterators),
  `Error` family plus `AggregateError`, `String`/`Number`/
  `Boolean` constructors and prototypes, `Math`, `JSON`
  (parse with reviver, stringify with replacer/space and cycle
  detection), `console`, `Function` constructor and
  `Function.prototype.call/apply/bind/toString`, `parseInt`/
  `parseFloat`, `isNaN`/`isFinite`, `queueMicrotask`,
  `Promise` (executor constructor, thenable assimilation,
  `then`/`catch`/`finally`, `resolve`/`reject`/`all`/`race`/
  `allSettled`/`any`), `Proxy` (all traps through the shared
  property machinery, including `apply`/`construct`), `Reflect`
  (get/set/has/deleteProperty/ownKeys/prototypes/extensibility/
  defineProperty/descriptor/apply/construct), and
  `structuredClone` (deep clone preserving prototypes, sharing
  and cycles; functions, Promises, Proxies, Symbols and BigInts
  raise a TypeError).

## Commands run and outcomes

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-vortex` — **145 unit tests + 38
  integration tests passed, 0 failed** at the merged head
  (31 at hand-in; review rounds 1\u20132 added 7 regression tests;
  baseline at task start: 120 + 12). New coverage is colocated in the touched modules
  (`vm/interpreter`, `value/object`, `builtins/{promise,proxy,
  reflect,structured_clone,json,wrappers,error,object,array,
  math,console}`) plus integration tests in
  `tests/vortex_surface.rs`, including one that parses and runs
  the actual Test262 harness stub
  (`tests/test262-smoke/fixtures/harness/stub.js`) and exercises
  `assert`/`assert.sameValue`/`assert.throws`/`compareArray`.
- `cargo clippy -p spiral-vortex --all-targets -- -D warnings` —
  clean (only the pre-existing workspace-manifest warnings).
- Test262 smoke gate, run from a scratch copy of the harness
  under `.agent/` (deleted afterwards; the tracked harness
  lockfile predates the M2-02 dependencies and
  `tests/test262-smoke/` is outside this task's `owns:`):
  `cargo run --offline --manifest-path .agent/test262-smoke/Cargo.toml`
  — **148/326 = 45.4%** overall, up from the M1-02 baseline of
  37/326 = 11.3%, with **no area regressing**:
  built-ins/Array 22/35 (was 0), Boolean 5/15 (0), Error 1/15 (0),
  JSON 6/10 (0), Math 9/25 (0), Number 9/25 (0), Object 14/25 (0),
  String 10/25 (0), language/expressions 16/50 (7),
  language/global-code 4/10 (3), language/identifiers 5/10 (5,
  holds), language/keywords 10/10 (10, holds),
  language/literals 9/15 (7), language/source-text 1/1 (0),
  language/statements 10/35 (5), language/types 17/20 (0).
  One interim keywords regression (9/10, `({this})` shorthand)
  was found and fixed in the parser before this run.
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings` over
  the workspace, full workspace test suite, build, orphan-exports
  audit with the existing `Completion` baseline entry unchanged,
  tool-coverage and doc-drift audits).

## Left open

- `tests/test262-smoke/baseline.tsv` still records the M1-02
  numbers at merge time; refreshing it is outside this task's
  `owns:` and landed in the M2-05 wave update (148/326,
  independently reproduced).
- Async suspension is statement-granular (the tree-walker has no
  continuation stack): resuming re-executes the suspended
  statement with memoised await operands, so a side effect
  before the first `await` of that same statement can repeat,
  an `await` inside a loop body restarts that loop statement on
  resume, and `for await...of` shares the same limitation.
  Awaited ordering for ordinary async functions is covered by
  tests.
- Derived-constructor `this` before `super()` is pre-allocated
  rather than TDZ-guarded (a derived constructor that never
  calls `super()` and returns no object is a ReferenceError, as
  specified); `Function.prototype.toString` does not reproduce
  user function source text (source is not retained);
  `Reflect.construct` `newTarget` handling adopts the new
  target's prototype after construction instead of threading it
  through construction.
- No strict-mode enforcement (sloppy semantics throughout, so
  e.g. assignment to undeclared names creates globals and
  `delete` of a binding follows sloppy rules), no `Symbol`/
  `BigInt` constructors or literals (the payload-less variants
  remain reserved), no generators, no private fields, and no
  timers (`setTimeout` is not registered).
- Microtasks drain once at the end of each top-level `run()`
  (script-end checkpoint), not between statements.

## Cross-vendor review round 1 fixes

DeepSeek round 1 (REQUEST CHANGES) found one blocker by
probing the interpreter directly: block-bodied functions
returned their last statement's completion value instead of
`undefined`, so constructors whose last statement was an
object assignment returned that object instead of `this`
(`new Stack() instanceof Stack` was `false`). Fixed at the
root in `run_user_function_full` (only `Flow::Return` yields a
value) with regression tests for the probe scenarios. Two
non-blocking nits fixed in the same round: frozen-array
`length` writes now honour writability, and `switch` stops
evaluating case tests at the first match. Left as a recorded
follow-up: array-like `length` fast paths are unbounded
(`{length: 4294967295}` joined/sliced would loop), matching
the existing 1e6 cap used by other paths only partially.

The orchestrator independently reproduced the Test262 scratch
run (148/326 = 45.4%, per-area identical) on both the original
and fix heads; `tests/test262-smoke/baseline.tsv` is refreshed
in the M2-05 wave update.

Round 2 (DeepSeek probing again) found three more defects in
new code, all fixed with regression tests: derived class
constructors now link `[[Prototype]]` to the superclass
constructor (statics and static `super` inherit through it);
array `length` writes validate uint32-ness per ArraySetLength
(non-uint32 values throw `RangeError` instead of clearing the
array); `Number.prototype.toString(radix)` renders digits
≥ 10 as letters via `from_digit(digit, 36)`. Test262 scratch
score after round-2 fixes: still 148/326.
