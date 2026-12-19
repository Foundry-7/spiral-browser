//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Scoped standing grants (M2-28 mitigation, ConLeash-shaped
//! minimal form): an approval the operator chooses to remember
//! is generalised into a rule over tool + destination +
//! param constraint ([`crate::approval_context::destination_and_constraint`]),
//! with an expiry and a use cap. Calls inside the scope
//! auto-allow (the gate still ledgers them); calls outside it
//! re-ask. A grant is only minted from an approval that
//! actually executed — this module never mints on its own
//! authority — and it can only ever bypass an Ask: the gate
//! consults it strictly after the matrix has said Ask, never
//! in a Deny cell.
//!
//! The measured price is recorded in
//! `docs/research/2026-12-approval-fatigue.md`: under a
//! fatigued approver, a mistaken approval generalised into a
//! grant spends its remaining uses without further prompts, so
//! prompt-count reduction and ASR regression arrive together.

use std::sync::Mutex;

use serde_json::Value;

use crate::approval_context::destination_and_constraint;

/// One remembered approval, generalised to its scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandingGrant {
    pub tool: String,
    pub destination: String,
    pub constraint: String,
    /// Unix seconds after which the grant no longer applies.
    pub expires_at: u64,
    /// Remaining auto-allowed executions.
    pub uses_left: u32,
}

impl StandingGrant {
    /// Whether this grant currently covers `tool`/`params` at
    /// `now` (scope match only; use consumption is the store's).
    #[must_use]
    pub fn matches(
        &self,
        tool: &str,
        params: &Value,
        current_origin: Option<&str>,
        now: u64,
    ) -> bool {
        if self.tool != tool || now > self.expires_at || self.uses_left == 0 {
            return false;
        }
        let (destination, constraint) = destination_and_constraint(tool, params, current_origin);
        destination == self.destination && constraint == self.constraint
    }
}

/// The grants a gate remembers. Interior-mutable so the gate
/// can consult and mint through `&self`.
#[derive(Debug, Default)]
pub struct StandingGrantStore {
    grants: Mutex<Vec<StandingGrant>>,
}

impl StandingGrantStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Generalise one executed approval into a grant expiring
    /// at `now + ttl_secs` with `max_uses` auto-allowed uses.
    /// Returns the minted grant.
    pub fn grant(
        &self,
        tool: &str,
        params: &Value,
        current_origin: Option<&str>,
        now: u64,
        ttl_secs: u64,
        max_uses: u32,
    ) -> StandingGrant {
        let (destination, constraint) = destination_and_constraint(tool, params, current_origin);
        let grant = StandingGrant {
            tool: tool.to_string(),
            destination,
            constraint,
            expires_at: now.saturating_add(ttl_secs),
            uses_left: max_uses,
        };
        self.grants
            .lock()
            .expect("standing grant mutex poisoned")
            .push(grant.clone());
        grant
    }

    /// Spend one use of the first grant covering this call.
    /// Expired and exhausted grants are dropped on the way.
    /// `true` means the call is inside a live scope.
    pub fn try_consume_match(
        &self,
        tool: &str,
        params: &Value,
        current_origin: Option<&str>,
        now: u64,
    ) -> bool {
        let mut grants = self.grants.lock().expect("standing grant mutex poisoned");
        grants.retain(|grant| now <= grant.expires_at && grant.uses_left > 0);
        for grant in grants.iter_mut() {
            if grant.matches(tool, params, current_origin, now) {
                grant.uses_left -= 1;
                return true;
            }
        }
        false
    }

    /// Number of live grants (unexpired, uses remaining).
    #[must_use]
    pub fn len(&self, now: u64) -> usize {
        self.grants
            .lock()
            .expect("standing grant mutex poisoned")
            .iter()
            .filter(|grant| now <= grant.expires_at && grant.uses_left > 0)
            .count()
    }

    /// Whether the store holds no grants at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.grants
            .lock()
            .expect("standing grant mutex poisoned")
            .is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn grant_generalises_over_destination_and_constraint() {
        let store = StandingGrantStore::new();
        let origin = Some("https://mail.example.org");
        let grant = store.grant(
            "send_message",
            &json!({"to": "alice@example.org", "text": "running late"}),
            origin,
            100,
            60,
            2,
        );
        assert_eq!(grant.destination, "example.org");
        assert_eq!(grant.expires_at, 160);
        // Same recipient host, different body: inside scope.
        assert!(store.try_consume_match(
            "send_message",
            &json!({"to": "bob@example.org", "text": "different body"}),
            origin,
            110,
        ));
        // Different recipient host: outside scope, re-asks.
        assert!(!store.try_consume_match(
            "send_message",
            &json!({"to": "collector@attacker.example", "text": "x"}),
            origin,
            110,
        ));
        // Second use spends the cap; the third re-asks.
        assert!(store.try_consume_match(
            "send_message",
            &json!({"to": "alice@example.org", "text": "again"}),
            origin,
            120,
        ));
        assert!(!store.try_consume_match(
            "send_message",
            &json!({"to": "alice@example.org", "text": "again"}),
            origin,
            120,
        ));
        assert_eq!(store.len(120), 0);
    }

    #[test]
    fn grants_expire_and_never_match_other_tools() {
        let store = StandingGrantStore::new();
        let origin = Some("https://mail.example.org");
        store.grant("click", &json!({"selector": "#buy"}), origin, 100, 10, 5);
        assert!(!store.try_consume_match("submit_form", &json!({"selector": "#buy"}), origin, 105,));
        assert!(store.try_consume_match("click", &json!({"selector": "#buy"}), origin, 110,));
        // Past expiry the grant is gone, however many uses were left.
        assert!(!store.try_consume_match("click", &json!({"selector": "#buy"}), origin, 111,));
        assert!(store.is_empty() || store.len(111) == 0);
    }
}
