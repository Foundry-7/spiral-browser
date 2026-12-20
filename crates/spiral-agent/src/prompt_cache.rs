//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Stable-prefix prompt-cache planning (M2-23, M2-18 follow-on
//! slice 9). The planner is provider-neutral: it decides *where*
//! a cache breakpoint belongs from the request shape, the
//! caller's [`CachePolicy`], and the provider's
//! [`ProviderCapabilities`] metadata. Adapters translate the
//! plan into their wire format (see `crate::provider`); a
//! provider that advertises no breakpoint support receives no
//! directives at all.
//!
//! Capability gating is by metadata, never by provider-id
//! string matching: [`plan_prompt_cache`] consults only the
//! capabilities value it is handed, and tests pin both
//! directions — unsupported metadata suppresses directives for
//! any request, supported metadata enables them regardless of
//! where the metadata came from.
//!
//! Split rules, pinned by tests:
//!
//! - System-role messages and the `system` prompt are the
//!   stable system prefix; they never count as volatile, and
//!   they are never breakpoint targets by message index.
//! - The remaining (conversational) messages split into a
//!   stable prefix and a volatile tail of
//!   [`CachePolicy::volatile_tail_messages`] messages (default
//!   one: the latest turn is perpetually new).
//! - A breakpoint is placed only when the provider supports
//!   breakpoints *and* the estimated stable prefix meets the
//!   provider's minimum cacheable size ([`ProviderCapabilities::min_cacheable_tokens`],
//!   itself an estimate-gated heuristic: providers enforce
//!   their own minimum on the wire, so a borderline estimate
//!   can at worst request a breakpoint the provider declines).
//! - Breakpoint priority: the last stable conversational
//!   message with content (walking back over empty messages),
//!   then the system prefix, then the tool definitions. With
//!   no stable content at all there is no breakpoint — a
//!   single volatile turn alone is never worth a cache write.
//!
//! Planning never removes, truncates, or reorders request
//! content; it only reports. Spend refusals live in
//! `crate::spend_window`.

use serde::{Deserialize, Serialize};

use crate::contracts::{ChatRequest, Message, Role};
use crate::token_estimates::{
    estimate_message_tokens, estimate_text_tokens, estimate_tools_tokens,
};

/// What a provider adapter can do with cache directives,
/// supplied as metadata by the adapter (or the caller, for
/// negotiation) — the only input breakpoint gating consults.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    /// Whether the provider accepts explicit cache breakpoints
    /// (as opposed to automatic prefix caching, which needs no
    /// directive and gets none).
    pub supports_cache_breakpoints: bool,
    /// Estimated-token floor for the stable prefix before a
    /// breakpoint is worth placing. Zero disables the floor.
    pub min_cacheable_tokens: u64,
}

impl ProviderCapabilities {
    /// No breakpoint support: the conservative default every
    /// adapter inherits unless it advertises otherwise.
    pub const UNSUPPORTED: Self = Self {
        supports_cache_breakpoints: false,
        min_cacheable_tokens: 0,
    };

    /// Explicit ephemeral-breakpoint support with the given
    /// estimated-token floor (Anthropic's published minimum
    /// cacheable prefix is 1024 tokens).
    #[must_use]
    pub fn ephemeral_breakpoints(min_cacheable_tokens: u64) -> Self {
        Self {
            supports_cache_breakpoints: true,
            min_cacheable_tokens,
        }
    }
}

/// Caller policy for the stable/volatile split.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachePolicy {
    /// Conversational messages at the end of the request that
    /// always count as volatile. The default (one) keeps the
    /// latest turn — the one that changes every round — out of
    /// the cached prefix.
    pub volatile_tail_messages: usize,
}

impl Default for CachePolicy {
    fn default() -> Self {
        Self {
            volatile_tail_messages: 1,
        }
    }
}

impl CachePolicy {
    /// A policy with the given volatile tail size.
    #[must_use]
    pub fn new(volatile_tail_messages: usize) -> Self {
        Self {
            volatile_tail_messages,
        }
    }
}

/// Where a cache breakpoint belongs, in request terms. The
/// adapter maps this onto its wire shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakpointTarget {
    /// The last tool definition (the prefix is tools only).
    Tools,
    /// The system prefix (prompt plus system-role messages).
    System,
    /// The conversational message at this index — counting
    /// only non-system messages, in request order.
    Message { index: usize },
}

/// The stable/volatile split of one request, plus the
/// breakpoint decision. Reporting only: nothing is removed or
/// reordered by planning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptCachePlan {
    /// Conversational messages in the stable prefix.
    pub stable_message_count: usize,
    /// Conversational messages in the volatile tail.
    pub volatile_message_count: usize,
    /// Estimated stable-prefix size (system + tools + stable
    /// messages) that the minimum-size gate judges.
    pub stable_tokens: crate::token_estimates::TokenEstimate,
    /// Whether the provider advertised breakpoint support.
    pub supported: bool,
    /// The breakpoint to emit, when one is warranted.
    pub breakpoint: Option<BreakpointTarget>,
}

