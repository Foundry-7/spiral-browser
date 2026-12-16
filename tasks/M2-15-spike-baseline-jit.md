---
id: M2-15
title: "SPIKE: Cranelift baseline JIT with differential fuzzing"
status: todo
branch:
agent:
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
