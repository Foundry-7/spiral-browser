//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Advisory copilot Tier 0 surface re-exported from the shared
//! `spiral-advisory-core` subcrate. See that crate for the
//! structural signals contract, deterministic fact extraction,
//! classifier, corpus gates, model-choice data and facts-only
//! payload.

pub use spiral_advisory_core::advisory::*;
