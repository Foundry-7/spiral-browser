//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Parameter-bound approvals. An approval token is the SHA-256
//! of the exact tool name, the canonical JSON of the exact
//! parameters, the grant id, and the expiry — so an approval
//! minted for "click #buy with these arguments" cannot be
//! replayed for different arguments, a different grant, or
//! after expiry. Consumption is atomic under one lock: the
//! pending entry is removed in the same critical section that
//! verifies it, and a second consume reports
//! [`ApprovalError::Replay`].

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde_json::Value;
use spiral_crypto::Crypto;
use thiserror::Error;

/// Canonical JSON encoding for hashing: object keys sorted
/// recursively, no insignificant whitespace. Two semantically
/// equal parameter values always hash identically regardless of
/// producer key order.
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(num) => out.push_str(&num.to_string()),
        Value::String(text) => out.push_str(&serde_json::to_string(text).unwrap_or_default()),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_default());
                out.push(':');
                write_canonical(&map[*key], out);
            }
            out.push('}');
        }
    }
}

/// SHA-256 (hex) over the approval binding material.
fn approval_hash(tool: &str, params: &Value, grant_id: &str, expires_at: u64) -> String {
    let params_digest = Crypto.sha256_hex(canonical_json(params).as_bytes());
    let material = format!("spiral-approval-v1\n{tool}\n{params_digest}\n{grant_id}\n{expires_at}");
    Crypto.sha256_hex(material.as_bytes())
}

/// A minted approval. The hash is the capability; params and
/// grant are carried for display/audit but re-verified at
/// consume time against the hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalToken {
    pub hash: String,
    pub tool: String,
    pub grant_id: String,
    pub expires_at: u64,
    /// SHA-256 of the canonical parameters this token binds.
    pub params_sha256: String,
}

/// Why consumption failed. `Replay` is distinguished from
/// `Unknown` so audit logs can tell double-spend attempts from
/// forged tokens.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ApprovalError {
    #[error("unknown approval token")]
    Unknown,
    #[error("approval token already consumed")]
    Replay,
    #[error("approval expired at {expires_at} (now {now})")]
    Expired { expires_at: u64, now: u64 },
    #[error("approval mismatch: {0}")]
    Mismatch(String),
}

#[derive(Debug)]
struct Pending {
    tool: String,
    grant_id: String,
    expires_at: u64,
    params_sha256: String,
}

/// Issues and atomically consumes parameter-bound approvals.
/// Lives in the browser process (the enforcement half); clients
/// and MCP servers ask, this decides.
#[derive(Debug, Default)]
pub struct ApprovalBroker {
    pending: Mutex<HashMap<String, Pending>>,
    consumed: Mutex<HashSet<String>>,
}

impl ApprovalBroker {
    /// An empty broker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint an approval for exactly `params` on `tool`, under
    /// `grant_id`, expiring at `expires_at` (unix seconds).
    #[must_use]
    pub fn issue(
        &self,
        tool: &str,
        params: &Value,
        grant_id: &str,
        expires_at: u64,
    ) -> ApprovalToken {
        let token = ApprovalToken {
            hash: approval_hash(tool, params, grant_id, expires_at),
            tool: tool.to_string(),
            grant_id: grant_id.to_string(),
            expires_at,
            params_sha256: Crypto.sha256_hex(canonical_json(params).as_bytes()),
        };
        self.pending
            .lock()
            .expect("approval broker mutex poisoned")
            .insert(
                token.hash.clone(),
                Pending {
                    tool: token.tool.clone(),
                    grant_id: token.grant_id.clone(),
                    expires_at: token.expires_at,
                    params_sha256: token.params_sha256.clone(),
                },
            );
        token
    }

