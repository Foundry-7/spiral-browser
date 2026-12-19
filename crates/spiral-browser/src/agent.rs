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
    ActionKind, AnthropicProvider, ApprovalBroker, EnforcementGate, KeyVault, LedgerError,
    LlmProvider, OpenAiProvider, ProviderClient, ProviderError, RegistryError, ToolRegistry,
    ToolSpec, VaultError,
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

/// Browser-process agent enforcement runtime.
pub struct AgentRuntime {
    gate: EnforcementGate,
    ledger: Arc<spiral_agent::EgressLedger>,
}

impl AgentRuntime {
    /// Open a runtime ledgering to `ledger_path` (created and
    /// chain-verified on open; tampered history is refused).
    pub fn open(ledger_path: impl AsRef<Path>) -> Result<Self, AgentRuntimeError> {
        let ledger = Arc::new(spiral_agent::EgressLedger::open(ledger_path)?);
        let gate = EnforcementGate::new(default_browser_tools()?, Arc::new(ApprovalBroker::new()))
            .with_ledger(ledger.clone());
        Ok(Self { gate, ledger })
    }

    /// The enforcement gate every tool call is authorised
    /// through.
    #[must_use]
    pub fn gate(&self) -> &EnforcementGate {
        &self.gate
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
}
