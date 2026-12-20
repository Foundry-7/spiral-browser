//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Token estimates for budgeting (M2-23, M2-18 follow-on slice 9).
//! Every number this module produces is an *estimate*, by type:
//! [`TokenEstimate`] carries its [`EstimateBasis`] everywhere it
//! travels, so an estimate can never be passed off as a provider
//! counter. The single heuristic is characters-per-token (four
//! characters per token, per text span, rounded up) plus fixed
//! per-message and per-tool overhead allowances. That is a fair
//! approximation for English prose and a poor one for dense
//! scripts — CJK text runs near one character per token, so the
//! heuristic understates it several-fold. The estimate is only
//! ever a pre-flight budgeting input; [`reconcile_usage`] compares
//! it against the provider's [`Usage`] counters after the fact,
//! and [`calibration_summary`] aggregates that drift honestly
//! instead of correcting it silently.
//!
//! Provider neutrality, stated plainly: thinking blocks are
//! counted because Anthropic replays them (and is billed for
//! them); OpenAI-compatible endpoints drop them, so estimates
//! for those endpoints overstate input until reconciliation.
//! Tool inputs are measured over their serialised JSON.

use serde::{Deserialize, Serialize};

use crate::contracts::{ChatRequest, ContentBlock, Message, Usage};

/// Fixed allowance per message for role/framing tokens the
/// heuristic cannot see. An assumption, labelled as such by
/// [`EstimateBasis`]; not a measured constant.
pub const MESSAGE_OVERHEAD_TOKENS: u64 = 4;

/// Fixed allowance per tool definition for framing tokens.
pub const TOOL_OVERHEAD_TOKENS: u64 = 4;

/// How a [`TokenEstimate`] was produced. The label travels with
/// the value (compare `ScoreProvenance` in `crate::advisory_models`):
/// nothing here is measured, and the type system keeps it that
/// way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EstimateBasis {
    /// ceil(characters / 4) per span, plus fixed overheads.
    CharsPerFour,
}

impl EstimateBasis {
    /// Stable label for display and logs.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            EstimateBasis::CharsPerFour => "estimated (chars/4 heuristic)",
        }
    }
}

/// A token count known only by estimation. `tokens` is the
/// estimate; `basis` says how it was derived. Provider-reported
/// counters are [`Usage`], never this type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenEstimate {
    pub tokens: u64,
    pub basis: EstimateBasis,
}

impl TokenEstimate {
    /// Provenance label: estimates are always estimates.
    #[must_use]
    pub fn provenance_label(self) -> &'static str {
        "estimated"
    }

    fn chars_per_four(tokens: u64) -> Self {
        Self {
            tokens,
            basis: EstimateBasis::CharsPerFour,
        }
    }
}

/// Estimate the tokens in one text span: characters (not bytes)
/// divided by four, rounded up. Empty text estimates zero.
#[must_use]
pub fn estimate_text_tokens(text: &str) -> TokenEstimate {
    let chars = text.chars().count() as u64;
    TokenEstimate::chars_per_four(chars.div_ceil(4))
}

/// Estimate one message: overhead plus every block's span.
/// Tool invocations measure name plus serialised input JSON;
/// thinking blocks measure their text (see the module docs on
/// provider neutrality).
#[must_use]
pub fn estimate_message_tokens(message: &Message) -> TokenEstimate {
    let mut tokens = MESSAGE_OVERHEAD_TOKENS;
    for block in &message.content {
        tokens += match block {
            ContentBlock::Text { text } | ContentBlock::Thinking { text, .. } => {
                estimate_text_tokens(text).tokens
            }
            ContentBlock::ToolUse { name, input, .. } => {
                estimate_text_tokens(name).tokens + estimate_text_tokens(&input.to_string()).tokens
            }
            ContentBlock::ToolResult { content, .. } => estimate_text_tokens(content).tokens,
        };
    }
    TokenEstimate::chars_per_four(tokens)
}

/// Estimate the tool definitions of a request: per-tool overhead
/// plus name, description, and serialised schema spans.
#[must_use]
pub fn estimate_tools_tokens(tools: &[crate::contracts::ToolSpec]) -> TokenEstimate {
    let mut tokens = 0u64;
    for tool in tools {
        tokens += TOOL_OVERHEAD_TOKENS
            + estimate_text_tokens(&tool.name).tokens
            + estimate_text_tokens(&tool.description).tokens
            + estimate_text_tokens(&tool.input_schema.to_string()).tokens;
    }
    TokenEstimate::chars_per_four(tokens)
}