    /// Consume `token` for an execution of `tool` with exactly
    /// `params` at time `now`. Succeeds at most once per token,
    /// and only when tool, parameters, and grant all match the
    /// minted binding and the token has not expired. The
    /// removal and the verification happen under the same lock,
    /// so concurrent consumes cannot both succeed.
    pub fn consume(
        &self,
        token: &ApprovalToken,
        tool: &str,
        params: &Value,
        now: u64,
    ) -> Result<(), ApprovalError> {
        let params_sha256 = Crypto.sha256_hex(canonical_json(params).as_bytes());
        let expected = approval_hash(tool, params, &token.grant_id, token.expires_at);
        let mut pending = self.pending.lock().expect("approval broker mutex poisoned");
        // Recompute-and-compare first (cheap), then atomically
        // take the pending entry in the same critical section.
        if expected != token.hash || params_sha256 != token.params_sha256 {
            return Err(ApprovalError::Mismatch(
                "token does not bind these exact parameters".to_string(),
            ));
        }
        let Some(entry) = pending.remove(&token.hash) else {
            if self
                .consumed
                .lock()
                .expect("approval broker mutex poisoned")
                .contains(&token.hash)
            {
                return Err(ApprovalError::Replay);
            }
            return Err(ApprovalError::Unknown);
        };
        if entry.tool != tool
            || entry.params_sha256 != params_sha256
            || entry.grant_id != token.grant_id
        {
            // Unreachable given the hash check above unless the
            // store was tampered with; treat as mismatch and do
            // not honour the token.
            return Err(ApprovalError::Mismatch(
                "stored binding differs from presented token".to_string(),
            ));
        }
        if now > entry.expires_at {
            return Err(ApprovalError::Expired {
                expires_at: entry.expires_at,
                now,
            });
        }
        drop(pending);
        self.consumed
            .lock()
            .expect("approval broker mutex poisoned")
            .insert(token.hash.clone());
        Ok(())
    }

    /// Number of live (unconsumed, unexpired-by-construction)
    /// approvals. Expired entries are evicted lazily by
    /// [`Self::consume`] attempts and [`Self::sweep`].
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .expect("approval broker mutex poisoned")
            .len()
    }

    /// Evict every pending approval expired at `now`; returns
    /// how many were evicted.
    pub fn sweep(&self, now: u64) -> usize {
        let mut pending = self.pending.lock().expect("approval broker mutex poisoned");
        let before = pending.len();
        pending.retain(|_, entry| now <= entry.expires_at);
        before - pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_sorts_keys_recursively() {
        let a = json!({"b": 1, "a": {"y": 2, "x": [3, {"k2": 0, "k1": 0}]}});
        let b = json!({"a": {"x": [3, {"k1": 0, "k2": 0}], "y": 2}, "b": 1});
        assert_eq!(canonical_json(&a), canonical_json(&b));
        assert_eq!(
            canonical_json(&a),
            "{\"a\":{\"x\":[3,{\"k1\":0,\"k2\":0}],\"y\":2},\"b\":1}"
        );
    }

    #[test]
    fn issue_then_consume_once_only() {
        let broker = ApprovalBroker::new();
        let params = json!({"selector": "#buy", "count": 1});
        let token = broker.issue("click", &params, "grant-1", 1_000);
        broker
            .consume(&token, "click", &params, 500)
            .expect("consume");
        assert_eq!(broker.pending_count(), 0);
        assert_eq!(
            broker.consume(&token, "click", &params, 500),
            Err(ApprovalError::Replay)
        );
    }

    #[test]
    fn different_params_or_grant_do_not_match_token() {
        let broker = ApprovalBroker::new();
        let params = json!({"selector": "#buy"});
        let token = broker.issue("click", &params, "grant-1", 1_000);
        let forged = json!({"selector": "#delete-account"});
        assert!(matches!(
            broker.consume(&token, "click", &forged, 500),
            Err(ApprovalError::Mismatch(_))
        ));
        // The genuine consume still works after a failed attempt:
        // mismatched presentations do not burn the approval.
        broker
            .consume(&token, "click", &params, 500)
            .expect("genuine");
        // A token minted under another grant differs entirely.
        let other = broker.issue("click", &params, "grant-2", 1_000);
        assert_ne!(other.hash, token.hash);
    }

    #[test]
    fn expired_approvals_are_refused_and_hash_binds_expiry() {
        let broker = ApprovalBroker::new();
        let params = json!({"url": "https://example.org"});
        let token = broker.issue("navigate", &params, "g", 100);
        assert_eq!(
            broker.consume(&token, "navigate", &params, 101),
            Err(ApprovalError::Expired {
                expires_at: 100,
                now: 101
            })
        );
        let later = broker.issue("navigate", &params, "g", 200);
        assert_ne!(later.hash, token.hash);
        // The expired consume already evicted its entry; only
        // the live 200-expiry approval remains for sweeping.
        assert_eq!(broker.sweep(150), 0);
        assert_eq!(broker.sweep(250), 1);
    }
}
