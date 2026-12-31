//! Provenance (ADR-0009): original Spiral work written for the
//! advisory voice spikes (M2-24/M2-25/M2-31; ADRs 0024/0025/0026).
//!
//! The voice implementations, corpus gates and measurement
//! entry points live in the standalone spike crates under
//! `spikes/advisory-tier1/` and `spikes/advisory-tier2/`; this
//! module re-exports only what the browser's `AgentRuntime`
//! surface reaches (ADR 0025/0026 kept the decided voice
//! infrastructure reachable without granting it authority).

pub use advisory_tier1::*;
