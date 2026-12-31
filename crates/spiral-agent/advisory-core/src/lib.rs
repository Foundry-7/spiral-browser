//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Shared Tier 0 advisory core used by both the production
//! `spiral-agent` surface and the standalone advisory voice and
//! evaluation crates under `spikes/`. It holds the structural
//! signals contract, deterministic facts, classifier and claim
//! verifier, the synthetic corpus and gates, the provenance-
//! labelled model-choice data, and the facts-only escalation
//! payload type. Nothing here performs egress or model calls.

pub mod advisory;
pub mod advisory_classify;
pub mod advisory_corpus;
pub mod advisory_models;
pub mod advisory_payload;
