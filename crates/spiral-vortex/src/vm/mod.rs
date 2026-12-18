//! Execution engines for the Vortex JavaScript engine.
//!
//! - `interpreter` — the tree-walking evaluator (fallback and
//!   `ExecMode::TreeOnly` differential reference).
//! - `bytecode` — the M2-06 chunk format: register-style op
//!   encoding, wire encode/decode, verifier, per-site feedback.
//! - `compiler` — AST → bytecode for the supported subset;
//!   unsupported constructs fall back to the tree-walker for
//!   the whole unit.
//! - `stack_vm` — the bytecode executor, delegating environment,
//!   call, and property semantics to the interpreter.
//! - Future: `jit` — Cranelift-based baseline JIT, deferred by
//!   ADR 0014 (M2-15 spike): local slots closed the measured
//!   loop-shaped gap, so no JIT ships until a workload profiles
//!   as codegen-bound again.

pub mod bytecode;
pub mod compiler;
pub mod interpreter;
pub mod stack_vm;
