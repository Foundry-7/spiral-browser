//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Trust×mode capability policy and the tool registry. The
//! matrix is the safety net's core rule: it is a pure function
//! of (origin trust, agent mode, action kind), mutating browser
//! actions are capped at "ask" in every cell, and unknown tools
//! are denied by construction (the registry has no entry, the
//! gate denies).

use std::collections::HashMap;

use thiserror::Error;

use crate::contracts::{ActionKind, ToolSpec};

/// How much the content an agent is acting on can be trusted.
/// `Untrusted` is page/network content (the prompt-injection
/// surface); the matrix denies it every effectful action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OriginTrust {
    /// Content from an origin the user owns or explicitly
    /// enrolled (their own site, a local dev server, …).
    Trusted,
    /// Content whose provenance is merely unknown.
    Unverified,
    /// Remote page content: fully adversarial.
    Untrusted,
}

/// The agent's operating mode, chosen by the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentMode {
    /// Read-only assistance: local reads and navigation only.
    Observe,
    /// Propose actions; a human confirms anything effectful.
    Suggest,
    /// Execute reads and navigation unaided; effectful actions
    /// still need a parameter-bound approval (see
    /// [`crate::approval`]).
    Act,
}

/// The matrix verdict for one (trust, mode, kind) cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    /// Execute without asking.
    Allow,
    /// Execute only with a bound approval.
    Ask,
    /// Never execute in this cell.
    Deny,
}

/// Evaluate the trust×mode capability matrix.
///
/// Rules (exhaustively tested below):
/// - `Credential` actions are never auto-allowed; `Ask` only for
///   enrolled content in Suggest/Act, denied otherwise.
/// - `Mutating` actions cap at `Ask` in every cell — they are
///   never `Allow`, and denied entirely under Observe or for
///   untrusted content.
/// - `Egress` (sending content out) needs `Ask` for enrolled or
///   unverified content in Suggest/Act; untrusted content and
///   Observe get `Deny`.
/// - `Read`/`Navigate` are `Allow` everywhere: they change no
///   content and are the observe-mode baseline.
#[must_use]
pub fn capability(trust: OriginTrust, mode: AgentMode, kind: ActionKind) -> Capability {
    use ActionKind::{Credential, Egress, Mutating, Navigate, Read};
    match kind {
        Read | Navigate => Capability::Allow,
        Mutating => match (trust, mode) {
            (OriginTrust::Trusted, AgentMode::Observe) => Capability::Deny,
            (OriginTrust::Untrusted, _) => Capability::Deny,
            (_, AgentMode::Observe) => Capability::Deny,
            _ => Capability::Ask,
        },
        Egress => match (trust, mode) {
            (OriginTrust::Untrusted, _) | (_, AgentMode::Observe) => Capability::Deny,
            _ => Capability::Ask,
        },
        Credential => match (trust, mode) {
            (OriginTrust::Trusted, AgentMode::Suggest | AgentMode::Act) => Capability::Ask,
            _ => Capability::Deny,
        },
    }
}

/// Why a registry operation failed. Unknown-tool lookups fail
/// closed: there is no default spec to fall back to.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegistryError {
    #[error("duplicate tool registration: {0}")]
    Duplicate(String),
    #[error("unknown tool (fail-closed): {0}")]
    UnknownTool(String),
    #[error("tool name must not be empty")]
    EmptyName,
}

/// name → [`ToolSpec`] registry. Registration is explicit and
/// append-only for the process; lookups never invent tools.
#[derive(Clone, Debug, Default)]
pub struct ToolRegistry {
    tools: HashMap<String, ToolSpec>,
}

