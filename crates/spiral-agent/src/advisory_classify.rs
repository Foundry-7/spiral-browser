//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Advisory copilot classifier and claim verifier, re-exported
//! from the shared `spiral-advisory-core` subcrate.

pub use spiral_advisory_core::advisory_classify::*;
