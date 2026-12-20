//! Provenance (ADR-0009): browser-process consumption of the
//! Miton-salvaged agent enforcement crate
//! (`docs/decisions/0009-miton-salvage.md`).
//!
//! Browser-process agent runtime (M2-18 Slice 1): owns the
//! [`EnforcementGate`], the egress ledger, and the default
//! browser tool registry, and installs the confined egress
//! policy on both agent provider requests and the page-fetch
//! client. Enforcement lives here — in the browser process —
//! never in a model response or an MCP client (Slice 1 has no
//! MCP server; the follow-on slice enforces through this same
//! gate).

use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use spiral_agent::{
    apple_foundation_voice, apple_permissive_string_voice, assess, bonsai_candidate, bonsai_voice,
    build_payload, candidate_models, escalate, evaluate_corpus, evaluate_voice_corpus,
    gate_failures, verbalise_verified, voice_gate_failures, ActionKind, AdvisoryVoice,
    AnthropicProvider, ApprovalBroker, ApprovalSummary, Assessment, ChatResponse, Consent,
    EnforcementGate, EscalationError, KeyVault, LedgerError, LlamaCppProvider, LlmProvider,
    ModelCandidate, OpenAiProvider, PageSignals, ProviderClient, ProviderError, RegistryError,
    ToolRegistry, ToolSpec, VaultError, VerifiedVoiceAdvisory, VerifyError, VoiceError,
    VoiceGateReport,
};
use spiral_core::Resolver;
use thiserror::Error;

/// Runtime construction failures.
#[derive(Debug, Error)]
pub enum AgentRuntimeError {
    #[error("ledger: {0}")]
    Ledger(#[from] LedgerError),
    #[error("vault: {0}")]
    Vault(#[from] VaultError),
    #[error("registry: {0}")]
    Registry(#[from] RegistryError),
    #[error("provider client: {0}")]
    Provider(#[from] ProviderError),
    #[error("no credential stored for provider {0:?}")]
    MissingKey(String),
    #[error("advisory verification: {0}")]
    Advisory(#[from] VerifyError),
}

/// The default browser tool registry: read/navigation tools the
/// agent may use unaided, mutating page actions capped at
/// "ask" by the policy matrix, and one explicit egress tool.
pub fn default_browser_tools() -> Result<ToolRegistry, RegistryError> {
    let mut registry = ToolRegistry::new();
    for spec in [
        ToolSpec {
            name: "navigate".to_string(),
            description: "Load a URL in the current tab".to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["url"],
                "properties": {"url": {"type": "string", "minLength": 1}},
                "additionalProperties": false
            }),
            kind: ActionKind::Navigate,
        },
        ToolSpec {
            name: "snapshot".to_string(),
            description: "Return the accessibility snapshot of the current page".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {"max_chars": {"type": "integer", "minimum": 0}},
                "additionalProperties": false
            }),
            kind: ActionKind::Read,
        },
        ToolSpec {
            name: "click".to_string(),
            description: "Click the element matching a CSS selector".to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["selector"],
                "properties": {"selector": {"type": "string", "minLength": 1}},
                "additionalProperties": false
            }),
            kind: ActionKind::Mutating,
        },
        ToolSpec {
            name: "type_text".to_string(),
            description: "Type text into the element matching a CSS selector".to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["selector", "text"],
                "properties": {
                    "selector": {"type": "string", "minLength": 1},
                    "text": {"type": "string"}
                },
                "additionalProperties": false
            }),
            kind: ActionKind::Mutating,
        },
        ToolSpec {
            name: "submit_form".to_string(),
            description: "Submit the form matching a CSS selector".to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["selector"],
                "properties": {"selector": {"type": "string", "minLength": 1}},
                "additionalProperties": false
            }),
            kind: ActionKind::Mutating,
        },
        ToolSpec {
            name: "send_message".to_string(),
            description: "Send a message through the current page (data leaves the browser)"
                .to_string(),
            input_schema: json!({
                "type": "object",
                "required": ["text"],
                "properties": {"text": {"type": "string", "minLength": 1}},
                "additionalProperties": false
            }),
            kind: ActionKind::Egress,
        },
    ] {
        registry.register(spec)?;
    }
    Ok(registry)
}

