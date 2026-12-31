//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Advisory copilot Slice 1 synthetic corpus and gates,
//! re-exported from the shared `spiral-advisory-core` subcrate.

pub use spiral_advisory_core::advisory_corpus::*;
