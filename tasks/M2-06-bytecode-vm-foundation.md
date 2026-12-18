---
id: M2-06
title: Bytecode VM foundation — format, verifier, stack VM, inline caches
status: claimed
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