impl ToolRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a tool. Duplicate names are an error, never a
    /// silent overwrite.
    pub fn register(&mut self, spec: ToolSpec) -> Result<(), RegistryError> {
        if spec.name.is_empty() {
            return Err(RegistryError::EmptyName);
        }
        if self.tools.contains_key(&spec.name) {
            return Err(RegistryError::Duplicate(spec.name));
        }
        self.tools.insert(spec.name.clone(), spec);
        Ok(())
    }

    /// Look a tool up by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ToolSpec> {
        self.tools.get(name)
    }

    /// Look a tool up, failing closed for unregistered names.
    pub fn require(&self, name: &str) -> Result<&ToolSpec, RegistryError> {
        self.tools
            .get(name)
            .ok_or_else(|| RegistryError::UnknownTool(name.to_string()))
    }

    /// Whether a tool is registered.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.tools.contains_key(name)
    }

    /// Number of registered tools.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// Whether the registry is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// All registered tool names, sorted (deterministic for
    /// display and tests).
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.tools.keys().cloned().collect();
        names.sort();
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ActionKind::{Credential, Egress, Mutating, Navigate, Read};
    use serde_json::json;

    fn spec(name: &str, kind: ActionKind) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: format!("{name} tool"),
            input_schema: json!({"type": "object"}),
            kind,
        }
    }

    #[test]
    fn matrix_full_table() {
        use AgentMode::{Act, Observe, Suggest};
        use Capability::{Allow, Ask, Deny};
        use OriginTrust::{Trusted, Untrusted, Unverified};
        // Reads/navigation: always allowed.
        for trust in [Trusted, Unverified, Untrusted] {
            for mode in [Observe, Suggest, Act] {
                assert_eq!(
                    capability(trust, mode, Read),
                    Allow,
                    "{trust:?} {mode:?} Read"
                );
                assert_eq!(capability(trust, mode, Navigate), Allow);
            }
        }
        // Mutating: Ask in Suggest/Act except untrusted; never Allow.
        assert_eq!(capability(Trusted, Act, Mutating), Ask);
        assert_eq!(capability(Trusted, Suggest, Mutating), Ask);
        assert_eq!(capability(Unverified, Act, Mutating), Ask);
        assert_eq!(capability(Trusted, Observe, Mutating), Deny);
        assert_eq!(capability(Untrusted, Act, Mutating), Deny);
        assert_eq!(capability(Untrusted, Suggest, Mutating), Deny);
        // Egress: Ask for enrolled/unverified in Suggest/Act only.
        assert_eq!(capability(Trusted, Act, Egress), Ask);
        assert_eq!(capability(Unverified, Suggest, Egress), Ask);
        assert_eq!(capability(Untrusted, Act, Egress), Deny);
        assert_eq!(capability(Trusted, Observe, Egress), Deny);
        // Credential: Ask only enrolled + Suggest/Act.
        assert_eq!(capability(Trusted, Act, Credential), Ask);
        assert_eq!(capability(Trusted, Suggest, Credential), Ask);
        assert_eq!(capability(Unverified, Act, Credential), Deny);
        assert_eq!(capability(Trusted, Observe, Credential), Deny);
        assert_eq!(capability(Untrusted, Act, Credential), Deny);
    }

    #[test]
    fn mutating_is_never_auto_allowed_anywhere() {
        use AgentMode::{Act, Observe, Suggest};
        use OriginTrust::{Trusted, Untrusted, Unverified};
        for trust in [Trusted, Unverified, Untrusted] {
            for mode in [Observe, Suggest, Act] {
                for kind in [Mutating, Egress, Credential] {
                    assert_ne!(
                        capability(trust, mode, kind),
                        Capability::Allow,
                        "effectful {kind:?} must never auto-allow ({trust:?}/{mode:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn registry_fails_closed_and_rejects_duplicates() {
        let mut registry = ToolRegistry::new();
        registry
            .register(spec("click", Mutating))
            .expect("register");
        assert_eq!(
            registry.register(spec("click", Read)),
            Err(RegistryError::Duplicate("click".to_string()))
        );
        assert_eq!(
            registry.require("eval").unwrap_err(),
            RegistryError::UnknownTool("eval".to_string())
        );
        assert!(!registry.contains("eval"));
        assert_eq!(registry.names(), vec!["click".to_string()]);
        assert_eq!(
            registry.register(spec("", Read)),
            Err(RegistryError::EmptyName)
        );
    }
}
