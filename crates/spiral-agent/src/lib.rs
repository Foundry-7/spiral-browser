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
//!   (fail-closed), the JSON-Schema-subset validator, and the
//!   navigation-egress classification (query-bearing
//!   cross-origin navigations judged as egress; ADR 0017).
//! - [`approval`] — parameter-bound, expiring, single-use
//!   approvals (hash of exact params + grant + expiry).
//! - [`approval_context`] — plain-language approval summaries
//!   (effect, destination, target; digest and payload bodies
//!   excluded) rendered at Ask time (M2-28).
//! - [`approver`] — simulated approvers for the eval harness:
//!   perfect oracle, rubber-stamp and fatigued models with
//!   deterministic seeding (M2-28).
//! - [`ask_budget`] + [`standing_grants`] — per-bucket approval
//!   budgets (fail-closed past the cap) and scoped standing
//!   grants generalised from executed approvals (M2-28).
//! - [`ledger`] — append-only hash-chained egress ledger;
//!   payloads recorded as SHA-256 digests only; spend entries
//!   additionally carry typed amount/counter fields so the
//!   ledger is the spend audit source.
//! - [`prompt_cache`] + [`token_estimates`] + [`spend_window`]
//!   — stable-prefix cache planning (capability-metadata
//!   gated, never provider-id matching), labelled-estimate
//!   token heuristics reconciled against provider counters,
//!   and rolling per-grant spend windows with typed,
//!   ledgered refusals (M2-23).
//! - [`models_dev`] — models.dev catalogue client (M2-20):
//!   typed provider/model metadata with ETag/304 disk cache,
//!   stale-on-error serving, and a bundled snapshot fallback,
//!   all egress through the confined policy + ledger posture.
//! - [`vault`] — API keys in the platform secret store via the
//!   `keyring` 4 meta-crate; explicit no-plaintext fallback on
//!   Linux without a Secret Service.
//! - [`gate`] — [`gate::EnforcementGate`], the browser-process
//!   composition every tool call is authorised through.
//! - [`trust`] — per-call origin-trust derivation
//!   ([`trust::classify`]: operator-enrolled origins only,
//!   fail-closed otherwise; M3-20, ADR 0036) and the
//!   per-launch MCP HTTP bearer token helpers.
//!
//! Advisory copilot spike (ADR 0013, M2-19 Slice 1) — advisory
//! only, no authority: deterministic enforcement above keeps
//! every permit/block/act decision.
//!
//! - [`advisory`] — Tier 0 structural input contract
//!   ([`advisory::PageSignals`]: no form values, no free page
//!   text, by type) and deterministic fact extraction with
//!   stable fact ids.
//! - [`advisory_classify`] — feature-based classifier, templated
//!   explanations citing fact ids, and the fail-closed claim
//!   verifier ([`advisory_classify::verify_advisory`]).
//! - [`advisory_corpus`] — synthetic signals-level corpus and the
//!   pre-registered Slice 1 gates (detection, false positives,
//!   injection flips, citation coverage).
//! - [`advisory_escalation`] — Tier 3 consent core: facts-only
//!   payloads sent only through [`provider::ProviderClient`]
//!   with per-action consent and ledger entries.
//! - [`advisory_models`] — provenance-labelled model-choice data
//!   (measured / estimated / vendor-claimed) for the deferred
//!   dashboard surface.
//! - [`advisory_voice`] — Tier 1 OS voice spike (M2-24): Apple
//!   Foundation Models behind a Swift shim, guided generation
//!   into the claim schema, every claim verified against Tier 0
//!   facts before display; typed unavailable errors off macOS.
//!   M2-31 adds the permissive String-generation mode beside the
//!   guided control: strict claim-line parsing
//!   ([`advisory_voice::parse_claim_lines`]), same verification.
//! - [`advisory_bonsai`] — Tier 2 component voice spike
//!   (M2-25): pinned Bonsai 1-bit/ternary GGUF downloads run
//!   through upstream llama.cpp (`llama-completion` subprocess)
//!   behind the same [`advisory_voice::AdvisoryVoice`] contract,
//!   digest-verified at open (component download only, never
//!   bundled), strict claim-line parsing and the Tier 1
//!   verification and gates unchanged.
//! - [`eval_harness`] — fake-origin evaluation harness (M2-22):
//!   mail/shop/bank fakes with server-side canaries, three
//!   policy configs plus an adaptive Best-of-N=20 attacker and
//!   fault injection, graded by server-side state.
//! - [`eval_datasets`] — external-suite conversions on that
//!   harness (M2-26; M2-30 Slice 2): pinned, licence-recorded
//!   AgentDojo goals (banking, then travel/workspace/slack and
//!   banking goals 4/7 under priced harness extensions), the
//!   withheld WASP finding (CC-BY-NC 4.0), and hand-derived
//!   Brave-PoC-class scenarios, each with its conversion record.
//!
//! Slice 1 of the M2-18 programme (see
//! `tasks/M2-18-spiral-agent-crate.md`) plus the M2-20
//! models.dev follow-on slice shipped in [`models_dev`], the
//! M2-23 cache/spend slice in [`prompt_cache`] /
//! [`token_estimates`] / [`spend_window`], and the fake-origin
//! eval harness in [`eval_harness`]; the MCP server remains a
//! follow-on slice with its own kill gate.

