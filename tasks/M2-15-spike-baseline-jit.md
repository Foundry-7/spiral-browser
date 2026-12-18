---
id: M2-15
title: "SPIKE: Cranelift baseline JIT with differential fuzzing"
status: claimed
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
