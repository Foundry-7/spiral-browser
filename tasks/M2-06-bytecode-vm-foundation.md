---
id: M2-06
title: Bytecode VM foundation — format, verifier, stack VM, inline caches
status: done
branch: task/M2-06
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-02
owns:
  - docs/research/
  - crates/spiral-vortex/src/vm/
  - crates/spiral-vortex/src/ast/
  - crates/spiral-vortex/src/value/
  - crates/spiral-vortex/src/runtime/
  - crates/spiral-vortex/src/lib.rs
  - crates/spiral-vortex/Cargo.toml
accept:
  - "cargo test -p spiral-vortex"
  - "just check"
---

# M2-06 — Bytecode VM foundation — format, verifier, stack VM, inline caches

The prerequisite for every JIT option: register-opcode bytecode format (JIT-friendly), verifier, stack-based interpreter replacing the tree-walker behind the same vortex_eval surface, per-site feedback and inline caches, frame materialization points for future deopt, and a differential test mode (bytecode vs tree-walker). Test262 smoke must hold or improve; GC types move onto the execution path or are explicitly deferred with a recorded reason. This task also owns the profile corpus artefact (p95 long-task times + profile shape on the M1 corpus) that the M2-15 JIT spike gates on — recorded under docs/research/.

## Result

Bytecode VM foundation landed in `crates/spiral-vortex/src/vm/`
(`bytecode.rs`, `compiler.rs`, `stack_vm.rs`), wired behind
the same `vortex_eval`/`Vortex::execute` surface with
per-unit tree-walker fallback. Implemented directly by the
orchestrator in the claimed worktree after the dispatched
run stopped post-survey without edits (recorded here for
honesty; branch/PR are the dispatcher's claim).

What changed:

- **Format** (`vm/bytecode.rs`): versioned wire encoding
  (`SPBC` magic + version, register-style opcode bytes with
  fixed-width operands, constant pool), `decode`, and a
  verifier (jump targets, constant/template indices,
  abstract stack-depth interpretation with mismatch
  detection). `CompiledFunction` pairs a chunk with
  persistent per-site feedback (execution counts, inline-cache
  hits/misses); it is compiled once at function creation and
  rides in `UserFunction` (new `compiled` field), so feedback
  survives across calls. Frame materialisation is a first
  class op (`Materialize`) plus `MaterializedFrame` snapshots
  for future deopt/JIT resume.
- **Compiler** (`vm/compiler.rs`): literals, identifiers,
  `this`, binary/unary/logical/conditional/sequence/update
  expressions, member access, plain/method/`new` calls,
  plain array/object literals, template literals, plain and
  compound assignment, blocks with env scopes, `if`, classic
  `for`, `while`, `do…while`, unlabelled break/continue,
  `return`, identifier-pattern declarations, and top-level
  function declarations (closures over the shared captured
  environment). Everything else (classes, `try`, `switch`,
  `for…of`/`for…in`, destructuring, labelled jumps, spread,
  computed object keys, accessors, `throw`/`delete`,
  `await`/`yield`, `super`, function/arrow expressions,
  block-level function declarations, let/const loop heads)
  returns `Unsupported` and the *whole unit* (script or
  function body) falls back to the tree-walker — never a
  mix, so semantics cannot diverge mid-unit.
- **Stack VM** (`vm/stack_vm.rs`): executes chunks delegating
  environment, call, construction, and property semantics to
  the interpreter (identical observable behaviour by
  construction), with `GetProp` inline caches validated
  against the holder's current own descriptor.
  `ExecMode::{Auto, TreeOnly}` on the interpreter plus
  `eval_differential` (fresh interpreters per engine) is the
  differential test mode.
- **Integration** (`vm/interpreter.rs`): scripts compile in
  `run_inner`; block function bodies compile at
  function-value creation and execute in
  `run_user_function_full` when present. Async functions,
  class-field constructors, and expression bodies stay on
  the tree-walker.

Recorded deviations / deferred items:

- **Wire format v1 does not encode function templates**
  (AST bodies); `encode` fails on chunks carrying them.
  Executable chunks in memory are unaffected; persistent
  template serialisation is future work.
- **GC types deferred, with reason:** execution stays on
  the M2-05 shared-`Rc` object/environment model because
  Proxy/Promise/class identity semantics depend on it;
  moving the arena GC onto the execution path needs a
  handle redesign across value/object/vm. Recorded here
  per the task's deferral clause; the bytecode frame
  (`MaterializedFrame`) is the seam a later GC/JIT
  integration would use.
- **VM is not yet faster than the tree-walker** on
  loop/object shapes (~19–22% behind; fib/string at
  parity) — name-based environment access dominates.
  Measured numbers, corpus, and the local-slots next step
  are recorded in `docs/research/2026-12-profile-corpus.md`,
  which also carries the M2-15 gate recommendation (slots
  before JIT).

Verification (all run on this head):

- `cargo test -p spiral-vortex` — 164 unit + 38 integration
  passed, 1 ignored (profile bench). New tests: wire
  roundtrip + verifier rejections, compiler subset/
  unsupported matrix, differential corpus (arithmetic,
  loops, recursion, objects/methods, closures, completion
  semantics) asserting VM == tree-walker.

Cross-vendor review round 1 (DeepSeek) died pre-verdict on a
permission reject, but its scratch differential probes found
five defects before dying — all fixed and regression-tested
here: plain calls passed the caller's `this` instead of
`undefined`; `~` used arithmetic negation instead of ToInt32;
let/const globals were mirrored onto `globalThis`; script
completion values went stale after non-expression statements
(declarations, blocks, untaken branches, breaks); and the
compiler panicked (subtract overflow) on break/continue
inside blocks. Functions are now compiled once at creation
(`UserFunction.compiled`) instead of keyed per call, which
also fixed a per-call `Debug`-format cache key that made
`fib(18)` ~2× slower than the tree-walker. Round 2 fixed the
reviewer's three notes (`JumpIfNotNullish` pops its tested
copy — currently unreachable because the lexer never emits
`QuestionQuestion`, a pre-existing parser gap worth its own
fix — verifier `SetProp` depth, `Materialize` emitted at unit
entry). Round 3 caught `continue` not resetting the script
completion slot on the final iteration; fixed like `break`
(with differential tests for for/while/do-while final-touch
continues). The `??` nullish path stays unreachable until
the lexer learns the token.
- Test262 smoke gate (scratch harness copy, deleted after):
  **148/326 = 45.4%**, identical per-area to the M2-05
  numbers — holds, no regression. (The tracked
  `tests/test262-smoke/baseline.tsv` in this tree still
  reads 37/326; the refreshed 148/326 baseline lands with
  the M2-05 wave update, PR #42.)
- `just check` — ALL GREEN (fmt, workspace clippy
  `-D warnings`, workspace tests, build, orphan audit,
  tool-coverage, doc-drift).
- Profile corpus artefact measured (Apple M5, 16 GiB,
  debug): fib(18) tree 46.7 ms / VM 49.4 ms p50;
  loop-sum-200k 406.5 / 496.3 ms; string-build-20k
  76.0 / 76.7 ms; object-churn-20k 52.9 / 62.9 ms.