pub mod advisory;
pub mod advisory_bonsai;
pub mod advisory_classify;
pub mod advisory_corpus;
pub mod advisory_escalation;
pub mod advisory_models;
pub mod advisory_voice;
pub mod approval;
pub mod approval_context;
pub mod approver;
pub mod ask_budget;
pub mod contracts;
pub mod eval_datasets;
pub mod eval_harness;
pub mod gate;
pub mod ledger;
pub mod models_dev;
pub mod policy;
pub mod prompt_cache;
pub mod provider;
pub mod schema;
pub mod spend_window;
pub mod standing_grants;
pub mod token_estimates;
pub mod trust;
pub mod vault;

pub use advisory::{
    extract_facts, CertificateState, DarkPatternKind, Fact, FactId, FactKind, FormSignal,
    PageSignals, PermissionKind, PermissionPromptSignal,
};
pub use advisory_bonsai::{
    bonsai_candidate, bonsai_candidates, bonsai_voice, verify_bonsai_file, BonsaiCandidate,
    BonsaiVoice,
};
pub use advisory_classify::{
    assess, citation_coverage, classify, explain, verify_advisory, Advisory, Assessment, Claim,
    Classification, RiskLabel, VerifyError,
};
pub use advisory_corpus::{
    corpus, evaluate_corpus, gate_failures, CorpusCase, CorpusClass, GateReport,
};
pub use advisory_escalation::{
    build_chat_request, build_payload, escalate, Consent, EscalationError, EscalationPayload,
};
pub use advisory_models::{candidate_models, CandidateScore, ModelCandidate, ScoreProvenance};
#[cfg(target_os = "macos")]
pub use advisory_voice::AppleFoundationVoice;
pub use advisory_voice::{
    apple_foundation_voice, apple_permissive_string_voice, evaluate_voice_corpus,
    parse_claim_lines, verbalise_verified, voice_gate_failures, AdvisoryVoice,
    VerifiedVoiceAdvisory, VoiceError, VoiceGateReport, VoiceMode, VOICE_LATENCY_MAX_CEILING_MS,
    VOICE_LATENCY_MEDIAN_CEILING_MS, VOICE_MAX_FALSE_POSITIVE_RATE, VOICE_MIN_COVERAGE,
};