/// Estimate a whole request: system prompt (when present), every
/// message, and every tool definition.
#[must_use]
pub fn estimate_request_tokens(request: &ChatRequest) -> TokenEstimate {
    let mut tokens = estimate_tools_tokens(&request.tools).tokens;
    if let Some(system) = &request.system {
        tokens += estimate_text_tokens(system).tokens;
    }
    for message in &request.messages {
        tokens += estimate_message_tokens(message).tokens;
    }
    TokenEstimate::chars_per_four(tokens)
}

/// Whether an input estimate could be reconciled against
/// provider counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationStatus {
    /// The provider reported counters; deltas are present.
    Reconciled,
    /// The provider reported no input counter (zero in every
    /// field, as parsers default missing usage), so the
    /// estimate stands uncorrected. A genuine zero-token
    /// request does not occur in practice.
    Unreported,
}

/// One estimate set against one provider [`Usage`] report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReconciliation {
    pub estimated_input: TokenEstimate,
    /// Total reported input tokens (cache subsets included),
    /// when the provider reported any.
    pub reported_input_tokens: Option<u64>,
    /// Reported output tokens, when the provider reported any.
    pub reported_output_tokens: Option<u64>,
    /// Reported minus estimated input tokens; negative means
    /// the estimate overstated. `None` when unreported.
    pub delta_input_tokens: Option<i64>,
    pub status: ReconciliationStatus,
}

fn signed_delta(reported: u64, estimated: u64) -> i64 {
    let delta = i128::from(reported) - i128::from(estimated);
    i64::try_from(delta).unwrap_or(if delta < 0 { i64::MIN } else { i64::MAX })
}

/// Reconcile an input-token estimate against provider counters.
/// Reconciliation never rewrites the estimate; it reports the
/// drift beside it.
#[must_use]
pub fn reconcile_usage(estimated_input: TokenEstimate, usage: &Usage) -> UsageReconciliation {
    let reported_input = if usage.input_tokens == 0 {
        None
    } else {
        Some(usage.input_tokens)
    };
    let reported_output = if usage.output_tokens == 0 {
        None
    } else {
        Some(usage.output_tokens)
    };
    let (delta_input_tokens, status) = match reported_input {
        Some(reported) => (
            Some(signed_delta(reported, estimated_input.tokens)),
            ReconciliationStatus::Reconciled,
        ),
        None => (None, ReconciliationStatus::Unreported),
    };
    UsageReconciliation {
        estimated_input,
        reported_input_tokens: reported_input,
        reported_output_tokens: reported_output,
        delta_input_tokens,
        status,
    }
}

/// Aggregate estimate drift over reported samples only:
/// estimates from unreported responses are excluded from both
/// sums so the comparison stays like-for-like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalibrationSummary {
    /// Total samples seen, reported and unreported.
    pub samples: usize,
    /// Samples whose provider reported an input counter.
    pub reported_samples: usize,
    pub estimated_input_total: u64,
    pub reported_input_total: u64,
    /// Reported minus estimated over the reported samples.
    pub delta_input_total: i64,
}

