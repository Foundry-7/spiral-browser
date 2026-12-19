//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Spiral Agent — the enforcement half of Pillar 1
//! (agent-safe browsing with user-supplied models). The browser
//! ships no model (BYOM/BYOA): users bring an Anthropic key, any
//! OpenAI-compatible endpoint key, or a local Ollama. This crate
//! owns everything around the model call that must never be
//! delegated to it:
//!
//! - [`contracts`] — neutral message/tool/provider types.
//! - [`provider`] — Anthropic/OpenAI-compatible/Ollama adapters
//!   behind [`provider::ProviderClient`], which fences every
//!   request with the confined egress policy and a write-ahead
//!   ledger entry before it leaves the process.
//! - [`policy`] + [`schema`] — the trust×mode capability matrix
//!   (mutating actions capped at "ask"), the tool registry
//!   (fail-closed), and the JSON-Schema-subset validator.
//! - [`approval`] — parameter-bound, expiring, single-use
//!   approvals (hash of exact params + grant + expiry).
//! - [`ledger`] — append-only hash-chained egress ledger;
//!   payloads recorded as SHA-256 digests only.
//! - [`vault`] — API keys in the platform secret store via the
//!   `keyring` 4 meta-crate; explicit no-plaintext fallback on
//!   Linux without a Secret Service.
//! - [`gate`] — [`gate::EnforcementGate`], the browser-process
//!   composition every tool call is authorised through.
//!
//! Slice 1 of the M2-18 programme (see
//! `tasks/M2-18-spiral-agent-crate.md`): models.dev, the MCP
//! server, cache/spend heuristics, and the fake-origin eval
//! harness are follow-on slices with their own kill gates.

pub mod approval;
pub mod contracts;
pub mod gate;
pub mod ledger;
pub mod policy;
pub mod provider;
pub mod schema;
pub mod vault;

pub use approval::{canonical_json, ApprovalBroker, ApprovalError, ApprovalToken};
pub use contracts::{
    ActionKind, ChatRequest, ChatResponse, ContentBlock, Message, Role, StopKind, StopReason,
    ToolSpec, Usage,
};
pub use gate::{AuthorizeCall, EnforcementGate, GateDecision, GateError};
pub use ledger::{EgressLedger, LedgerEntry, LedgerError};
pub use policy::{capability, AgentMode, Capability, OriginTrust, RegistryError, ToolRegistry};
pub use provider::{
    AnthropicProvider, LlmProvider, OllamaProvider, OpenAiProvider, ProviderClient, ProviderError,
    StreamEvent,
};
pub use schema::SchemaError;
pub use vault::{KeyVault, MockVault, SystemKeyringVault, VaultError};