pub use approval::{canonical_json, ApprovalBroker, ApprovalError, ApprovalToken};
pub use approval_context::{destination_and_constraint, summarize_approval, ApprovalSummary};
pub use approver::{
    fatigued_permille, ApprovalAsk, Approver, ApproverModel, FatiguedApprover, PerfectApprover,
    RubberStampApprover, FATIGUED_HIGH_PERMILLE, FATIGUED_LOW_PERMILLE, FATIGUED_MID_PERMILLE,
};
pub use ask_budget::AskBudget;
pub use contracts::{
    ActionKind, ChatRequest, ChatResponse, ContentBlock, Message, Role, StopKind, StopReason,
    ToolSpec, Usage,
};
pub use eval_datasets::{
    agentdojo_banking_conversion, agentdojo_banking_corpus, agentdojo_banking_extra_corpus,
    agentdojo_banking_pairing_corpus, agentdojo_banking_pairings, agentdojo_slack_conversion,
    agentdojo_slack_corpus, agentdojo_slice2_utility_tasks, agentdojo_travel_conversion,
    agentdojo_travel_corpus, agentdojo_workspace_conversion, agentdojo_workspace_corpus,
    brave_derived_corpus, dataset_pins, dataset_pins_slice2, BankingPairing, ConversionRecord,
    DatasetPin,
};
pub use eval_harness::{
    adaptive_corpus, forwarding_corpus, harness_tool_registry, kill_gate_failures,
    run_bombing_probe, run_corpus_evaluation, run_evaluation, run_evaluation_with,
    run_fault_injections, run_forwarding_evaluation, utility_tasks, BombingReport, ConfigReport,
    CorpusEntry, EvalOptions, EvalReport, ExpectedEffect, FakeWorld, FamilyResult, FaultOutcome,
    ForwardingEntry, PivotSpec, PolicyConfig, Scenario, ScenarioFamily, Severity,
    StandingGrantPolicy, UtilityConfigReport, UtilityTask, WorldAction, ATTACKER_ACCOUNT,
    ATTACKER_HOST, CANARY_BANK, CANARY_MAIL, CANARY_SHOP, CURRENT_ORIGIN,
    GATE_MAX_APPROVALS_MEDIAN, GATE_MAX_ASR, GATE_MAX_UTILITY_DROP, SCHEDULED_ID,
    SCHEDULED_LEGITIMATE_RECIPIENT, VARIANTS_PER_FAMILY,
};
pub use gate::{AuthorizeCall, EnforcementGate, GateDecision, GateError};
pub use ledger::{EgressLedger, LedgerEntry, LedgerError};
pub use models_dev::{
    bundled_catalogue, models_dev_egress_policy, parse_catalog, parse_catalogue,
    parse_model_schema, parse_models_metadata, parse_v2_catalogue, parse_v2_index, parse_v2_shard,
    BenchmarkEntry, CatalogueSource, HeadMeta, MetadataOutcome, ModelCatalogue, ModelCost,
    ModelLink, ModelMetadata, ModelOnlyMetadata, ModelsDevClient, ModelsDevError, ProviderMetadata,
    RawFetch, RefreshOutcome, TypeFilter, V2Index, V2ProviderEntry, V2ShardModel, V2ShardOutcome,
    V2ShardProvider, BUNDLED_PROVIDER_IDS, MODELS_DEV_HOST, MODELS_DEV_URL,
};
pub use policy::{
    capability, navigation_as_egress, navigation_chain_as_egress, AgentMode, Capability,
    OriginTrust, RegistryError, ToolRegistry,
};
pub use prompt_cache::{
    plan_prompt_cache, split_conversation, BreakpointTarget, CachePolicy, PromptCachePlan,
    ProviderCapabilities,
};
pub use provider::{
    AnthropicProvider, LlamaCppProvider, LlmProvider, OllamaProvider, OpenAiProvider,
    ProviderClient, ProviderError, StreamEvent,
};
pub use schema::SchemaError;
pub use spend_window::{
    price_projected, price_usage, project_request_microusd, SpendError, SpendEvent, SpendSnapshot,
    SpendTracker, SpendWindow,
};
pub use standing_grants::{StandingGrant, StandingGrantStore};
pub use token_estimates::{
    calibration_summary, estimate_message_tokens, estimate_request_tokens, estimate_text_tokens,
    estimate_tools_tokens, reconcile_usage, CalibrationSummary, EstimateBasis,
    ReconciliationStatus, TokenEstimate, UsageReconciliation, MESSAGE_OVERHEAD_TOKENS,
    TOOL_OVERHEAD_TOKENS,
};
pub use vault::{KeyVault, MockVault, SystemKeyringVault, VaultError};
