# ADR 0014 — Baseline JIT spike outcome: local slots ship, Cranelift tier-up deferred

- **Date:** 2026-12-19
- **Status:** Accepted (spike outcome recorded by M2-15; no partial JIT ships)
- **Task:** M2-15 (this PR implements the slots and records this outcome)
- **Evidence:** M2-06 profile corpus
  (`docs/research/2026-12-profile-corpus.md`) for the gate input;
  re-measurement tables below from the same ignored profile test
  (`cargo test -p spiral-vortex profile_corpus -- --ignored --nocapture`),
  Apple M5, Darwin 27.0.0, 2026-12-19, method unchanged from the
  corpus record (15 runs per script per engine, fresh interpreter
  per run).

## Context

The M2-06 bytecode VM profile recorded the JIT gate explicitly:
call-shaped work at parity, name-heavy loops ~19–22% behind the
tree-walker (longest corpus task: loop-sum-200k at debug p95
≈411 ms tree / ≈514 ms VM), with the bottleneck named as
`HashMap<String>` environment access per `LoadName`/`StoreName`.
The recorded recommendation was to land local slots first — compiling
name-based ops to machine code would mostly JIT the hashmap — then
re-measure and let the M2-15 spike gate on updated numbers. The
spike's pre-registered success criteria were a measured long-task
improvement on the M2-06 corpus with zero differential mismatches
over a JIT-vs-interpreter fuzz campaign; its failure outcome was
"write up findings, keep the interpreter, record an ADR — no partial
JIT ships".

## What shipped first: local slots

Function and script locals now compile to slots in a frame array
(M2-15, in this PR):

- The compiler resolves simple parameters, hoisted `var`s, and
  `let`/`const` in statement lists to slot indices at compile time
  (new `LoadLocal`/`StoreLocal`/`DefineLocal`/`LoadLocalOrUndef` ops;
  wire format v2). Block scopes get distinct slots per binding, so
  shadowing a unit `var` with a block `let` is modelled exactly.
- Unit-scope slots initialise from the var-scope environment at
  frame entry (parameters and hoisted vars are already bound there
  by the interpreter, preserving defaults/rest/destructuring), flush
  back at materialisation points (compiler-emitted `Materialize`
  before calls, construction, and closure creation; before property
  accesses and object-to-primitive conversions in global frames,
  where `globalThis` observation matters; and at frame exit on every
  path), and reload after calls in global
  frames. Flushes are dirty-filtered: only slots written since the
  last flush are written back.
- A unit-scope name referenced by any nested function template in
  the unit is not slotted at all. It stays environment-backed, so
  closures observe it by reference exactly as on the tree-walker.
  Scoping shapes the slot table cannot model (duplicate lexical
  declarations, bare `let`/`const` statement bodies, function-declaration
  names colliding with parameters/`var`s) yield `Unsupported` and the
  whole unit falls back to the tree-walker, as before.
- Semantics preserved and pinned by colocated differential tests
  (VM vs tree-walker): closures by reference (including captured
  unit `let`), `let`/`const` global non-mirroring vs `var`
  `globalThis` mirroring, `this`, completions, const-assignment
  errors, callee mutation of globals across sequential runs on one
  interpreter, and getter/`valueOf` observation of captured names.

## Re-measurement (the gate input, updated)

Debug test profile, wall time (same method as the corpus record).
M2-06 (pre-slots) numbers are the corpus record's; M2-15 numbers are
from this PR's re-run:

| Script | Tree p95 | VM p95 (M2-06) | VM p95 (M2-15 slots) |
|---|---|---|---|
| fib(18) | 47.0 ms | 49.9 ms | 50.1 ms |
| loop-sum-200k | 415.1 ms | 514.2 ms | 151.5 ms |
| string-build-20k | 76.5 ms | 80.0 ms | 35.7 ms |
| object-churn-20k | 54.7 ms | 64.6 ms | 47.8 ms |

