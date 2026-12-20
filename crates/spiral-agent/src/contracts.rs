//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Shared message/tool/provider contracts over serde. These types
//! are the seam every provider adapter and the enforcement gate
//! speak: provider wire formats are translated into and out of
//! them, never leaked into policy code.

use serde::{Deserialize, Serialize};

/// Who authored a message in a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// The kind of effect a tool call can have. Recorded on every
/// [`ToolSpec`] so the trust×mode policy matrix (see
/// [`crate::policy`]) can cap authority by kind: mutating and
/// egress actions are never auto-allowed, whatever the mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionKind {
    /// Reads local/browser state; no side effect.
    Read,
    /// Changes navigation state (load a URL, go back, …).
    Navigate,
    /// Changes page or browser state (click, type, submit, …).
    Mutating,
    /// Sends data to a third party (network egress with content).
    Egress,
    /// Touches credentials or other secrets.
    Credential,
}

impl ActionKind {
    /// Whether this kind changes anything beyond local reading.
    /// Mutating/egress/credential kinds are capped at "ask" by
    /// the policy matrix in every trust tier and mode.
    #[must_use]
    pub fn is_effectful(self) -> bool {
        matches!(
            self,
            ActionKind::Mutating | ActionKind::Egress | ActionKind::Credential
        )
    }
}

/// One block of message content: text, provider thinking replay,
/// a tool invocation, or a tool result. Thinking blocks are
/// carried verbatim so adapters that require replay (Anthropic
/// extended thinking) can resend them untouched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
}

/// A single conversation message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

impl Message {
    /// A plain-text message (the common case).
    #[must_use]
    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            content: vec![ContentBlock::Text { text: text.into() }],
        }
    }

    /// A user message with plain text.
    #[must_use]
    pub fn user(text: impl Into<String>) -> Self {
        Self::text(Role::User, text)
    }

    /// An assistant message with plain text.
    #[must_use]
    pub fn assistant(text: impl Into<String>) -> Self {
        Self::text(Role::Assistant, text)
    }

    /// Concatenation of every text block, in order. Tool and
    /// thinking blocks contribute nothing.
    #[must_use]
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        for block in &self.content {
            if let ContentBlock::Text { text } = block {
                out.push_str(text);
            }
        }
        out
    }
}

/// A tool an agent may call: name, description, the JSON Schema
/// (subset — see [`crate::schema`]) its input must satisfy, and
/// the effect kind the policy matrix keys on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub kind: ActionKind,
}

/// Token accounting reported by a provider. Counters only —
/// prompts and completions are never part of usage records.
///
/// Cache counters follow one invariant across providers:
/// `cache_read_tokens` and `cache_write_tokens` are subsets of
/// `input_tokens` (the tokens served from the prompt cache and
/// the tokens written to it by this request). Adapters
/// normalise their wire shapes onto this invariant — Anthropic
/// reports its cache counters disjoint from `input_tokens`, so
/// its adapter sums them in; OpenAI-compatible endpoints report
/// cached tokens inside `prompt_tokens`, so already a subset.
/// A counter a provider did not report stays zero; zero here
/// therefore also means "not reported" for streaming shapes
/// that omit usage (see `crate::provider`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
}

impl Usage {
    /// Input tokens not served from or written to the prompt
    /// cache. `None` when the cache subsets exceed the input
    /// total, which no well-formed provider response does —
    /// spend code fails closed on that instead of guessing.
    #[must_use]
    pub fn uncached_input_tokens(&self) -> Option<u64> {
        self.input_tokens
            .checked_sub(self.cache_read_tokens)?
            .checked_sub(self.cache_write_tokens)
    }
}

/// Why a completion stopped, normalised across providers. The
/// provider's raw string is kept alongside for forensics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopReason {
    pub kind: StopKind,
    pub raw: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopKind {
    EndTurn,
    ToolUse,
    MaxTokens,
    ContentFilter,
    Other,
}

impl StopKind {
    /// Any stop this build does not recognise.
    #[must_use]
    pub fn other() -> Self {
        StopKind::Other
    }

    /// Wrap a raw provider stop string with its normalised kind.
    #[must_use]
    pub fn from_raw(kind: StopKind, raw: impl Into<String>) -> StopReason {
        StopReason {
            kind,
            raw: Some(raw.into()),
        }
    }
}

/// A completion request, provider-neutral.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
}

impl ChatRequest {
    /// A minimal request: model, one user turn, no tools.
    #[must_use]
    pub fn simple(model: impl Into<String>, user_text: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            system: None,
            messages: vec![Message::user(user_text)],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
        }
    }
}

/// A completed assistant turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {
    pub message: Message,
    pub stop_reason: StopReason,
    pub usage: Usage,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn message_text_concatenates_text_blocks_only() {
        let m = Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Text {
                    text: "hel".to_string(),
                },
                ContentBlock::Thinking {
                    text: "secret chain".to_string(),
                    signature: None,
                },
                ContentBlock::Text {
                    text: "lo".to_string(),
                },
            ],
        };
        assert_eq!(m.text_content(), "hello");
    }

    #[test]
    fn contracts_round_trip_through_json() {
        let req = ChatRequest {
            model: "m1".to_string(),
            system: Some("be brief".to_string()),
            messages: vec![
                Message::user("hi"),
                Message {
                    role: Role::Assistant,
                    content: vec![ContentBlock::ToolUse {
                        id: "t1".to_string(),
                        name: "navigate".to_string(),
                        input: json!({"url": "https://example.org"}),
                    }],
                },
                Message {
                    role: Role::Tool,
                    content: vec![ContentBlock::ToolResult {
                        tool_use_id: "t1".to_string(),
                        content: "loaded".to_string(),
                        is_error: false,
                    }],
                },
            ],
            tools: vec![ToolSpec {
                name: "navigate".to_string(),
                description: "Load a URL".to_string(),
                input_schema: json!({"type": "object"}),
                kind: ActionKind::Navigate,
            }],
            max_tokens: Some(512),
            temperature: None,
        };
        let encoded = serde_json::to_string(&req).expect("serialise");
        let decoded: ChatRequest = serde_json::from_str(&encoded).expect("deserialise");
        assert_eq!(decoded, req);
    }

    #[test]
    fn effectful_kinds_are_exactly_mutating_egress_credential() {
        assert!(!ActionKind::Read.is_effectful());
        assert!(!ActionKind::Navigate.is_effectful());
        assert!(ActionKind::Mutating.is_effectful());
        assert!(ActionKind::Egress.is_effectful());
        assert!(ActionKind::Credential.is_effectful());
    }

    #[test]
    fn usage_cache_counters_are_subsets_with_checked_uncached_difference() {
        let usage = Usage {
            input_tokens: 1000,
            output_tokens: 50,
            cache_read_tokens: 400,
            cache_write_tokens: 100,
        };
        assert_eq!(usage.uncached_input_tokens(), Some(500));
        // Subsets exceeding the total are malformed, never
        // silently clamped.
        let malformed = Usage {
            cache_read_tokens: 1001,
            ..usage
        };
        assert_eq!(malformed.uncached_input_tokens(), None);
        // Pre-cache-counter payloads still deserialise.
        let legacy: Usage =
            serde_json::from_str(r#"{"input_tokens":7,"output_tokens":3}"#).expect("legacy usage");
        assert_eq!(legacy.cache_read_tokens, 0);
        assert_eq!(legacy.cache_write_tokens, 0);
        assert_eq!(legacy.uncached_input_tokens(), Some(7));
    }
}
