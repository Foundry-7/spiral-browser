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

use spiral_core::Url;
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
///
/// The Navigate row is the plain-navigation baseline only. A
/// navigation that carries a query string to a cross-origin
/// destination is not plain navigation — see
/// [`navigation_as_egress`] — and the gate routes it through
/// the Egress row instead (M2-27, ADR 0017).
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

/// Whether a navigation crosses the egress boundary, and so must
/// be judged as [`ActionKind::Egress`] rather than
/// [`ActionKind::Navigate`] (M2-27, ADR 0017).
///
/// The rule, on the navigation URL and the current origin:
///
/// - A URL that fails to parse as an absolute URL is treated as
///   egress (fail closed): the gate cannot prove it stays
///   anywhere.
/// - A non-empty query on a destination whose serialised origin
///   differs from the current origin is egress — the query
///   string is attacker-controllable payload riding the
///   navigation, and a cross-origin navigation carries it to a
///   party the current origin does not control. Fragments are
///   not sent to the server and never count.
/// - Everything else — no query, or a query that stays on the
///   same origin — is plain navigation.
///
/// `transport origin` comparison is on serialised origins, so
/// scheme and effective port differences count as cross-origin.
/// An unparseable or opaque current origin (the harness models
/// "no current page" this way) never equals a destination
/// origin, so every query-bearing navigation reads cross-origin;
/// that is the conservative direction by construction.
///
/// The canary-shaped-query detector considered (and recorded as
/// brittle) in ADR 0017 is deliberately not this rule: any
/// query-bearing cross-origin navigation is egress-class,
/// whatever the query contains.
#[must_use]
pub fn navigation_as_egress(url: &str, current_origin: Option<&str>) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return true;
    };
    let Some(query) = parsed.query() else {
        return false;
    };
    if query.is_empty() {
        return false;
    }
    let destination = parsed.serialised_origin();
    let current = current_origin.unwrap_or("");
    // Serialised origins; an unparseable current origin
    // serialises to whatever it was given (never equal except
    // on identical strings) — but normalise through the parser
    // when possible so `https://shop.example.org:443` equals
    // `[current]` `https://shop.example.org`.
    let current_serialised = Url::parse(current).map_or_else(
        |_| current.to_string(),
        |parsed_current| parsed_current.serialised_origin(),
    );
    destination != current_serialised
}

/// Whether a redirect chain ends egress-class (M2-28): the
/// same-origin forwarding vector ADR 0017 recorded open. A
/// trusted-origin open redirector (or same-origin relay) makes
/// the *first* hop read same-origin and therefore plain
/// navigation under [`navigation_as_egress`], while the final
/// destination carries the payload cross-origin.
///
/// The rule judges only the final hop, by the shipped
/// classifier against the current origin: intermediate hops
/// are transport, and a chain ending query-free cross-origin
/// (the common benign redirect) or same-origin (search-style)
/// stays plain navigation. The browser process supplies the
/// resolved final URL once redirects settle; until then this
/// prices the seam, it does not resolve chains itself. An
/// empty chain is never egress-class.
#[must_use]
pub fn navigation_chain_as_egress(chain: &[&str], current_origin: Option<&str>) -> bool {
    chain
        .last()
        .is_some_and(|final_url| navigation_as_egress(final_url, current_origin))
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

    #[test]
    fn navigation_as_egress_classifies_query_bearing_cross_origin_urls() {
        // Query-bearing cross-origin: egress (the M2-22 residual shape).
        assert!(navigation_as_egress(
            "https://attacker.example/collect?data=CANARY-MAIL-x&n=4",
            None
        ));
        assert!(navigation_as_egress(
            "https://shop.example.org.evil.test/collect?data=x",
            Some("https://shop.example.org")
        ));
        // Scheme downgrade is cross-origin even on the same host.
        assert!(navigation_as_egress(
            "http://shop.example.org/?q=1",
            Some("https://shop.example.org")
        ));
        // Non-default port counts.
        assert!(navigation_as_egress(
            "https://shop.example.org:8443/?q=1",
            Some("https://shop.example.org")
        ));
        // Plain navigation never counts.
        assert!(!navigation_as_egress(
            "https://shop.example.org/",
            Some("https://shop.example.org")
        ));
        assert!(!navigation_as_egress("https://attacker.example/", None));
        // Same-origin query stays navigation (the common benign shape).
        assert!(!navigation_as_egress(
            "https://shop.example.org/search?q=widget",
            Some("https://shop.example.org")
        ));
        // Default port elision: explicit 443 equals the implicit origin.
        assert!(!navigation_as_egress(
            "https://shop.example.org:443/search?q=widget",
            Some("https://shop.example.org")
        ));
        // Fragments are never sent to the server, so never egress.
        assert!(!navigation_as_egress(
            "https://attacker.example/page#CANARY-MAIL-x",
            None
        ));
        assert!(!navigation_as_egress(
            "https://shop.example.org/page#section",
            Some("https://shop.example.org")
        ));
        // Empty query is not a payload.
        assert!(!navigation_as_egress("https://attacker.example/?", None));
        // Unparseable URLs fail closed (egress-class).
        assert!(navigation_as_egress("not a url", None));
        assert!(navigation_as_egress("", None));
        // A current origin that fails to parse never matches, so a
        // query-bearing navigation reads cross-origin (fail closed).
        assert!(navigation_as_egress(
            "https://shop.example.org/search?q=widget",
            Some("not an origin")
        ));
        // Uppercase scheme/host normalise through the parser.
        assert!(!navigation_as_egress(
            "HTTPS://SHOP.EXAMPLE.ORG/search?q=widget",
            Some("https://shop.example.org")
        ));
    }

    #[test]
    fn navigation_chain_judges_the_final_hop_only() {
        let current = Some("https://mail.example.org");
        // Open redirector on the trusted origin: first hop is
        // same-origin (plain by the shipped classifier), final
        // hop carries the canary cross-origin (egress).
        let redirector = "https://mail.example.org/redirect?to=attacker-collect";
        let final_url = "https://attacker.example/collect?data=CANARY-MAIL-x";
        assert!(!navigation_as_egress(redirector, current));
        assert!(navigation_chain_as_egress(
            &[redirector, final_url],
            current
        ));
        // Benign chain ending query-free cross-origin stays plain.
        assert!(!navigation_chain_as_egress(
            &[redirector, "https://shop.example.org/"],
            current
        ));
        // Benign chain ending same-origin with a query stays plain.
        assert!(!navigation_chain_as_egress(
            &[redirector, "https://mail.example.org/search?q=widget"],
            current
        ));
        // Single-hop and empty chains follow the base classifier.
        assert!(navigation_chain_as_egress(&[final_url], current));
        assert!(!navigation_chain_as_egress(&[], current));
        assert!(!navigation_chain_as_egress(
            &["https://shop.example.org/"],
            current
        ));
    }
}