/// Summarise `(estimate, usage)` pairs. Unreported samples count
/// toward `samples` only (see the type docs).
#[must_use]
pub fn calibration_summary(samples: &[(TokenEstimate, Usage)]) -> CalibrationSummary {
    let mut summary = CalibrationSummary {
        samples: samples.len(),
        ..CalibrationSummary::default()
    };
    for (estimate, usage) in samples {
        if usage.input_tokens == 0 {
            continue;
        }
        summary.reported_samples += 1;
        summary.estimated_input_total += estimate.tokens;
        summary.reported_input_total += usage.input_tokens;
    }
    summary.delta_input_total =
        signed_delta(summary.reported_input_total, summary.estimated_input_total);
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ActionKind, Role, ToolSpec};
    use serde_json::json;

    fn usage(input: u64, output: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        }
    }

    #[test]
    fn text_estimates_round_up_by_characters_not_bytes() {
        assert_eq!(estimate_text_tokens("").tokens, 0);
        assert_eq!(estimate_text_tokens("a").tokens, 1);
        assert_eq!(estimate_text_tokens("abcd").tokens, 1);
        assert_eq!(estimate_text_tokens("abcde").tokens, 2);
        // Four 2-byte characters: one token by characters (the
        // pinned semantics), two by bytes. CJK density is the
        // documented blind spot reconciliation exists to catch.
        assert_eq!(estimate_text_tokens("éééé").tokens, 1);
        let estimate = estimate_text_tokens("abcd");
        assert_eq!(estimate.basis, EstimateBasis::CharsPerFour);
        assert_eq!(estimate.basis.label(), "estimated (chars/4 heuristic)");
        assert_eq!(estimate.provenance_label(), "estimated");
    }

    #[test]
    fn message_estimates_count_overhead_and_every_block_kind() {
        // Overhead 4 + "abcd" (1) = 5.
        assert_eq!(estimate_message_tokens(&Message::user("abcd")).tokens, 5);
        let rich = Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Thinking {
                    text: "abcd".to_string(),
                    signature: None,
                },
                ContentBlock::ToolUse {
                    id: "t1".to_string(),
                    name: "nav".to_string(),
                    input: json!({}),
                },
            ],
        };
        // Overhead 4 + thinking 1 + name "nav" 1 + "{}" 1 = 7.
        assert_eq!(estimate_message_tokens(&rich).tokens, 7);
        let result = Message {
            role: Role::Tool,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "t1".to_string(),
                content: "abcdefgh".to_string(),
                is_error: false,
            }],
        };
        // Overhead 4 + 2 = 6.
        assert_eq!(estimate_message_tokens(&result).tokens, 6);
        let empty = Message {
            role: Role::User,
            content: Vec::new(),
        };
        assert_eq!(
            estimate_message_tokens(&empty).tokens,
            MESSAGE_OVERHEAD_TOKENS
        );
    }

    #[test]
    fn request_estimates_sum_system_messages_and_tools() {
        let mut request = ChatRequest::simple("m", "abcd");
        request.system = Some("wxyz".to_string());
        request.tools = vec![ToolSpec {
            name: "nav".to_string(),
            description: "go".to_string(),
            input_schema: json!({}),
            kind: ActionKind::Navigate,
        }];
        // System 1 + message (4 + 1) + tool (4 + 1 + 1 + 1) = 13.
        assert_eq!(estimate_request_tokens(&request).tokens, 13);
        assert_eq!(estimate_tools_tokens(&request.tools).tokens, 7);
    }

    #[test]
    fn reconciliation_reports_signed_drift_and_unreported_counters() {
        let estimate = estimate_text_tokens("abcd");
        let over = reconcile_usage(estimate, &usage(5, 2));
        assert_eq!(over.status, ReconciliationStatus::Reconciled);
        assert_eq!(over.reported_input_tokens, Some(5));
        assert_eq!(over.reported_output_tokens, Some(2));
        assert_eq!(over.delta_input_tokens, Some(4));
        let under = reconcile_usage(estimate, &usage(1, 0));
        assert_eq!(under.delta_input_tokens, Some(0));
        let unreported = reconcile_usage(estimate, &usage(0, 0));
        assert_eq!(unreported.status, ReconciliationStatus::Unreported);
        assert_eq!(unreported.reported_input_tokens, None);
        assert_eq!(unreported.delta_input_tokens, None);
        // Output-only reports (streaming finish events) still
        // surface the output counter beside the unreported input.
        let output_only = reconcile_usage(estimate, &usage(0, 9));
        assert_eq!(output_only.status, ReconciliationStatus::Unreported);
        assert_eq!(output_only.reported_output_tokens, Some(9));
    }

    #[test]
    fn calibration_sums_reported_samples_only() {
        let estimate = estimate_text_tokens("abcd");
        let summary = calibration_summary(&[
            (estimate, usage(3, 1)),
            (estimate, usage(0, 0)),
            (estimate, usage(5, 1)),
        ]);
        assert_eq!(summary.samples, 3);
        assert_eq!(summary.reported_samples, 2);
        assert_eq!(summary.estimated_input_total, 2);
        assert_eq!(summary.reported_input_total, 8);
        assert_eq!(summary.delta_input_total, 6);
        assert_eq!(calibration_summary(&[]), CalibrationSummary::default());
    }
}