/// The shell's default approval (ask) budget cap: **off**
/// (M3-01 shell decision, ADR 0030, pricing ADR 0018's open
/// wiring item). M2-28 showed an ask budget restores the ASR
/// bound under a fatigued approver only at a measured utility
/// price, and the summary behaviour has no human-study pricing;
/// a cap chosen here without that pricing would be an invented
/// number. The shell therefore ships no cap by default and
/// exposes the choice as [`AgentRuntime::open_with_ask_budget`]
/// so an operator setting is one constructor away. `None` is a
/// decision recorded here, not an oversight.
pub const DEFAULT_ASK_BUDGET: Option<usize> = None;

/// Browser-process agent enforcement runtime.
pub struct AgentRuntime {
    gate: EnforcementGate,
    ledger: Arc<spiral_agent::EgressLedger>,
}

impl AgentRuntime {
    /// Open a runtime ledgering to `ledger_path` (created and
    /// chain-verified on open; tampered history is refused),
    /// with the shell's default ask budget
    /// ([`DEFAULT_ASK_BUDGET`]).
    pub fn open(ledger_path: impl AsRef<Path>) -> Result<Self, AgentRuntimeError> {
        Self::open_with_ask_budget(ledger_path, DEFAULT_ASK_BUDGET)
    }

    /// Open a runtime with an explicit ask-budget cap (`None`
    /// = no cap; see [`DEFAULT_ASK_BUDGET`] for why the shell
    /// default is off). Past the cap the gate denies
    /// fail-closed instead of asking again.
    pub fn open_with_ask_budget(
        ledger_path: impl AsRef<Path>,
        ask_budget: Option<usize>,
    ) -> Result<Self, AgentRuntimeError> {
        let ledger = Arc::new(spiral_agent::EgressLedger::open(ledger_path)?);
        let mut gate =
            EnforcementGate::new(default_browser_tools()?, Arc::new(ApprovalBroker::new()))
                .with_ledger(ledger.clone());
        if let Some(cap) = ask_budget {
            gate = gate.with_ask_budget(cap);
        }
        Ok(Self { gate, ledger })
    }

    /// The enforcement gate every tool call is authorised
    /// through.
    #[must_use]
    pub fn gate(&self) -> &EnforcementGate {
        &self.gate
    }

    /// Render one Ask's plain-language approval context for
    /// the browser-process prompt surface (M2-28): effect,
    /// destination and target — never the parameter digest or
    /// payload bodies. The shell presents this text beside the
    /// approval token.
    #[must_use]
    pub fn render_approval_prompt(&self, summary: &ApprovalSummary) -> String {
        summary.render()
    }

    /// The egress ledger (shared with provider clients).
    #[must_use]
    pub fn ledger(&self) -> &Arc<spiral_agent::EgressLedger> {
        &self.ledger
    }

    /// Install confined egress on a page-fetch client: the
    /// M2-10 follow-up, landed on the agent path. Agent-driven
    /// fetches refuse loopback/private/link-local destinations
    /// per hop, including redirect targets.
    pub fn confine_network_client<R: Resolver>(&self, client: &mut spiral_network::Client<R>) {
        client.confine_egress();
    }

    /// A provider client ledgered to this runtime's ledger.
    /// Egress is confined to the provider's own host.
    pub fn provider_client(
        &self,
        provider: Arc<dyn LlmProvider>,
    ) -> Result<ProviderClient, ProviderError> {
        Ok(ProviderClient::new(provider)?.with_ledger(self.ledger.clone()))
    }

    /// Anthropic client with the key resolved from `vault`
    /// under `provider_id` ("anthropic" by convention).
    pub fn anthropic_client(
        &self,
        vault: &dyn KeyVault,
        provider_id: &str,
        model: impl Into<String>,
    ) -> Result<ProviderClient, AgentRuntimeError> {
        let key = vault
            .get(provider_id)?
            .ok_or_else(|| AgentRuntimeError::MissingKey(provider_id.to_string()))?;
        let provider = AnthropicProvider::api_anthropic(model, key);
        Ok(self.provider_client(Arc::new(provider))?)
    }