/// Split a request's conversational (non-system) messages into
/// stable prefix and volatile tail under `policy`.
#[must_use]
pub fn split_conversation<'a>(
    messages: &'a [Message],
    policy: &CachePolicy,
) -> (Vec<&'a Message>, Vec<&'a Message>) {
    let conversational: Vec<&Message> = messages
        .iter()
        .filter(|message| message.role != Role::System)
        .collect();
    let stable_count = conversational
        .len()
        .saturating_sub(policy.volatile_tail_messages);
    let (stable, volatile) = conversational.split_at(stable_count);
    (stable.to_vec(), volatile.to_vec())
}

fn system_prefix_tokens(request: &ChatRequest) -> u64 {
    let mut tokens = 0u64;
    if let Some(system) = &request.system {
        tokens += estimate_text_tokens(system).tokens;
    }
    for message in &request.messages {
        if message.role == Role::System {
            tokens += estimate_message_tokens(message).tokens;
        }
    }
    tokens
}

fn system_prefix_present(request: &ChatRequest) -> bool {
    let prompt_present = request
        .system
        .as_deref()
        .is_some_and(|system| !system.is_empty());
    prompt_present
        || request
            .messages
            .iter()
            .any(|message| message.role == Role::System && !message.text_content().is_empty())
}

/// Plan cache breakpoints for one request. Pure and total:
/// unsupported, undersized, and empty prefixes all yield
/// `breakpoint: None` with the split still reported for
/// budgeting.
#[must_use]
pub fn plan_prompt_cache(
    request: &ChatRequest,
    capabilities: &ProviderCapabilities,
    policy: &CachePolicy,
) -> PromptCachePlan {
    let (stable, volatile) = split_conversation(&request.messages, policy);
    let mut stable_tokens =
        system_prefix_tokens(request) + estimate_tools_tokens(&request.tools).tokens;
    for message in &stable {
        stable_tokens += estimate_message_tokens(message).tokens;
    }
    let stable_tokens = crate::token_estimates::TokenEstimate {
        tokens: stable_tokens,
        basis: crate::token_estimates::EstimateBasis::CharsPerFour,
    };
    let supported = capabilities.supports_cache_breakpoints;
    let breakpoint = if !supported || stable_tokens.tokens < capabilities.min_cacheable_tokens {
        None
    } else if let Some(index) = stable
        .iter()
        .rposition(|message| !message.content.is_empty())
    {
        Some(BreakpointTarget::Message { index })
    } else if system_prefix_present(request) {
        Some(BreakpointTarget::System)
    } else if !request.tools.is_empty() {
        Some(BreakpointTarget::Tools)
    } else {
        None
    };
    PromptCachePlan {
        stable_message_count: stable.len(),
        volatile_message_count: volatile.len(),
        stable_tokens,
        supported,
        breakpoint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ActionKind, ToolSpec};
    use serde_json::json;

    fn supported() -> ProviderCapabilities {
        ProviderCapabilities::ephemeral_breakpoints(0)
    }

    fn tool() -> ToolSpec {
        ToolSpec {
            name: "nav".to_string(),
            description: "go".to_string(),
            input_schema: json!({}),
            kind: ActionKind::Navigate,
        }
    }

    #[test]
    fn unsupported_metadata_suppresses_breakpoints_for_any_request() {
        // Gating consults the capabilities value only: the same
        // rich request that earns a breakpoint under supported
        // metadata earns none under unsupported metadata,
        // whatever provider id the caller had in mind.
        let mut request = ChatRequest::simple("m", "latest");
        request.system = Some("stable system".to_string());
        request
            .messages
            .insert(0, Message::user("established context"));
        let denied = plan_prompt_cache(
            &request,
            &ProviderCapabilities::UNSUPPORTED,
            &CachePolicy::default(),
        );
        assert!(!denied.supported);
        assert_eq!(denied.breakpoint, None);
        assert_eq!(denied.stable_message_count, 1);
        let allowed = plan_prompt_cache(&request, &supported(), &CachePolicy::default());
        assert!(allowed.supported);
        assert_eq!(
            allowed.breakpoint,
            Some(BreakpointTarget::Message { index: 0 })
        );
    }

    #[test]
    fn stable_prefix_meets_minimum_size_gate() {
        let capabilities = ProviderCapabilities::ephemeral_breakpoints(100);
        let small = ChatRequest {
            system: Some("brief".to_string()),
            messages: vec![Message::user("hi"), Message::user("again")],
            ..ChatRequest::simple("m", "x")
        };
        let plan = plan_prompt_cache(&small, &capabilities, &CachePolicy::default());
        assert_eq!(
            plan.breakpoint, None,
            "5-ish estimated tokens is below the floor"
        );
        let padded = "x".repeat(4000);
        let mut request = ChatRequest::simple("m", "latest");
        request.system = Some(padded);
        request.messages.insert(0, Message::user("context"));
        let plan = plan_prompt_cache(&request, &capabilities, &CachePolicy::default());
        assert!(plan.stable_tokens.tokens >= 1000);
        assert_eq!(
            plan.breakpoint,
            Some(BreakpointTarget::Message { index: 0 })
        );
    }

    #[test]
    fn volatile_tail_boundaries_split_conversation() {
        let messages = vec![
            Message::user("one"),
            Message::assistant("two"),
            Message::user("three"),
        ];
        let (stable, volatile) = split_conversation(&messages, &CachePolicy::new(1));
        assert_eq!(stable.len(), 2);
        assert_eq!(volatile.len(), 1);
        let (stable, volatile) = split_conversation(&messages, &CachePolicy::new(0));
        assert_eq!(stable.len(), 3);
        assert!(volatile.is_empty());
        let (stable, volatile) = split_conversation(&messages, &CachePolicy::new(99));
        assert!(stable.is_empty());
        assert_eq!(volatile.len(), 3);
        let (stable, volatile) = split_conversation(&[], &CachePolicy::default());
        assert!(stable.is_empty() && volatile.is_empty());
    }

    #[test]
    fn system_role_messages_are_prefix_never_volatile_or_targets() {
        let mut request = ChatRequest::simple("m", "question");
        request.messages.insert(
            0,
            Message {
                role: Role::System,
                content: vec![crate::contracts::ContentBlock::Text {
                    text: "be brief".to_string(),
                }],
            },
        );
        request.messages.insert(1, Message::user("earlier"));
        // Conversational view: [earlier, question]; tail 1
        // leaves "earlier" stable at conversational index 0.
        let plan = plan_prompt_cache(&request, &supported(), &CachePolicy::default());
        assert_eq!(plan.stable_message_count, 1);
        assert_eq!(plan.volatile_message_count, 1);
        assert_eq!(
            plan.breakpoint,
            Some(BreakpointTarget::Message { index: 0 })
        );
    }

    #[test]
    fn breakpoint_falls_back_over_empty_stable_messages() {
        let mut request = ChatRequest::simple("m", "latest");
        request.messages.insert(0, Message::user("substantive"));
        request.messages.insert(
            1,
            Message {
                role: Role::User,
                content: Vec::new(),
            },
        );
        // Default tail 1: the empty message is last-stable;
        // the breakpoint walks back to the substantive one.
        let plan = plan_prompt_cache(&request, &supported(), &CachePolicy::default());
        assert_eq!(
            plan.breakpoint,
            Some(BreakpointTarget::Message { index: 0 })
        );
        // All stable messages empty and no system prompt: fall
        // through to tools, then to nothing.
        let mut tools_only = ChatRequest::simple("m", "latest");
        tools_only.messages = vec![
            Message {
                role: Role::User,
                content: Vec::new(),
            },
            Message::user("latest"),
        ];
        tools_only.tools = vec![tool()];
        let plan = plan_prompt_cache(&tools_only, &supported(), &CachePolicy::default());
        assert_eq!(plan.breakpoint, Some(BreakpointTarget::Tools));
        tools_only.tools.clear();
        let plan = plan_prompt_cache(&tools_only, &supported(), &CachePolicy::default());
        assert_eq!(plan.breakpoint, None);
    }

    #[test]
    fn system_only_prefix_targets_system_and_single_turns_get_nothing() {
        let mut request = ChatRequest::simple("m", "only turn");
        request.system = Some("standing instructions".to_string());
        let plan = plan_prompt_cache(&request, &supported(), &CachePolicy::default());
        assert_eq!(plan.stable_message_count, 0);
        assert_eq!(plan.breakpoint, Some(BreakpointTarget::System));
        let bare = ChatRequest::simple("m", "only turn");
        let plan = plan_prompt_cache(&bare, &supported(), &CachePolicy::default());
        assert_eq!(plan.breakpoint, None);
    }

    #[test]
    fn default_policy_keeps_latest_turn_volatile() {
        assert_eq!(CachePolicy::default().volatile_tail_messages, 1);
        let ephemeral = ProviderCapabilities::ephemeral_breakpoints(9);
        assert!(ephemeral.supports_cache_breakpoints);
        assert_eq!(ephemeral.min_cacheable_tokens, 9);
    }
}