The loop-shaped gap is closed and reversed: the VM is now the
fastest engine on the corpus in debug (loop-sum −70% vs its own
pre-slots p95, 2.7× the tree-walker; string-build 2.1×; object-churn
1.15×; fib at parity within noise). A supplementary release-profile
run of the same test agrees: VM p95 beats tree p95 on all four
shapes (fib 11.2 vs 16.6 ms, loop-sum 20.8 vs 42.2 ms, string-build
19.5 vs 35.4 ms, object-churn 5.2 vs 6.0 ms).

## Decision

1. **Local slots ship.** They are the recorded pre-JIT step, they
   attack the measured bottleneck directly, and they land whether or
   not any JIT ever does. This is the interpreter work of M2-15.
2. **The Cranelift baseline JIT is NO-GO for now (deferred, not
   abandoned).** With slots in place there is no measured long task
   left for a baseline tier to win on this corpus: the VM already
   beats the tree-walker everywhere the corpus measures. What a JIT
   would still have to pay for is the interpreter delegation the VM
   is built on — binary operations, calls, property access, and
   construction all delegate to tree-walker semantics — so a
   Cranelift tier-up would either reproduce that cost in machine
   code or reimplement those semantics natively, a large surface
   whose differential-fuzzing campaign (the spike's zero-mismatch
   criterion) has no measured headroom to justify it today.
   Executing JIT-generated code also requires `unsafe`, and engine
   crates currently carry zero `unsafe` (AGENTS.md §6); carving that
   exception needs its own decision with a workload that profiles
   as codegen-bound, which this corpus no longer shows.
3. **No partial JIT ships.** No Cranelift dependency, no `jit` module,
   no feature flag. The bytecode is already register-style encoded
   with a verifier and materialisation points, so a future tier-up
   starts from the slot-based instruction stream, not from today's
   name-based ops.

Re-gate conditions for revisiting: a workload (e.g. a
Speedometer-class corpus once a harness exists, or larger real-page
scripts) profiles as hot-function/codegen-bound in release builds
with the slot VM as the baseline to beat; an `unsafe` policy decision
for JIT code emission is recorded; and the differential fuzzer
(JIT vs VM vs tree-walker, built on the existing `eval_differential`
harness) runs from day one. Until then, engine optimisation effort
goes to the remaining delegation costs the profile now points at
(per-call environment setup in `run_user_function_full`/
`bind_parameters`/`hoist_vars`, numeric fast paths in binary-op
delegation, and `GetProp` shape caching beyond the current
last-value inline cache) — candidates, not commitments.

## Consequences

- M2-15 closes as "slots ship, JIT deferred": the failure-outcome
  path of the spike (findings + ADR, interpreter and VM kept, no
  partial JIT) taken for the JIT half, with the slots half landing
  as sequenced. The M2-06 corpus doc's gate recommendation is
  superseded by this ADR's updated numbers (the corpus file itself
  is outside this task's `owns:` and is left as the historical
  M2-06 record).
- Wire format v2 is a breaking change by design: v1 bytes are
  rejected as an unsupported version. No persisted chunks exist
  (templates were never wire-encoded in v1 either).
- `STATE.md`/`PLAN.md` gate-status updates are the orchestrator's
  wave edit, per task-loop rules; this ADR is the record they
  summarise.

## Wiring

Implemented by task M2-15 in this PR: local slots in
`crates/spiral-vortex/src/vm/compiler.rs` (scope stack, capture
analysis, slot allocation), `vm/bytecode.rs` (slot ops, `LocalSlot`
table, wire v2, verifier checks), `vm/stack_vm.rs` (frame slot
array, dirty-tracked flush/reload, snapshot carries slots), and
`vm/interpreter.rs` (own-local lookup, flush/reload delegation,
`compile_function` now receives parameters). Verification:
`cargo test -p spiral-vortex` (179 unit + 38 integration tests,
including the new colocated slot/capture/differential tests),
the ignored profile corpus re-run above (debug and release), and
`just check`.
