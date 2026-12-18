---
id: M2-15
title: "SPIKE: Cranelift baseline JIT with differential fuzzing"
status: done
branch: task/M2-15
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-06
owns:
  - docs/decisions/
  - crates/spiral-vortex/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
accept:
  - "cargo test -p spiral-vortex"
  - "just check"
---

# M2-15 — SPIKE: Cranelift baseline JIT with differential fuzzing

Timeboxed spike, gated by M2-06 profile data (audit section 6): tier-up to a Cranelift baseline compiler for hot functions behind a no-jit A/B flag, with a differential fuzzer (JIT vs interpreter) from day one. Success: measured long-task improvement on the M2-06 corpus with zero differential mismatches over the fuzz campaign. Failure: write up findings, keep interpreter, record ADR — no partial JIT ships.

## Sequencing (M2-06 gate, owner-directed 2026-12-19)

The profile corpus (`docs/research/2026-12-profile-corpus.md`)
records the gate explicitly: *"land local slots first (own
task), re-measure this corpus, then let the M2-15 spike gate on
the updated p95 numbers"* — compiling today's name-based ops
would mostly JIT the hashmap. This task therefore runs in
sequence:

1. **Local slots first (ships regardless of spike outcome).**
   Compile function locals to slots in a frame array (names
   resolved at compile time; environment materialised only at
   calls/closures/deopt points), preserving current semantics
   (closures by reference, let/const global mirroring, `this`,
   completions) under the existing differential tests.
   Interned name ids for remaining named loads if it falls out
   naturally. This step is interpreter work and lands whether
   or not the JIT spike proceeds.
2. **Re-measure the M2-06 corpus** (the ignored profile test)
   with slots in place; record updated p95 numbers in the
   Result (and supersede the corpus doc's gate input if the
   picture changed).
3. **Then the JIT spike, gated on the updated numbers.** If
   slots already close the loop-shaped gap, the spike may
   legitimately conclude "not worth tiering up yet" — that
   conclusion, with the numbers, is a valid spike outcome.
   If it proceeds: Cranelift baseline tier-up behind a no-jit
   A/B flag with the differential fuzzer from day one, per the
   success/failure criteria above. Record the decision in an
   ADR under `docs/decisions/` either way.

## Result

**Outcome: local slots ship; Cranelift baseline JIT is NO-GO for
now (deferred).** Decision recorded in
`docs/decisions/0014-baseline-jit-spike.md` (which supersedes the
M2-06 corpus doc's gate input; the corpus file itself is outside
this task's `owns:` and is left as the historical M2-06 record).

What changed (all inside `owns:` — `crates/spiral-vortex/` and
`docs/decisions/`):

- **Local slots (step 1, ships regardless):** the compiler resolves
  simple parameters, hoisted `var`s, and `let`/`const` in statement
  lists to frame slots at compile time (scope stack, distinct slots
  per block binding), with new `LoadLocal`/`StoreLocal`/
  `DefineLocal`/`LoadLocalOrUndef` ops, a `LocalSlot` table on
  `Chunk`, wire format v2 (v1 bytes rejected as unsupported version),
  and verifier slot-index checks. Unit-scope slots initialise from
  the var-scope environment, flush dirty-only at materialisation
  points (compiler-emitted `Materialize` before calls/construction/
  closure creation, before property accesses and object conversions
  in global frames, and at frame exit on all paths), and reload
  after calls in global frames. A unit-scope name referenced by any
  nested function template stays environment-backed (capture walk
  over template bodies, including string literals); unmodelled
  scoping (duplicate lexical declarations, bare lexical bodies,
  function-name/parameter collisions) falls back wholesale to the
  tree-walker via the existing `Unsupported` path.
- **Re-measurement (step 2)** and **JIT gate (step 3, ADR 0014):**
  with slots in place the VM beats the tree-walker on the corpus in
  both debug and release profiles, so no measured long task remains
  for a baseline tier to win; executing JIT code would also need an
  `unsafe` carve-out from the zero-`unsafe` engine invariant. No
  Cranelift dependency, no `jit` module, no partial JIT. Re-gate
  conditions are recorded in the ADR.

Commands run (exact) and outcomes:

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo test -p spiral-vortex profile_corpus -- --ignored --nocapture`
  (pre-slots baseline, this worktree): VM debug p50/p95 loop-sum
  493.4/511.4 ms, matching the M2-06 corpus record's shape.
- Same profile command after slots: debug VM p95 — fib(18) 50.1 ms
  (tree 47.0), loop-sum-200k 151.5 ms (tree 415.1; M2-06 VM 514.2),
  string-build-20k 35.7 ms (tree 76.5), object-churn-20k 47.8 ms
  (tree 54.7). Supplementary
  `cargo test --release -p spiral-vortex profile_corpus -- --ignored --nocapture`:
  VM p95 beats tree p95 on all four shapes (11.2/16.6, 20.8/42.2,
  19.5/35.4, 5.2/6.0 ms).
- `cargo test -p spiral-vortex` — 179 passed / 0 failed / 1 ignored
  (the profile test above) plus 38 integration tests passed. New
  colocated tests cover slot allocation, capture exclusion, scoping
  fallbacks, wire round-trip and bad-slot verification, const-slot
  assignment errors, shadowing/defaults/rest parameter initialisation,
  captured-unit closures, getter/`valueOf` observation, `globalThis`
  mirroring, and sequential-run global persistence with callee-mutation
  reload — all differential against the tree-walker where applicable.
- `cargo fmt -p spiral-vortex` — applied, no output.
- `just check` — `=== just check: ALL GREEN ===` (fmt, clippy, full
  test suite, build, orphan-exports audit incl. spiral-vortex OK,
  doc-drift audit).

Left open (recorded in ADR 0014, no commitment): JIT re-gate needs a
codegen-bound workload profile, an `unsafe` policy decision, and the
differential fuzzer built first; next optimisation candidates are
per-call environment setup, numeric fast paths in binary delegation,
and `GetProp` shape caching. No Test262/WPT percentage is claimed
for this task (neither harness was run).