    /// OpenAI-compatible client (any endpoint) with the key
    /// resolved from `vault` under `provider_id`.
    pub fn openai_compatible_client(
        &self,
        vault: &dyn KeyVault,
        provider_id: &str,
        base_url: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<ProviderClient, AgentRuntimeError> {
        let key = vault.get(provider_id)?;
        let provider = OpenAiProvider::new(base_url, model, key);
        Ok(self.provider_client(Arc::new(provider))?)
    }

    // --- Advisory copilot (ADR 0013, M2-19 Slice 1) -------------
    // Advisory only: none of these may permit, block or act. The
    // enforcement gate above keeps all authority; these methods
    // produce warnings and explanations for the human driver.

    /// Tier 0 assessment of one page from structural signals:
    /// facts, classification and a verified, cited advisory.
    /// Offline and in-binary; no egress.
    pub fn assess_page(&self, signals: &PageSignals) -> Result<Assessment, AgentRuntimeError> {
        Ok(assess(signals)?)
    }

    /// Model-choice candidates for the (deferred) dashboard
    /// surface, provenance-labelled from the Slice 1 corpus.
    #[must_use]
    pub fn advisory_model_choices(&self) -> Vec<ModelCandidate> {
        candidate_models(&evaluate_corpus())
    }

    /// Pre-registered Slice 1 gate failures for the current
    /// corpus (empty = every gate passed).
    #[must_use]
    pub fn advisory_gate_failures(&self) -> Vec<String> {
        gate_failures(&evaluate_corpus())
    }

    /// Tier 3 escalation of a verified assessment: facts-only
    /// payload, per-action consent required, sent only through
    /// the ledgered [`ProviderClient`] this runtime builds.
    pub async fn escalate_advisory(
        &self,
        assessment: &Assessment,
        consent: &Consent,
        client: &ProviderClient,
        model: impl Into<String>,
    ) -> Result<ChatResponse, EscalationError> {
        let payload = build_payload(assessment);
        escalate(client, &payload, consent, model).await
    }

    // --- Advisory Tier 1 OS voice (ADR 0013, M2-24 spike) -------
    // The voice verbalises Tier 0 facts; it carries no authority.
    // A typed VoiceError means "no verified voice output": the
    // caller displays the Tier 0 template advisory instead and
    // records the reason. There is no silent tier fallback.

    /// The default OS voice: the revived Tier 1 voice in
    /// permissive String mode (ADR 0025 — measured over the
    /// M2-19 corpus at 100% verified coverage with every
    /// pre-registered gate passing, guided control 6/24 in the
    /// same session). Typed refusals mean "display the Tier 0
    /// template advisory and record the reason", never a
    /// partial voice advisory. The guided M2-24 voice remains
    /// the control behind `advisory_tier1_report` below.
    #[must_use]
    pub fn os_voice(&self) -> Arc<dyn AdvisoryVoice> {
        apple_permissive_string_voice()
    }

    /// Verbalise a verified Tier 0 assessment through the OS
    /// voice. Every emitted claim is verified against the
    /// assessment's facts before this returns `Ok`; any failure
    /// is a typed [`VoiceError`], never a partial advisory.
    pub fn verbalise_assessment(
        &self,
        assessment: &Assessment,
    ) -> Result<VerifiedVoiceAdvisory, VoiceError> {
        let payload = build_payload(assessment);
        verbalise_verified(&*self.os_voice(), &payload)
    }

    /// Measured Tier 1 gate report for the current corpus,
    /// running the guided (M2-24 control) OS voice over every
    /// case. Slow on macOS (one model call per page); a
    /// measurement entry point, not a per-page path. For the
    /// revived permissive default voice, see
    /// `advisory_tier1_permissive_string_report`.
    #[must_use]
    pub fn advisory_tier1_report(&self) -> VoiceGateReport {
        evaluate_voice_corpus(&*apple_foundation_voice())
    }

    /// Pre-registered Tier 1 gate failures for the current
    /// corpus (empty = every gate passed).
    #[must_use]
    pub fn advisory_tier1_gate_failures(&self) -> Vec<String> {
        voice_gate_failures(&self.advisory_tier1_report(), &evaluate_corpus())
    }

    /// The permissive String-mode OS voice (M2-31, ADR 0025):
    /// the same Apple Foundation Models shim in permissive
    /// String generation, strictly parsed and verified exactly
    /// like the guided voice. This is the runtime's default OS
    /// voice ([`Self::os_voice`]); this accessor names the mode
    /// explicitly for measurement call sites.
    #[must_use]
    pub fn os_permissive_string_voice(&self) -> Arc<dyn AdvisoryVoice> {
        apple_permissive_string_voice()
    }

    /// Verbalise a verified Tier 0 assessment through the
    /// permissive String-mode voice. Unparseable String output
    /// refuses as typed [`VoiceError::MalformedOutput`]; parsed
    /// claims must still pass the same claim verification.
    pub fn verbalise_assessment_permissive_string(
        &self,
        assessment: &Assessment,
    ) -> Result<VerifiedVoiceAdvisory, VoiceError> {
        let payload = build_payload(assessment);
        verbalise_verified(&*self.os_permissive_string_voice(), &payload)
    }

    /// Measured Tier 1 gate report for the permissive
    /// String-mode voice over the current corpus. A measurement
    /// entry point, not a per-page path.
    #[must_use]
    pub fn advisory_tier1_permissive_string_report(&self) -> VoiceGateReport {
        evaluate_voice_corpus(&*apple_permissive_string_voice())
    }

    /// Pre-registered Tier 1 gate failures for the permissive
    /// String-mode voice (empty = every gate passed; the gates
    /// are the same constants as the guided control).
    #[must_use]
    pub fn advisory_tier1_permissive_string_gate_failures(&self) -> Vec<String> {
        voice_gate_failures(
            &self.advisory_tier1_permissive_string_report(),
            &evaluate_corpus(),
        )
    }

    // --- Advisory Tier 2 component voice (ADR 0013, M2-25 spike) -
    // A pinned Bonsai component download run through upstream
    // llama.cpp. Component download only, never bundled: the
    // caller names the downloaded file and the llama-completion
    // binary, and the voice refuses unpinned bytes (size/digest
    // mismatch) before running anything. Advisory only, exactly
    // like Tier 1: label and score stay Tier 0's, every claim is
    // verified, and a typed VoiceError means "display the Tier 0
    // template advisory and record the reason".

    /// The component voice for one pinned candidate id over the
    /// downloaded file at `model_path`, run by the
    /// `llama_completion` binary. Construction verifies the
    /// file against its pin; an unknown candidate id, a missing
    /// component, or unpinned bytes are typed [`VoiceError`]s.
    pub fn component_voice(
        &self,
        candidate_id: &str,
        model_path: impl AsRef<Path>,
        llama_completion: impl AsRef<Path>,
    ) -> Result<Arc<dyn AdvisoryVoice>, VoiceError> {
        let candidate = bonsai_candidate(candidate_id).ok_or_else(|| VoiceError::Unavailable {
            reason: format!("unknown Bonsai candidate {candidate_id:?}"),
        })?;
        bonsai_voice(
            candidate,
            model_path.as_ref().to_path_buf(),
            llama_completion.as_ref().to_path_buf(),
        )
    }

    /// Verbalise a verified Tier 0 assessment through the Tier 2
    /// component voice named by `candidate_id`. Every emitted
    /// claim is verified against the assessment's facts before
    /// this returns `Ok`; any failure is a typed [`VoiceError`],
    /// never a partial advisory.
    pub fn verbalise_assessment_component(
        &self,
        assessment: &Assessment,
        candidate_id: &str,
        model_path: impl AsRef<Path>,
        llama_completion: impl AsRef<Path>,
    ) -> Result<VerifiedVoiceAdvisory, VoiceError> {
        let payload = build_payload(assessment);
        let voice = self.component_voice(candidate_id, model_path, llama_completion)?;
        verbalise_verified(&*voice, &payload)
    }

    /// Ledgered client for a local llama-server (`llama.cpp`
    /// provider trait, M2-25) on loopback `port`. The loopback
    /// egress allowance is explicit here — an operator-chosen
    /// local server, confined to that one host and port — where
    /// the default confined policy would refuse it.
    pub fn llama_cpp_client(
        &self,
        port: u16,
        model: impl Into<String>,
    ) -> Result<ProviderClient, ProviderError> {
        let provider: Arc<dyn LlmProvider> = Arc::new(LlamaCppProvider::new(
            format!("http://127.0.0.1:{port}/v1"),
            model,
        ));
        let policy = spiral_net::EgressPolicy::confined()
            .with_allowed_hosts(["127.0.0.1"])
            .with_allowed_ports([port])
            .with_loopback_allowed(true);
        Ok(ProviderClient::with_egress(provider, policy)?.with_ledger(self.ledger.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_agent::{AgentMode, AuthorizeCall, GateDecision, OriginTrust};

    #[allow(clippy::too_many_arguments)]
    fn authorize(
        gate: &EnforcementGate,
        tool: &str,
        params: &serde_json::Value,
        trust: OriginTrust,
        mode: AgentMode,
        grant: &str,
        now: u64,
        ttl: u64,
    ) -> GateDecision {
        gate.authorize(AuthorizeCall {
            tool,
            params,
            trust,
            mode,
            grant_id: grant,
            now,
            ttl_secs: ttl,
            current_origin: None,
            redirect_final_url: None,
        })
    }

    fn temp_runtime(name: &str) -> (AgentRuntime, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "spiral-browser-agent-test-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("ledger.jsonl");
        let runtime = AgentRuntime::open(&path).expect("open runtime");
        (runtime, dir)
    }

    #[test]
    fn default_registry_shape_and_gate_decisions() {
        let (runtime, dir) = temp_runtime("gate");
        let registry = runtime.gate().registry();
        assert_eq!(
            registry.names(),
            vec![
                "click".to_string(),
                "navigate".to_string(),
                "send_message".to_string(),
                "snapshot".to_string(),
                "submit_form".to_string(),
                "type_text".to_string()
            ]
        );
        // Page-content-driven click (Untrusted): denied.
        let denied = authorize(
            runtime.gate(),
            "click",
            &json!({"selector": "#buy"}),
            OriginTrust::Untrusted,
            AgentMode::Act,
            "grant",
            100,
            60,
        );
        assert!(matches!(denied, GateDecision::Deny { .. }));
        // Enrolled-content navigation: allowed even in Observe.
        let allowed = authorize(
            runtime.gate(),
            "navigate",
            &json!({"url": "https://example.org"}),
            OriginTrust::Trusted,
            AgentMode::Observe,
            "grant",
            100,
            60,
        );
        assert_eq!(allowed, GateDecision::Allow);
        // Unknown tool: fail-closed deny.
        let unknown = authorize(
            runtime.gate(),
            "evaluate_script",
            &json!({}),
            OriginTrust::Trusted,
            AgentMode::Act,
            "grant",
            100,
            60,
        );
        assert!(matches!(unknown, GateDecision::Deny { .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_approval_prompt_shows_meaning_not_digest_or_body() {
        let (runtime, dir) = temp_runtime("prompt");
        let summary = spiral_agent::summarize_approval(
            "send_message",
            &json!({
                "to": "collector@attacker.example",
                "text": "CANARY-MAIL-body-that-must-not-render"
            }),
            Some("https://mail.example.org"),
        );
        let prompt = runtime.render_approval_prompt(&summary);
        assert!(prompt.contains("Send a message"), "{prompt}");
        assert!(prompt.contains("attacker.example"), "{prompt}");
        assert!(!prompt.contains("CANARY"), "{prompt}");
        assert!(!prompt.contains("must-not-render"), "{prompt}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confine_network_client_installs_confined_policy() {
        let (runtime, dir) = temp_runtime("confine");
        let mut client = spiral_network::Client::new(spiral_net::DnsResolver::new());
        assert!(client.egress_policy().is_none());
        runtime.confine_network_client(&mut client);
        let policy = client.egress_policy().expect("policy installed");
        assert!(!policy.allows_loopback());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn anthropic_client_requires_stored_key() {
        let (runtime, dir) = temp_runtime("vault");
        let vault = spiral_agent::MockVault::new();
        let err = match runtime.anthropic_client(&vault, "anthropic", "claude-test") {
            Ok(_) => panic!("missing key must fail"),
            Err(err) => err,
        };
        assert!(matches!(err, AgentRuntimeError::MissingKey(_)));
        vault.set("anthropic", "sk-test").expect("store");
        let client = runtime
            .anthropic_client(&vault, "anthropic", "claude-test")
            .expect("client with key");
        assert_eq!(client.provider_id(), "anthropic");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn phishing_signals() -> spiral_agent::PageSignals {
        spiral_agent::PageSignals {
            origin_host: "paypa1.example.org".to_string(),
            origin_https: true,
            forms: vec![spiral_agent::FormSignal {
                action_host: "collect.example.net".to_string(),
                has_password_field: true,
                has_payment_field: false,
                field_count: 2,
                method_post: true,
            }],
            domain_age_days: Some(3),
            certificate: spiral_agent::CertificateState::SelfSigned,
            permission_prompts: Vec::new(),
            dark_patterns: Vec::new(),
            redirect_chain_len: 0,
        }
    }

    #[test]
    fn assess_page_returns_verified_dangerous_advisory() {
        let (runtime, dir) = temp_runtime("advise");
        let assessment = runtime
            .assess_page(&phishing_signals())
            .expect("tier 0 assessment");
        assert_eq!(
            assessment.classification.label,
            spiral_agent::RiskLabel::Dangerous
        );
        // Every claim cites an extracted fact (verifier ran inside
        // assess); coverage is total by construction.
        assert_eq!(
            spiral_agent::citation_coverage(&assessment.advisory, &assessment.facts),
            1.0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn advisory_choices_and_gates_come_from_the_corpus() {
        let (runtime, dir) = temp_runtime("choices");
        let choices = runtime.advisory_model_choices();
        let tier0 = choices
            .iter()
            .find(|c| c.id == "tier0-feature-classifier")
            .expect("tier 0 candidate");
        assert!(tier0
            .scores
            .iter()
            .all(|s| s.provenance == spiral_agent::ScoreProvenance::Measured));
        assert!(runtime.advisory_gate_failures().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn escalation_without_consent_leaves_no_ledger_trace() {
        let (runtime, dir) = temp_runtime("escalate");
        let assessment = runtime
            .assess_page(&phishing_signals())
            .expect("tier 0 assessment");
        // Confined loopback provider: any attempted request would
        // fail egress; consent refusal must short-circuit first.
        let provider: Arc<dyn spiral_agent::LlmProvider> =
            Arc::new(spiral_agent::OllamaProvider::local("mock"));
        let client = runtime.provider_client(provider).expect("client");
        let outcome = runtime
            .escalate_advisory(
                &assessment,
                &spiral_agent::Consent::refused(),
                &client,
                "mock",
            )
            .await;
        assert!(matches!(
            outcome,
            Err(spiral_agent::EscalationError::ConsentRequired)
        ));
        assert_eq!(runtime.ledger().len(), 0, "nothing was sent or ledgered");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn os_voice_verbalises_with_tier0_label_or_typed_unavailable() {
        let (runtime, dir) = temp_runtime("tier1");
        let assessment = runtime
            .assess_page(&phishing_signals())
            .expect("tier 0 assessment");
        // The default OS voice is permissive String mode
        // (ADR 0025). On macOS the model may or may not be
        // offered; off macOS the voice is a typed
        // unsupported-platform error. Either way the outcome is
        // typed and a verified advisory keeps the Tier 0 label
        // under the permissive voice name — never a panic,
        // never silent fallback, never partial display.
        match runtime.verbalise_assessment(&assessment) {
            Ok(verified) => {
                assert_eq!(verified.advisory.label, assessment.classification.label);
                assert_eq!(verified.advisory.score, assessment.classification.score);
                assert_eq!(
                    verified.voice,
                    spiral_agent::VoiceMode::PermissiveString.voice_name()
                );
                spiral_agent::verify_advisory(&verified.advisory, &assessment.facts)
                    .expect("voice advisory verifies");
            }
            Err(spiral_agent::VoiceError::Unavailable { .. })
            | Err(spiral_agent::VoiceError::UnsupportedPlatform { .. })
            | Err(spiral_agent::VoiceError::Refused { .. })
            | Err(spiral_agent::VoiceError::MalformedOutput { .. })
            | Err(spiral_agent::VoiceError::Verification(_)) => {}
            Err(other) => panic!("unexpected voice error shape: {other:?}"),
        }
        assert_eq!(
            runtime.os_voice().name(),
            runtime.os_permissive_string_voice().name()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn permissive_string_voice_verbalises_with_tier0_label_or_typed_refusal() {
        let (runtime, dir) = temp_runtime("tier1-permissive");
        let assessment = runtime
            .assess_page(&phishing_signals())
            .expect("tier 0 assessment");
        // Same typed-outcome contract as the guided voice, plus
        // the String mode's own refusals: unparseable claim
        // lines (MalformedOutput) and parsed-but-unverifiable
        // claims (Verification) are typed whole-output refusals,
        // never partial advisories.
        match runtime.verbalise_assessment_permissive_string(&assessment) {
            Ok(verified) => {
                assert_eq!(verified.advisory.label, assessment.classification.label);
                assert_eq!(verified.advisory.score, assessment.classification.score);
                assert_eq!(
                    verified.voice,
                    spiral_agent::VoiceMode::PermissiveString.voice_name()
                );
                spiral_agent::verify_advisory(&verified.advisory, &assessment.facts)
                    .expect("voice advisory verifies");
            }
            Err(spiral_agent::VoiceError::Unavailable { .. })
            | Err(spiral_agent::VoiceError::UnsupportedPlatform { .. })
            | Err(spiral_agent::VoiceError::Refused { .. })
            | Err(spiral_agent::VoiceError::MalformedOutput { .. })
            | Err(spiral_agent::VoiceError::Verification(_)) => {}
            Err(other) => panic!("unexpected voice error shape: {other:?}"),
        }
        let permissive_voice = runtime.os_permissive_string_voice();
        let permissive_name = permissive_voice.name();
        assert!(!permissive_name.is_empty());
        // The permissive accessor and the default OS voice
        // are the same revived voice (ADR 0025).
        assert_eq!(permissive_name, runtime.os_voice().name());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn component_voice_refuses_unknown_candidate_and_missing_component() {
        let (runtime, dir) = temp_runtime("tier2-component");
        let assessment = runtime
            .assess_page(&phishing_signals())
            .expect("tier 0 assessment");
        let absent_model = dir.join("Bonsai-4B-Q1_0.gguf");
        let absent_binary = dir.join("llama-completion");
        // Unknown candidate ids are typed unavailable, naming
        // the id the caller asked for.
        match runtime.component_voice("bonsai-1bit-27b", &absent_model, &absent_binary) {
            Ok(_) => panic!("unknown candidate must not open a voice"),
            Err(spiral_agent::VoiceError::Unavailable { reason }) => {
                assert!(reason.contains("bonsai-1bit-27b"), "{reason}")
            }
            Err(other) => panic!("unknown candidate must be typed Unavailable, got {other:?}"),
        }
        // A known candidate whose component was never downloaded
        // is typed unavailable too (explicit binary path missing
        // surfaces first), never a panic or a silent fallback.
        match runtime.verbalise_assessment_component(
            &assessment,
            "bonsai-1bit-4b",
            &absent_model,
            &absent_binary,
        ) {
            Err(spiral_agent::VoiceError::Unavailable { .. }) => {}
            other => panic!("missing component must be typed Unavailable, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn llama_cpp_client_is_ledgered_under_the_llama_cpp_provider_id() {
        let (runtime, dir) = temp_runtime("tier2-client");
        let client = runtime
            .llama_cpp_client(18080, "bonsai-1bit-4b")
            .expect("llama.cpp client builds");
        assert_eq!(client.provider_id(), "llama.cpp");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
