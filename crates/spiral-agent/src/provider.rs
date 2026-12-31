//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Provider adapters over reqwest + eventsource-stream:
//! Anthropic Messages (including thinking-block replay),
//! OpenAI-compatible chat completions, and Ollama via its
//! OpenAI-compatible endpoint. The `genai` trial is deferred to
//! its own decision point (recorded in the M2-18 task Result),
//! not silently dropped.
//!
//! Every request leaving the process passes three gates in
//! [`ProviderClient`]: the confined egress policy
//! (`EgressPolicy::confined`, restricted to the provider's own
//! host — the M2-10 follow-up this slice lands), a write-ahead
//! digest-only ledger entry, and only then the wire. Redirects
//! are not followed by reqwest here: a provider redirect would
//! move egress off the checked host.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use eventsource_stream::Eventsource;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use spiral_net::EgressPolicy;
use thiserror::Error;

use crate::contracts::{
    ChatRequest, ChatResponse, ContentBlock, Message, Role, StopKind, StopReason, Usage,
};
use crate::ledger::EgressLedger;
use crate::models_dev::ModelCost;
use crate::prompt_cache::{
    plan_prompt_cache, BreakpointTarget, CachePolicy, PromptCachePlan, ProviderCapabilities,
};
use crate::spend_window::{price_usage, project_request_microusd, SpendError, SpendTracker};
use crate::token_estimates::estimate_request_tokens;

/// Remove a leading UTF-8 BOM (EF BB BF) from a byte stream before handing it to
/// `eventsource-stream` 0.2.3, which panics when the first chunk starts with
/// U+FEFF (RUSTSEC-2026-0733). The prefix is buffered across chunk boundaries
/// until it is decided, then every subsequent chunk passes through unchanged.
fn strip_leading_utf8_bom<S, E>(stream: S) -> impl Stream<Item = Result<Bytes, E>>
where
    S: Stream<Item = Result<Bytes, E>>,
{
    enum State<S> {
        Buffering { stream: Pin<Box<S>>, buf: Vec<u8> },
        Passing { stream: Pin<Box<S>> },
        Done,
    }
    futures_util::stream::unfold(
        State::Buffering {
            stream: Box::pin(stream),
            buf: Vec::new(),
        },
        |state| async move {
            match state {
                State::Buffering {
                    mut stream,
                    mut buf,
                } => loop {
                    if buf.len() >= 3 {
                        let start = if buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
                            3
                        } else {
                            0
                        };
                        let out = Bytes::from(buf.split_off(start));
                        if out.is_empty() {
                            return stream
                                .next()
                                .await
                                .map(|item| (item, State::Passing { stream }));
                        }
                        return Some((Ok(out), State::Passing { stream }));
                    }
                    if !buf.is_empty() && ![0xEF, 0xBB, 0xBF].starts_with(&buf) {
                        let out = Bytes::from(buf);
                        return Some((Ok(out), State::Passing { stream }));
                    }
                    match stream.next().await {
                        Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
                        Some(Err(error)) => return Some((Err(error), State::Passing { stream })),
                        None => {
                            if buf.is_empty() {
                                return None;
                            }
                            return Some((Ok(Bytes::from(buf)), State::Done));
                        }
                    }
                },
                State::Passing { mut stream } => stream
                    .next()
                    .await
                    .map(|item| (item, State::Passing { stream })),
                State::Done => None,
            }
        },
    )
}

/// Provider failures. Messages never contain API keys or full
/// request bodies; HTTP error snippets are truncated.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProviderError {
    #[error("egress refused by confined policy: {0}")]
    EgressDenied(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("provider HTTP {status}: {snippet}")]
    HttpStatus { status: u16, snippet: String },
    #[error("provider response parse error: {0}")]
    Parse(String),
    #[error("ledger error: {0}")]
    Ledger(String),
    /// Spend-window refusal (pre-flight) or accounting failure
    /// (post-response). The request is never sent on a
    /// pre-flight refusal; see `crate::spend_window`.
    #[error("spend window: {0}")]
    Spend(#[from] SpendError),
}

/// One streamed fragment from a provider.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    TextDelta(String),
    ThinkingDelta(String),
    ToolUseStart {
        id: String,
        name: String,
    },
    ToolUseInput {
        json_fragment: String,
    },
    Done {
        stop_reason: StopReason,
        usage: Usage,
    },
}

fn stop(kind: StopKind, raw: &str) -> StopReason {
    StopReason {
        kind,
        raw: Some(raw.to_string()),
    }
}

fn truncate_snippet(text: &str) -> String {
    text.chars().take(300).collect()
}

/// The request's model wins; an empty request model falls back
/// to the provider's configured default (adapters require a
/// model on the wire, and `ChatRequest::simple` always sets one).
fn effective_model(request_model: &str, provider_default: &str) -> String {
    if request_model.is_empty() {
        provider_default.to_string()
    } else {
        request_model.to_string()
    }
}

fn trim_base(base: &str) -> String {
    base.trim_end_matches('/').to_string()
}

/// A provider wire-format adapter. Implementations translate
/// between the neutral contracts and one provider's JSON/SSE;
/// transport, egress, and ledger live in [`ProviderClient`].
pub trait LlmProvider: Send + Sync {
    /// Stable provider id for ledger subjects and vault keys.
    fn provider_id(&self) -> &str;
    /// Full endpoint URL for chat completions.
    fn endpoint(&self) -> String;
    /// The provider host (for the confined-egress allowlist).
    fn host(&self) -> String;
    /// Request headers (auth included; never logged).
    fn headers(&self) -> Vec<(String, String)>;
    /// Build the JSON request body for `req`.
    fn build_body(&self, req: &ChatRequest, stream: bool) -> Value;
    /// Cache capability metadata (M2-23): whether this adapter
    /// accepts explicit prompt-cache breakpoints, and the
    /// estimated-token floor for placing one. The default is
    /// unsupported — breakpoint gating consults this metadata
    /// only, never the provider-id string.
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::UNSUPPORTED
    }
    /// Build the body under a cache plan. The default ignores
    /// the plan (automatic-caching endpoints need no directive);
    /// adapters advertising breakpoint support emit exactly
    /// the planned breakpoint.
    fn build_body_with_plan(
        &self,
        req: &ChatRequest,
        _plan: &PromptCachePlan,
        stream: bool,
    ) -> Value {
        self.build_body(req, stream)
    }
    /// Parse a non-streaming completion body.
    fn parse_completion(&self, body: &Value) -> Result<ChatResponse, ProviderError>;
    /// Parse one SSE event. `Ok(None)` means "no surface event"
    /// (pings, keepalives, protocol bookkeeping).
    fn parse_stream_event(
        &self,
        event_type: &str,
        data: &str,
    ) -> Result<Option<StreamEvent>, ProviderError>;
}

/// Anthropic Messages adapter (`/v1/messages`).
#[derive(Clone, Debug)]
pub struct AnthropicProvider {
    base_url: String,
    model: String,
    api_key: Option<String>,
}

impl AnthropicProvider {
    /// Telemetry-free constructor: explicit base URL, model, and
    /// key (resolved from the vault by the caller, never stored
    /// by the crate beyond this struct's lifetime).
    #[must_use]
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            base_url: trim_base(&base_url.into()),
            model: model.into(),
            api_key,
        }
    }

    /// The public Anthropic endpoint with an explicit key.
    #[must_use]
    pub fn api_anthropic(model: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self::new("https://api.anthropic.com/v1", model, Some(api_key.into()))
    }
}

fn anthropic_block(block: &ContentBlock) -> Value {
    match block {
        ContentBlock::Text { text } => json!({"type": "text", "text": text}),
        ContentBlock::Thinking { text, signature } => {
            let mut value = json!({"type": "thinking", "thinking": text});
            if let Some(sig) = signature {
                value["signature"] = json!(sig);
            }
            value
        }
        ContentBlock::ToolUse { id, name, input } => {
            json!({"type": "tool_use", "id": id, "name": name, "input": input})
        }
        ContentBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => json!({
            "type": "tool_result",
            "tool_use_id": tool_use_id,
            "content": content,
            "is_error": is_error
        }),
    }
}

fn ephemeral_cache_control() -> Value {
    json!({"type": "ephemeral"})
}

/// Anthropic Messages body, optionally with the single planned
/// cache breakpoint (M2-23). With no plan — or a plan without a
/// breakpoint — the body is exactly the pre-cache shape: system
/// as one joined string, no `cache_control` anywhere.
fn anthropic_body(
    req: &ChatRequest,
    default_model: &str,
    stream: bool,
    plan: Option<&PromptCachePlan>,
) -> Value {
    let mut system_parts: Vec<String> = Vec::new();
    if let Some(system) = &req.system {
        system_parts.push(system.clone());
    }
    let mut messages = Vec::new();
    // Conversational (non-system) messages map 1:1 onto wire
    // messages in order — the index space the planner uses.
    let mut conversational_wire: Vec<usize> = Vec::new();
    for message in &req.messages {
        match message.role {
            Role::System => system_parts.push(message.text_content()),
            Role::Tool | Role::User => {
                conversational_wire.push(messages.len());
                messages.push(json!({
                    "role": "user",
                    "content": message.content.iter().map(anthropic_block).collect::<Vec<_>>()
                }));
            }
            Role::Assistant => {
                conversational_wire.push(messages.len());
                messages.push(json!({
                    "role": "assistant",
                    "content": message.content.iter().map(anthropic_block).collect::<Vec<_>>()
                }));
            }
        }
    }
    let mut body = json!({
        "model": effective_model(&req.model, default_model),
        "max_tokens": req.max_tokens.unwrap_or(4096),
        "messages": messages,
        "stream": stream,
    });
    let breakpoint = plan.and_then(|plan| plan.breakpoint);
    let system_text = system_parts.join("\n\n");
    if breakpoint == Some(BreakpointTarget::System) && !system_text.is_empty() {
        body["system"] = json!([{
            "type": "text",
            "text": system_text,
            "cache_control": ephemeral_cache_control(),
        }]);
    } else if !system_parts.is_empty() {
        body["system"] = json!(system_text);
    }
    if !req.tools.is_empty() {
        let mut tools: Vec<Value> = req
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.input_schema,
                })
            })
            .collect();
        if breakpoint == Some(BreakpointTarget::Tools) {
            if let Some(last) = tools.last_mut() {
                last["cache_control"] = ephemeral_cache_control();
            }
        }
        body["tools"] = json!(tools);
    }
    if let Some(BreakpointTarget::Message { index }) = breakpoint {
        if let Some(wire_index) = conversational_wire.get(index) {
            if let Some(blocks) = body["messages"][*wire_index]["content"].as_array_mut() {
                if let Some(last) = blocks.last_mut() {
                    last["cache_control"] = ephemeral_cache_control();
                }
            }
        }
    }
    if let Some(temperature) = req.temperature {
        body["temperature"] = json!(temperature);
    }
    body
}

fn anthropic_stop(raw: &str) -> StopReason {
    match raw {
        "end_turn" => stop(StopKind::EndTurn, raw),
        "tool_use" => stop(StopKind::ToolUse, raw),
        "max_tokens" => stop(StopKind::MaxTokens, raw),
        "stop_sequence" => stop(StopKind::EndTurn, raw),
        other => stop(StopKind::Other, other),
    }
}

fn anthropic_block_parse(block: &Value) -> Option<ContentBlock> {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => Some(ContentBlock::Text {
            text: block
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }),
        Some("thinking") => Some(ContentBlock::Thinking {
            text: block
                .get("thinking")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            signature: block
                .get("signature")
                .and_then(Value::as_str)
                .map(str::to_string),
        }),
        Some("tool_use") => Some(ContentBlock::ToolUse {
            id: block
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            name: block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            input: block.get("input").cloned().unwrap_or(Value::Null),
        }),
        _ => None,
    }
}

impl LlmProvider for AnthropicProvider {
    fn provider_id(&self) -> &str {
        "anthropic"
    }

    fn endpoint(&self) -> String {
        format!("{}/messages", self.base_url)
    }

    fn host(&self) -> String {
        host_of(&self.endpoint())
    }

    fn headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![
            ("anthropic-version".to_string(), "2023-06-01".to_string()),
            ("content-type".to_string(), "application/json".to_string()),
        ];
        if let Some(key) = &self.api_key {
            headers.push(("x-api-key".to_string(), key.clone()));
        }
        headers
    }

    fn build_body(&self, req: &ChatRequest, stream: bool) -> Value {
        anthropic_body(req, &self.model, stream, None)
    }

    fn capabilities(&self) -> ProviderCapabilities {
        // Anthropic's published minimum cacheable prefix is
        // 1024 tokens; the planner gates on the estimate.
        ProviderCapabilities::ephemeral_breakpoints(1024)
    }

    fn build_body_with_plan(
        &self,
        req: &ChatRequest,
        plan: &PromptCachePlan,
        stream: bool,
    ) -> Value {
        // Defence in depth: the planner already gated on these
        // capabilities, but an adapter must never emit a
        // directive its own metadata disavows.
        if self.capabilities().supports_cache_breakpoints {
            anthropic_body(req, &self.model, stream, Some(plan))
        } else {
            anthropic_body(req, &self.model, stream, None)
        }
    }

    fn parse_completion(&self, body: &Value) -> Result<ChatResponse, ProviderError> {
        let blocks = body
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| ProviderError::Parse("missing content array".to_string()))?;
        let message = Message {
            role: Role::Assistant,
            content: blocks.iter().filter_map(anthropic_block_parse).collect(),
        };
        // Anthropic reports cache counters disjoint from
        // `input_tokens`; normalise onto the contracts
        // invariant (cache subsets of the input total).
        let uncached = body
            .pointer("/usage/input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_read = body
            .pointer("/usage/cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_write = body
            .pointer("/usage/cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let input_total = uncached
            .checked_add(cache_read)
            .and_then(|total| total.checked_add(cache_write))
            .ok_or_else(|| ProviderError::Parse("usage token counters overflow".to_string()))?;
        let usage = Usage {
            input_tokens: input_total,
            output_tokens: body
                .pointer("/usage/output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
        };
        let raw_stop = body
            .get("stop_reason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn");
        Ok(ChatResponse {
            message,
            stop_reason: anthropic_stop(raw_stop),
            usage,
        })
    }

    fn parse_stream_event(
        &self,
        event_type: &str,
        data: &str,
    ) -> Result<Option<StreamEvent>, ProviderError> {
        if data.trim().is_empty() || event_type == "ping" {
            return Ok(None);
        }
        let value: Value = serde_json::from_str(data)
            .map_err(|e| ProviderError::Parse(format!("stream JSON: {e}")))?;
        Ok(match event_type {
            "content_block_start" => {
                let block = value.pointer("/content_block");
                match block.and_then(|b| b.get("type")).and_then(Value::as_str) {
                    Some("tool_use") => Some(StreamEvent::ToolUseStart {
                        id: block
                            .and_then(|b| b.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        name: block
                            .and_then(|b| b.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    }),
                    _ => None,
                }
            }
            "content_block_delta" => {
                let delta = value.pointer("/delta");
                match delta.and_then(|d| d.get("type")).and_then(Value::as_str) {
                    Some("text_delta") => Some(StreamEvent::TextDelta(
                        delta
                            .and_then(|d| d.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    )),
                    Some("thinking_delta") => Some(StreamEvent::ThinkingDelta(
                        delta
                            .and_then(|d| d.get("thinking"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    )),
                    Some("input_json_delta") => Some(StreamEvent::ToolUseInput {
                        json_fragment: delta
                            .and_then(|d| d.get("partial_json"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    }),
                    _ => None,
                }
            }
            "message_delta" => {
                let raw_stop = value
                    .pointer("/delta/stop_reason")
                    .and_then(Value::as_str)
                    .unwrap_or("end_turn");
                Some(StreamEvent::Done {
                    stop_reason: anthropic_stop(raw_stop),
                    usage: Usage {
                        input_tokens: 0,
                        output_tokens: value
                            .pointer("/usage/output_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        cache_read_tokens: 0,
                        cache_write_tokens: 0,
                    },
                })
            }
            "message_stop" => Some(StreamEvent::Done {
                stop_reason: stop(StopKind::EndTurn, "message_stop"),
                usage: Usage::default(),
            }),
            _ => None,
        })
    }
}

/// OpenAI-compatible chat completions (`/chat/completions`).
/// Used directly for any OpenAI-compatible endpoint and, via
/// [`OllamaProvider`], for local Ollama.
#[derive(Clone, Debug)]
pub struct OpenAiProvider {
    base_url: String,
    model: String,
    api_key: Option<String>,
    id: String,
}

impl OpenAiProvider {
    /// Explicit base URL, model, and optional key.
    #[must_use]
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            base_url: trim_base(&base_url.into()),
            model: model.into(),
            api_key,
            id: "openai-compatible".to_string(),
        }
    }

    /// The public OpenAI endpoint with an explicit key.
    #[must_use]
    pub fn api_openai(model: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self::new("https://api.openai.com/v1", model, Some(api_key.into()))
    }

    fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }
}

fn openai_messages(req: &ChatRequest) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(system) = &req.system {
        out.push(json!({"role": "system", "content": system}));
    }
    for message in &req.messages {
        if message.role == Role::Tool {
            for block in &message.content {
                if let ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    ..
                } = block
                {
                    out.push(json!({
                        "role": "tool",
                        "tool_call_id": tool_use_id,
                        "content": content,
                    }));
                }
            }
            continue;
        }
        let mut text = String::new();
        let mut tool_calls = Vec::new();
        for block in &message.content {
            match block {
                ContentBlock::Text { text: t } => text.push_str(t),
                ContentBlock::ToolUse { id, name, input } => {
                    tool_calls.push(json!({
                        "id": id,
                        "type": "function",
                        "function": {"name": name, "arguments": input.to_string()},
                    }));
                }
                // OpenAI-compatible endpoints have no thinking
                // replay: thinking blocks are dropped here and
                // only replayed on Anthropic.
                ContentBlock::Thinking { .. } | ContentBlock::ToolResult { .. } => {}
            }
        }
        let role = match message.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        let mut value = json!({"role": role, "content": text});
        if !tool_calls.is_empty() {
            value["tool_calls"] = json!(tool_calls);
        }
        out.push(value);
    }
    out
}

fn openai_stop(raw: &str) -> StopReason {
    match raw {
        "stop" => stop(StopKind::EndTurn, raw),
        "tool_calls" => stop(StopKind::ToolUse, raw),
        "length" => stop(StopKind::MaxTokens, raw),
        "content_filter" => stop(StopKind::ContentFilter, raw),
        other => stop(StopKind::Other, other),
    }
}

impl LlmProvider for OpenAiProvider {
    fn provider_id(&self) -> &str {
        &self.id
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    fn host(&self) -> String {
        host_of(&self.endpoint())
    }

    fn headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![("content-type".to_string(), "application/json".to_string())];
        if let Some(key) = &self.api_key {
            headers.push(("authorization".to_string(), format!("Bearer {key}")));
        }
        headers
    }

    fn build_body(&self, req: &ChatRequest, stream: bool) -> Value {
        let mut body = json!({
            "model": effective_model(&req.model, &self.model),
            "messages": openai_messages(req),
            "stream": stream,
        });
        if !req.tools.is_empty() {
            body["tools"] = json!(req
                .tools
                .iter()
                .map(|tool| json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.input_schema,
                    },
                }))
                .collect::<Vec<_>>());
        }
        if let Some(max_tokens) = req.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        if let Some(temperature) = req.temperature {
            body["temperature"] = json!(temperature);
        }
        body
    }

    fn parse_completion(&self, body: &Value) -> Result<ChatResponse, ProviderError> {
        let choice = body
            .pointer("/choices/0")
            .ok_or_else(|| ProviderError::Parse("missing choices[0]".to_string()))?;
        let message_value = choice
            .get("message")
            .ok_or_else(|| ProviderError::Parse("missing choice message".to_string()))?;
        let mut content = Vec::new();
        if let Some(text) = message_value.get("content").and_then(Value::as_str) {
            if !text.is_empty() {
                content.push(ContentBlock::Text {
                    text: text.to_string(),
                });
            }
        }
        if let Some(calls) = message_value.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let arguments_raw = call
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                let input: Value = serde_json::from_str(arguments_raw).unwrap_or(Value::Null);
                content.push(ContentBlock::ToolUse {
                    id: call
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    name: call
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    input,
                });
            }
        }
        // OpenAI-compatible endpoints report cached tokens
        // inside `prompt_tokens` (`prompt_tokens_details.
        // cached_tokens`): already a subset, mapping directly
        // onto the contracts invariant. A subset larger than
        // its total is a malformed response, refused.
        let prompt_tokens = body
            .pointer("/usage/prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_read = body
            .pointer("/usage/prompt_tokens_details/cached_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if cache_read > prompt_tokens {
            return Err(ProviderError::Parse(format!(
                "usage cached_tokens {cache_read} exceeds prompt_tokens {prompt_tokens}"
            )));
        }
        let usage = Usage {
            input_tokens: prompt_tokens,
            output_tokens: body
                .pointer("/usage/completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cache_read_tokens: cache_read,
            cache_write_tokens: 0,
        };
        let raw_stop = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .unwrap_or("stop");
        Ok(ChatResponse {
            message: Message {
                role: Role::Assistant,
                content,
            },
            stop_reason: openai_stop(raw_stop),
            usage,
        })
    }

    fn parse_stream_event(
        &self,
        _event_type: &str,
        data: &str,
    ) -> Result<Option<StreamEvent>, ProviderError> {
        let data = data.trim();
        if data.is_empty() {
            return Ok(None);
        }
        if data == "[DONE]" {
            return Ok(Some(StreamEvent::Done {
                stop_reason: stop(StopKind::Other, "[DONE]"),
                usage: Usage::default(),
            }));
        }
        let value: Value = serde_json::from_str(data)
            .map_err(|e| ProviderError::Parse(format!("stream JSON: {e}")))?;
        let Some(choice) = value.pointer("/choices/0") else {
            return Ok(None);
        };
        if let Some(finish) = choice.get("finish_reason").and_then(Value::as_str) {
            return Ok(Some(StreamEvent::Done {
                stop_reason: openai_stop(finish),
                usage: Usage {
                    input_tokens: value
                        .pointer("/usage/prompt_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    output_tokens: value
                        .pointer("/usage/completion_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    cache_read_tokens: value
                        .pointer("/usage/prompt_tokens_details/cached_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    cache_write_tokens: 0,
                },
            }));
        }
        let delta = choice.pointer("/delta");
        if let Some(text) = delta
            .and_then(|d| d.pointer("/content"))
            .and_then(Value::as_str)
        {
            if !text.is_empty() {
                return Ok(Some(StreamEvent::TextDelta(text.to_string())));
            }
        }
        if let Some(calls) = delta
            .and_then(|d| d.get("tool_calls"))
            .and_then(Value::as_array)
        {
            if let Some(call) = calls.first() {
                let id = call.get("id").and_then(Value::as_str).map(str::to_string);
                let name = call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let (Some(id), Some(name)) = (id, name) {
                    return Ok(Some(StreamEvent::ToolUseStart { id, name }));
                }
                if let Some(fragment) = call.pointer("/function/arguments").and_then(Value::as_str)
                {
                    if !fragment.is_empty() {
                        return Ok(Some(StreamEvent::ToolUseInput {
                            json_fragment: fragment.to_string(),
                        }));
                    }
                }
            }
        }
        Ok(None)
    }
}

/// Ollama via its OpenAI-compatible endpoint (`/v1`). Native
/// NDJSON streaming is only added if a needed capability turns
/// out to be missing there (recorded in the task Result).
#[derive(Clone, Debug)]
pub struct OllamaProvider {
    inner: OpenAiProvider,
}

impl OllamaProvider {
    /// Local Ollama at the default loopback address. Note the
    /// confined egress policy refuses loopback by default; a
    /// local Ollama needs an explicit policy that allows
    /// loopback (see [`ProviderClient::with_egress`]) — that is
    /// a deliberate operator choice, never a silent default.
    #[must_use]
    pub fn local(model: impl Into<String>) -> Self {
        Self {
            inner: OpenAiProvider::new("http://127.0.0.1:11434/v1", model, None).with_id("ollama"),
        }
    }

    /// Ollama at an explicit base URL.
    #[must_use]
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            inner: OpenAiProvider::new(base_url, model, None).with_id("ollama"),
        }
    }
}

impl LlmProvider for OllamaProvider {
    fn provider_id(&self) -> &str {
        "ollama"
    }

    fn endpoint(&self) -> String {
        self.inner.endpoint()
    }

    fn host(&self) -> String {
        self.inner.host()
    }

    fn headers(&self) -> Vec<(String, String)> {
        self.inner.headers()
    }

    fn build_body(&self, req: &ChatRequest, stream: bool) -> Value {
        self.inner.build_body(req, stream)
    }

    fn parse_completion(&self, body: &Value) -> Result<ChatResponse, ProviderError> {
        self.inner.parse_completion(body)
    }

    fn parse_stream_event(
        &self,
        event_type: &str,
        data: &str,
    ) -> Result<Option<StreamEvent>, ProviderError> {
        self.inner.parse_stream_event(event_type, data)
    }
}

/// llama.cpp `llama-server` via its OpenAI-compatible endpoint
/// (M2-25 Tier 2 spike): the server surface behind the M2-18
/// provider trait for local Bonsai GGUF components. Wire format,
/// streaming and completion parsing delegate to
/// [`OpenAiProvider`] exactly as [`OllamaProvider`] does; the
/// provider id recorded in the ledger is `"llama.cpp"`. The
/// advisory voice path itself is the subprocess in the Tier 2
/// spike crate (`spikes/advisory-tier2`, ADR 0026); this
/// adapter serves chat-shaped local use of the same server.
#[derive(Clone, Debug)]
pub struct LlamaCppProvider {
    inner: OpenAiProvider,
}

impl LlamaCppProvider {
    /// Local `llama-server` at its default loopback address and
    /// port (`http://127.0.0.1:8080/v1`). Note the confined
    /// egress policy refuses loopback by default; a local
    /// llama-server needs an explicit policy that allows it
    /// (see [`ProviderClient::with_egress`]) — a deliberate
    /// operator choice, never a silent default.
    #[must_use]
    pub fn local(model: impl Into<String>) -> Self {
        Self {
            inner: OpenAiProvider::new("http://127.0.0.1:8080/v1", model, None)
                .with_id("llama.cpp"),
        }
    }

    /// A llama-server at an explicit base URL (no key is sent;
    /// a server started with an API key is out of scope here).
    #[must_use]
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            inner: OpenAiProvider::new(base_url, model, None).with_id("llama.cpp"),
        }
    }
}

impl LlmProvider for LlamaCppProvider {
    fn provider_id(&self) -> &str {
        "llama.cpp"
    }

    fn endpoint(&self) -> String {
        self.inner.endpoint()
    }

    fn host(&self) -> String {
        self.inner.host()
    }

    fn headers(&self) -> Vec<(String, String)> {
        self.inner.headers()
    }

    fn build_body(&self, req: &ChatRequest, stream: bool) -> Value {
        self.inner.build_body(req, stream)
    }

    fn parse_completion(&self, body: &Value) -> Result<ChatResponse, ProviderError> {
        self.inner.parse_completion(body)
    }

    fn parse_stream_event(
        &self,
        event_type: &str,
        data: &str,
    ) -> Result<Option<StreamEvent>, ProviderError> {
        self.inner.parse_stream_event(event_type, data)
    }
}

/// Host portion of a URL string for allowlists. Uses the WHATWG
/// parser (`spiral_core::Url`) so IDNA/literal handling matches
/// the rest of the browser — never substring splitting.
fn host_of(url: &str) -> String {
    match spiral_core::Url::parse(url) {
        Ok(parsed) => parsed.host_str().unwrap_or_default(),
        Err(_) => String::new(),
    }
}

/// Spend configuration attached to a [`ProviderClient`]:
/// the tracker holding the rolling windows, the grant key
/// they are charged to, and the catalogue pricing the
/// projection/record math runs at.
struct SpendConfig {
    tracker: Arc<SpendTracker>,
    grant_id: String,
    cost: ModelCost,
}

/// An egress-confined, ledger-recording provider client. This
/// is the only path by which agent requests leave the process
/// in this slice.
pub struct ProviderClient {
    provider: Arc<dyn LlmProvider>,
    http: reqwest::Client,
    egress: EgressPolicy,
    ledger: Option<Arc<EgressLedger>>,
    cache_policy: Option<CachePolicy>,
    spend: Option<SpendConfig>,
}

impl ProviderClient {
    /// A client with the confined egress policy restricted to
    /// the provider's own host (loopback/private/link-local
    /// refused). No ledger until [`Self::with_ledger`].
    pub fn new(provider: Arc<dyn LlmProvider>) -> Result<Self, ProviderError> {
        let host = provider.host();
        let egress = EgressPolicy::confined().with_allowed_hosts([host]);
        Self::build(provider, egress)
    }

    /// A client with an explicit egress policy (e.g. a loopback
    /// allowance for a local Ollama, chosen by the operator).
    pub fn with_egress(
        provider: Arc<dyn LlmProvider>,
        egress: EgressPolicy,
    ) -> Result<Self, ProviderError> {
        Self::build(provider, egress)
    }

    fn build(provider: Arc<dyn LlmProvider>, egress: EgressPolicy) -> Result<Self, ProviderError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| ProviderError::Transport(format!("client build: {e}")))?;
        Ok(Self {
            provider,
            http,
            egress,
            ledger: None,
            cache_policy: None,
            spend: None,
        })
    }

    /// Attach (or replace) the egress ledger. Recording is
    /// write-ahead: a "pending" entry is durable before the
    /// request is sent.
    #[must_use]
    pub fn with_ledger(mut self, ledger: Arc<EgressLedger>) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// The provider id (ledger subjects, vault keys).
    #[must_use]
    pub fn provider_id(&self) -> &str {
        self.provider.provider_id()
    }

    /// The provider's cache capability metadata (see
    /// [`ProviderCapabilities`]): the value cache planning
    /// gates on, exposed so callers can show or override
    /// policy choices deliberately.
    #[must_use]
    pub fn provider_capabilities(&self) -> ProviderCapabilities {
        self.provider.capabilities()
    }

    /// Shape requests with stable-prefix cache breakpoints
    /// under `policy` (M2-23). Unset by default, which keeps
    /// bodies byte-identical to the unshaped path; providers
    /// without breakpoint support receive no directives
    /// either way.
    #[must_use]
    pub fn with_cache_policy(mut self, policy: CachePolicy) -> Self {
        self.cache_policy = Some(policy);
        self
    }

    /// Charge this client's calls to rolling spend windows
    /// (M2-23): every completion is projected against `grant_id`'s
    /// window before sending (refusal is a typed
    /// [`ProviderError::Spend`] and nothing leaves the
    /// process), and actuals priced from the provider's usage
    /// counters are recorded afterwards. `cost` is the
    /// catalogue pricing the math runs at — attach a ledger to
    /// the tracker ([`SpendTracker::with_ledger`]) so the
    /// spend history survives restarts.
    #[must_use]
    pub fn with_spend(
        mut self,
        tracker: Arc<SpendTracker>,
        grant_id: impl Into<String>,
        cost: ModelCost,
    ) -> Self {
        self.spend = Some(SpendConfig {
            tracker,
            grant_id: grant_id.into(),
            cost,
        });
        self
    }

    fn build_request_body(&self, req: &ChatRequest, stream: bool) -> Value {
        match &self.cache_policy {
            Some(policy) => {
                let plan = plan_prompt_cache(req, &self.provider.capabilities(), policy);
                self.provider.build_body_with_plan(req, &plan, stream)
            }
            None => self.provider.build_body(req, stream),
        }
    }

    fn now_unix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0)
    }

    /// Pre-flight spend gate. Returns the admitted projection
    /// when spend accounting is configured (the amount the
    /// parse-failure path records — the provider may have
    /// billed a response we could not parse). On refusal the
    /// refusal itself is ledgered when a ledger is attached;
    /// a ledger failure there supersedes the typed refusal
    /// (either way nothing is sent).
    fn spend_precheck(&self, req: &ChatRequest) -> Result<Option<u64>, ProviderError> {
        let Some(config) = &self.spend else {
            return Ok(None);
        };
        let now = Self::now_unix();
        let estimate = estimate_request_tokens(req);
        let output_reserve = u64::from(req.max_tokens.unwrap_or(0));
        let projected = project_request_microusd(&estimate, output_reserve, &config.cost)?;
        match config.tracker.check(&config.grant_id, now, projected) {
            Ok(_) => Ok(Some(projected)),
            Err(error) => {
                let payload = format!(
                    "grant={} projected_microusd={projected} now={now}",
                    config.grant_id
                );
                self.record(
                    "spend_refused",
                    &config.grant_id,
                    payload.as_bytes(),
                    "refused",
                )?;
                Err(ProviderError::Spend(error))
            }
        }
    }

    /// Record one completed call's actuals. A failure here
    /// supersedes the completion: returning a response whose
    /// spend went unrecorded would undercount the window on
    /// every later check. When the counters carry no input
    /// total (unparseable response, or a provider/stream shape
    /// that omitted usage), the admitted projection is
    /// recorded instead of a priced zero.
    fn record_spend(
        &self,
        usage: &Usage,
        projected_fallback: Option<u64>,
    ) -> Result<(), ProviderError> {
        let Some(config) = &self.spend else {
            return Ok(());
        };
        let microusd = match projected_fallback {
            Some(projected) if usage.input_tokens == 0 => projected,
            _ => price_usage(usage, &config.cost)?,
        };
        config
            .tracker
            .record(&config.grant_id, usage, microusd, Self::now_unix())?;
        Ok(())
    }

    fn record(
        &self,
        kind: &str,
        subject: &str,
        payload: &[u8],
        outcome: &str,
    ) -> Result<(), ProviderError> {
        match &self.ledger {
            Some(ledger) => ledger
                .append(kind, subject, payload, outcome)
                .map(|_| ())
                .map_err(|e| ProviderError::Ledger(e.to_string())),
            None => Ok(()),
        }
    }

    fn check_egress(&self) -> Result<(), ProviderError> {
        let endpoint = self.provider.endpoint();
        let url = spiral_core::Url::parse(&endpoint)
            .map_err(|e| ProviderError::Parse(format!("endpoint URL: {e}")))?;
        self.egress
            .check_url(&url)
            .map_err(|deny| ProviderError::EgressDenied(deny.to_string()))
    }

    fn request_builder(&self, body_bytes: Vec<u8>) -> reqwest::RequestBuilder {
        let mut builder = self.http.post(self.provider.endpoint()).body(body_bytes);
        for (name, value) in self.provider.headers() {
            builder = builder.header(name, value);
        }
        builder
    }

    /// One buffered completion. Egress-checked and ledgered
    /// (pending before send, complete/error after) when a
    /// ledger is attached. With spend accounting configured
    /// ([`Self::with_spend`]) the projected cost is window-
    /// checked before anything is sent (refusal leaves the
    /// process untouched), and the priced actuals — or, when
    /// the response cannot be parsed or reports no counters,
    /// the admitted projection — are recorded afterwards.
    pub async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        self.check_egress()?;
        let projected = self.spend_precheck(req)?;
        let body = self.build_request_body(req, false);
        let body_bytes = serde_json::to_vec(&body)
            .map_err(|e| ProviderError::Parse(format!("request serialise: {e}")))?;
        let subject = self.provider.host();
        self.record("provider_request", &subject, &body_bytes, "pending")?;
        let response = self.request_builder(body_bytes).send().await;
        let response = match response {
            Ok(response) => response,
            Err(err) => {
                let _ = self.record("provider_request", &subject, b"", "transport_error");
                return Err(ProviderError::Transport(err.to_string()));
            }
        };
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let _ = self.record("provider_response", &subject, text.as_bytes(), "http_error");
            return Err(ProviderError::HttpStatus {
                status: status.as_u16(),
                snippet: truncate_snippet(&text),
            });
        }
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|e| ProviderError::Parse(format!("response JSON: {e}")))?;
        let completion = self.provider.parse_completion(&parsed);
        match completion {
            Ok(response) => {
                self.record("provider_response", &subject, text.as_bytes(), "complete")?;
                self.record_spend(&response.usage, projected)?;
                Ok(response)
            }
            Err(error) => {
                self.record(
                    "provider_response",
                    &subject,
                    text.as_bytes(),
                    "parse_error",
                )?;
                // The provider may have billed a response we
                // cannot parse; record the admitted projection
                // so the window cannot be drained uncounted.
                self.record_spend(&Usage::default(), projected)?;
                Err(error)
            }
        }
    }

    /// One streaming completion as an event stream. The
    /// transport is genuinely streamed (SSE parsed incrementally
    /// via eventsource-stream); ledger "complete" is recorded
    /// when the stream opens successfully, since a lazily
    /// polled stream cannot write at drop time. Spend
    /// accounting gates stream entry the same way as
    /// [`Self::complete`], but actuals cannot be recorded here
    /// (usage arrives on the caller's `Done` events, after this
    /// function returns) — callers streaming under a spend
    /// tracker record from the `Done` usage themselves via
    /// [`SpendTracker::record`], or use [`Self::complete`].
    pub async fn stream(
        &self,
        req: &ChatRequest,
    ) -> Result<
        std::pin::Pin<
            Box<dyn futures_util::Stream<Item = Result<StreamEvent, ProviderError>> + Send>,
        >,
        ProviderError,
    > {
        self.check_egress()?;
        let _projected = self.spend_precheck(req)?;
        let body = self.build_request_body(req, true);
        let body_bytes = serde_json::to_vec(&body)
            .map_err(|e| ProviderError::Parse(format!("request serialise: {e}")))?;
        let subject = self.provider.host();
        self.record("provider_request", &subject, &body_bytes, "pending")?;
        let response = self.request_builder(body_bytes).send().await;
        let response = match response {
            Ok(response) => response,
            Err(err) => {
                let _ = self.record("provider_stream", &subject, b"", "transport_error");
                return Err(ProviderError::Transport(err.to_string()));
            }
        };
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            let _ = self.record("provider_stream", &subject, text.as_bytes(), "http_error");
            return Err(ProviderError::HttpStatus {
                status: status.as_u16(),
                snippet: truncate_snippet(&text),
            });
        }
        self.record("provider_stream", &subject, b"", "complete")?;
        let provider = self.provider.clone();
        let events = strip_leading_utf8_bom(response.bytes_stream())
            .eventsource()
            .map(move |item| match item {
                Ok(event) => provider.parse_stream_event(&event.event, &event.data),
                Err(err) => Err(ProviderError::Transport(format!("SSE stream: {err}"))),
            });
        let filtered = events.filter_map(|item| async move {
            match item {
                Ok(Some(event)) => Some(Ok(event)),
                Ok(None) => None,
                Err(err) => Some(Err(err)),
            }
        });
        Ok(Box::pin(filtered))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ActionKind, ToolSpec};
    use serde_json::json;

    fn fixture_request() -> ChatRequest {
        ChatRequest {
            model: "test-model".to_string(),
            system: Some("be brief".to_string()),
            messages: vec![
                Message::user("weather?"),
                Message {
                    role: Role::Assistant,
                    content: vec![ContentBlock::Thinking {
                        text: "thinking aloud".to_string(),
                        signature: Some("sig-1".to_string()),
                    }],
                },
                Message {
                    role: Role::Tool,
                    content: vec![ContentBlock::ToolResult {
                        tool_use_id: "t1".to_string(),
                        content: "sunny".to_string(),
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
            max_tokens: Some(256),
            temperature: None,
        }
    }

    #[test]
    fn anthropic_body_replays_thinking_and_tool_results() {
        let provider = AnthropicProvider::api_anthropic("claude-test", "sk-ant-test");
        let body = provider.build_body(&fixture_request(), false);
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["system"], "be brief");
        let assistant = &body["messages"][1];
        assert_eq!(assistant["content"][0]["type"], "thinking");
        assert_eq!(assistant["content"][0]["signature"], "sig-1");
        let tool_turn = &body["messages"][2];
        assert_eq!(tool_turn["role"], "user");
        assert_eq!(tool_turn["content"][0]["type"], "tool_result");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
        let headers = provider.headers();
        assert!(headers.iter().any(|(k, _)| k == "x-api-key"));
        assert!(headers
            .iter()
            .any(|(k, v)| k == "anthropic-version" && v == "2023-06-01"));
    }

    #[test]
    fn anthropic_completion_and_stream_parse() {
        let provider = AnthropicProvider::api_anthropic("m", "k");
        let body = json!({
            "content": [
                {"type": "text", "text": "hi"},
                {"type": "tool_use", "id": "t9", "name": "navigate", "input": {"url": "https://example.org"}}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 11, "output_tokens": 7}
        });
        let response = provider.parse_completion(&body).expect("parse");
        assert_eq!(response.stop_reason.kind, StopKind::ToolUse);
        assert_eq!(response.usage.input_tokens, 11);
        assert_eq!(response.message.content.len(), 2);

        let start = provider
            .parse_stream_event(
                "content_block_start",
                r#"{"type":"content_block_start","content_block":{"type":"tool_use","id":"t9","name":"navigate"}}"#,
            )
            .expect("stream")
            .expect("event");
        assert_eq!(
            start,
            StreamEvent::ToolUseStart {
                id: "t9".to_string(),
                name: "navigate".to_string()
            }
        );
        let delta = provider
            .parse_stream_event(
                "content_block_delta",
                r#"{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{\"url\":"}}"#,
            )
            .expect("stream")
            .expect("event");
        assert_eq!(
            delta,
            StreamEvent::ToolUseInput {
                json_fragment: "{\"url\":".to_string()
            }
        );
        assert_eq!(provider.parse_stream_event("ping", "").expect("ping"), None);
    }

    #[test]
    fn openai_body_and_completion_parse() {
        let provider = OpenAiProvider::api_openai("gpt-test", "sk-test");
        let body = provider.build_body(&fixture_request(), false);
        assert_eq!(body["messages"][0]["role"], "system");
        // Tool result becomes a tool-role message; thinking dropped.
        assert!(body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .any(|m| m["role"] == "tool"));
        assert_eq!(body["tools"][0]["type"], "function");

        let completion = json!({
            "choices": [{
                "message": {"content": "done", "tool_calls": [
                    {"id": "c1", "type": "function", "function": {"name": "navigate", "arguments": "{\"url\":\"https://example.org\"}"}}
                ]},
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 5, "completion_tokens": 3}
        });
        let response = provider.parse_completion(&completion).expect("parse");
        assert_eq!(response.stop_reason.kind, StopKind::ToolUse);
        assert_eq!(response.usage.output_tokens, 3);
        assert_eq!(response.message.content.len(), 2);

        let delta = provider
            .parse_stream_event("message", r#"{"choices":[{"delta":{"content":"hel"}}]}"#)
            .expect("stream")
            .expect("event");
        assert_eq!(delta, StreamEvent::TextDelta("hel".to_string()));
        let done = provider
            .parse_stream_event("message", "[DONE]")
            .expect("stream")
            .expect("event");
        assert!(matches!(done, StreamEvent::Done { .. }));
    }

    #[test]
    fn ollama_uses_openai_compatible_shape_without_key() {
        let provider = OllamaProvider::local("llama-test");
        assert_eq!(provider.provider_id(), "ollama");
        assert_eq!(
            provider.endpoint(),
            "http://127.0.0.1:11434/v1/chat/completions"
        );
        assert!(provider.headers().iter().all(|(k, _)| k != "authorization"));
        assert_eq!(provider.host(), "127.0.0.1");
    }

    #[test]
    fn llama_cpp_uses_openai_compatible_shape_without_key() {
        // Default local server: llama-server's loopback port, no
        // key header, recorded under the llama.cpp provider id.
        let provider = LlamaCppProvider::local("local-component-model");
        assert_eq!(provider.provider_id(), "llama.cpp");
        assert_eq!(
            provider.endpoint(),
            "http://127.0.0.1:8080/v1/chat/completions"
        );
        assert_eq!(provider.host(), "127.0.0.1");
        assert!(provider.headers().iter().all(|(k, _)| k != "authorization"));
        // Explicit base URL keeps the id and compiles the
        // OpenAI-compatible body shape.
        let explicit = LlamaCppProvider::new("http://127.0.0.1:9999/v1/", "m");
        assert_eq!(explicit.provider_id(), "llama.cpp");
        assert_eq!(
            explicit.endpoint(),
            "http://127.0.0.1:9999/v1/chat/completions"
        );
        let body = explicit.build_body(&ChatRequest::simple("m", "hi"), false);
        assert_eq!(body["model"], "m");
        assert_eq!(body["messages"][0]["content"], "hi");
        // Response parsing delegates to the OpenAI shape.
        let completion = json!({
            "choices": [{"message": {"content": "done"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 3}
        });
        let response = explicit.parse_completion(&completion).expect("parse");
        assert_eq!(response.message.text_content(), "done");
        assert_eq!(response.usage.output_tokens, 3);
    }

    #[tokio::test]
    async fn confined_client_refuses_loopback_provider() {
        // Default confined policy: loopback refused (SSRF posture).
        // A local Ollama must opt into an explicit permissive
        // policy via with_egress — never silently allowed.
        let body_provider: Arc<dyn LlmProvider> = Arc::new(OllamaProvider::local("m"));
        let client = ProviderClient::new(body_provider).expect("client builds");
        let err = client
            .complete(&ChatRequest::simple("m", "hi"))
            .await
            .expect_err("loopback must be refused");
        assert!(
            matches!(err, ProviderError::EgressDenied(_)),
            "expected egress denial, got {err:?}"
        );
    }

    fn counting_cache(prompt: &str) -> usize {
        prompt.matches("cache_control").count()
    }

    #[test]
    fn anthropic_breakpoint_lands_on_last_stable_message_only() {
        let provider = AnthropicProvider::api_anthropic("claude-test", "sk-ant-test");
        assert!(provider.capabilities().supports_cache_breakpoints);
        assert_eq!(provider.capabilities().min_cacheable_tokens, 1024);
        let mut request = ChatRequest::simple("m", "latest turn");
        request.system = Some("x".repeat(5000));
        request
            .messages
            .insert(0, Message::user("established context"));
        let plan = plan_prompt_cache(&request, &provider.capabilities(), &CachePolicy::default());
        assert_eq!(
            plan.breakpoint,
            Some(BreakpointTarget::Message { index: 0 })
        );
        let body = provider.build_body_with_plan(&request, &plan, false);
        assert_eq!(
            body["messages"][0]["content"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert!(body["messages"][1]["content"][0]
            .get("cache_control")
            .is_none());
        // System stays the plain string form when the
        // breakpoint sits on a later message.
        assert!(body["system"].is_string());
        assert_eq!(counting_cache(&body.to_string()), 1);
    }

    #[test]
    fn anthropic_breakpoint_lands_on_system_and_tools_prefixes() {
        let provider = AnthropicProvider::new("https://api.example.com/v1", "m", None);
        let supported = ProviderCapabilities::ephemeral_breakpoints(0);
        // System-only stable prefix (single volatile turn).
        let mut request = ChatRequest::simple("m", "only turn");
        request.system = Some("standing instructions".to_string());
        let plan = plan_prompt_cache(&request, &supported, &CachePolicy::default());
        assert_eq!(plan.breakpoint, Some(BreakpointTarget::System));
        let body = provider.build_body_with_plan(&request, &plan, false);
        assert_eq!(
            body["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(body["system"][0]["text"], "standing instructions");
        assert_eq!(counting_cache(&body.to_string()), 1);
        // Tools-only stable prefix.
        let mut tools_request = ChatRequest {
            model: "m".to_string(),
            system: None,
            messages: vec![
                Message {
                    role: Role::User,
                    content: Vec::new(),
                },
                Message::user("latest"),
            ],
            tools: vec![ToolSpec {
                name: "nav".to_string(),
                description: "go".to_string(),
                input_schema: json!({}),
                kind: ActionKind::Navigate,
            }],
            max_tokens: None,
            temperature: None,
        };
        let plan = plan_prompt_cache(&tools_request, &supported, &CachePolicy::default());
        assert_eq!(plan.breakpoint, Some(BreakpointTarget::Tools));
        let body = provider.build_body_with_plan(&tools_request, &plan, false);
        assert_eq!(
            body["tools"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(counting_cache(&body.to_string()), 1);
        tools_request.tools.clear();
        let plan = plan_prompt_cache(&tools_request, &supported, &CachePolicy::default());
        assert_eq!(plan.breakpoint, None);
    }

    #[test]
    fn anthropic_below_minimum_and_openai_unsupported_emit_nothing() {
        let anthropic = AnthropicProvider::api_anthropic("m", "k");
        let small = ChatRequest::simple("m", "tiny");
        let plan = plan_prompt_cache(&small, &anthropic.capabilities(), &CachePolicy::default());
        assert_eq!(plan.breakpoint, None, "below the 1024-token floor");
        let body = anthropic.build_body_with_plan(&small, &plan, false);
        assert_eq!(counting_cache(&body.to_string()), 0);
        // Unshaped build_body is unchanged by the refactor.
        assert_eq!(
            counting_cache(&anthropic.build_body(&small, false).to_string()),
            0
        );
        // OpenAI-compatible adapters advertise no breakpoint
        // support and ignore even a supported plan: automatic
        // prefix caching needs no directive.
        let openai = OpenAiProvider::api_openai("m", "k");
        assert!(!openai.capabilities().supports_cache_breakpoints);
        let rich = {
            let mut request = ChatRequest::simple("m", "latest");
            request.system = Some("standing instructions".to_string());
            request.messages.insert(0, Message::user("context"));
            request
        };
        let supported_plan = plan_prompt_cache(
            &rich,
            &ProviderCapabilities::ephemeral_breakpoints(0),
            &CachePolicy::default(),
        );
        assert!(supported_plan.breakpoint.is_some());
        let body = openai.build_body_with_plan(&rich, &supported_plan, false);
        assert_eq!(counting_cache(&body.to_string()), 0);
        assert_eq!(
            OllamaProvider::local("m").capabilities(),
            ProviderCapabilities::UNSUPPORTED
        );
    }

    #[test]
    fn cache_counters_normalise_onto_the_subsets_invariant() {
        let anthropic = AnthropicProvider::api_anthropic("m", "k");
        let body = json!({
            "content": [{"type": "text", "text": "hi"}],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 500,
                "cache_read_input_tokens": 400,
                "cache_creation_input_tokens": 100,
                "output_tokens": 10
            }
        });
        let usage = anthropic.parse_completion(&body).expect("parse").usage;
        assert_eq!(usage.input_tokens, 1000);
        assert_eq!(usage.cache_read_tokens, 400);
        assert_eq!(usage.cache_write_tokens, 100);
        assert_eq!(usage.uncached_input_tokens(), Some(500));

        let openai = OpenAiProvider::api_openai("m", "k");
        let body = json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}],
            "usage": {
                "prompt_tokens": 1000,
                "completion_tokens": 10,
                "prompt_tokens_details": {"cached_tokens": 400}
            }
        });
        let usage = openai.parse_completion(&body).expect("parse").usage;
        assert_eq!(usage.input_tokens, 1000);
        assert_eq!(usage.cache_read_tokens, 400);
        assert_eq!(usage.cache_write_tokens, 0);
        // A cached subset larger than its total is malformed.
        let body = json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 10,
                "prompt_tokens_details": {"cached_tokens": 400}
            }
        });
        let err = openai
            .parse_completion(&body)
            .expect_err("oversized subset");
        assert!(
            matches!(&err, ProviderError::Parse(msg) if msg.contains("cached_tokens")),
            "{err:?}"
        );
    }

    fn test_cost() -> ModelCost {
        ModelCost {
            input_per_million: 3.0,
            output_per_million: 15.0,
            cache_read_per_million: Some(0.3),
            cache_write_per_million: Some(3.75),
            input_audio_per_million: None,
            output_audio_per_million: None,
            reasoning_per_million: None,
            has_tiered_pricing: false,
        }
    }

    fn loopback_policy(port: u16) -> spiral_net::EgressPolicy {
        spiral_net::EgressPolicy::confined()
            .with_allowed_hosts(["127.0.0.1"])
            .with_allowed_ports([port])
            .with_loopback_allowed(true)
    }

    /// Read one HTTP request (headers + content-length body)
    /// from a loopback socket; returns the body text.
    async fn read_request_body(socket: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = socket.read(&mut chunk).await.expect("read request");
            assert!(n > 0, "client closed early");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let content_length: usize = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().ok())
                    .flatten()
            })
            .expect("content-length header");
        while buf.len() - header_end < content_length {
            let n = socket.read(&mut chunk).await.expect("read body");
            assert!(n > 0, "client closed mid-body");
            buf.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8_lossy(&buf[header_end..header_end + content_length]).to_string()
    }

    #[tokio::test]
    async fn spend_refusal_never_sends_and_is_ledgered() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::AsyncWriteExt as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = hits.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                server_hits.fetch_add(1, Ordering::SeqCst);
                let _ = read_request_body(&mut socket).await;
                let body = r#"{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let dir = std::env::temp_dir().join(format!(
            "spiral-provider-spend-refusal-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let ledger = Arc::new(EgressLedger::open(dir.join("ledger.jsonl")).expect("open ledger"));

        let tracker = Arc::new(
            crate::spend_window::SpendTracker::new(vec![(
                "grant-1".to_string(),
                crate::spend_window::SpendWindow::new(3600, 1).expect("window"),
            )])
            .with_ledger(ledger.clone()),
        );
        let provider: Arc<dyn LlmProvider> = Arc::new(OpenAiProvider::new(
            format!("http://127.0.0.1:{port}/v1"),
            "mock-model",
            None,
        ));
        let client = ProviderClient::with_egress(provider, loopback_policy(port))
            .expect("client builds")
            .with_ledger(ledger.clone())
            .with_spend(tracker, "grant-1", test_cost());
        let mut request = ChatRequest::simple("mock-model", "please summarise this page");
        request.max_tokens = Some(100);
        let err = client
            .complete(&request)
            .await
            .expect_err("projection exceeds the 1-microUSD budget");
        assert!(
            matches!(
                &err,
                ProviderError::Spend(crate::spend_window::SpendError::WindowExceeded {
                    grant_id,
                    budget_microusd: 1,
                    ..
                }) if grant_id == "grant-1"
            ),
            "expected typed window refusal, got {err:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "refused request must never be sent"
        );
        server.abort();
        // The refusal itself is in the audit ledger.
        assert_eq!(ledger.verify().expect("verify"), 1);
        let entries = ledger.entries().expect("entries");
        assert_eq!(entries[0].kind, "spend_refused");
        assert_eq!(entries[0].outcome, "refused");
        assert_eq!(entries[0].subject, "grant-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn spend_actuals_are_priced_and_recorded() {
        use tokio::io::AsyncWriteExt as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let _ = read_request_body(&mut socket).await;
            let body = r#"{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1000,"completion_tokens":200}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });

        let dir = std::env::temp_dir().join(format!(
            "spiral-provider-spend-record-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let ledger = Arc::new(EgressLedger::open(dir.join("ledger.jsonl")).expect("open ledger"));
        let tracker = Arc::new(
            crate::spend_window::SpendTracker::new(vec![(
                "grant-1".to_string(),
                crate::spend_window::SpendWindow::new(3600, 1_000_000).expect("window"),
            )])
            .with_ledger(ledger.clone()),
        );
        let provider: Arc<dyn LlmProvider> = Arc::new(OpenAiProvider::new(
            format!("http://127.0.0.1:{port}/v1"),
            "mock-model",
            None,
        ));
        let client = ProviderClient::with_egress(provider, loopback_policy(port))
            .expect("client builds")
            .with_ledger(ledger.clone())
            .with_spend(tracker.clone(), "grant-1", test_cost());
        client
            .complete(&ChatRequest::simple("mock-model", "hi"))
            .await
            .expect("completion succeeds");
        server.await.expect("server task");
        // 1000 * 3.0 + 200 * 15.0 = 6000 micro-USD. The client
        // stamps records with wall-clock now; snapshot just
        // past it, inside the one-hour window.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_secs()
            + 60;
        let snapshot = tracker.snapshot("grant-1", now).expect("snapshot");
        assert_eq!(snapshot.spent_microusd, 6000);
        assert_eq!(snapshot.spent_input_tokens, 1000);
        assert_eq!(snapshot.spent_output_tokens, 200);
        let entries = ledger.entries().expect("entries");
        let spend: Vec<_> = entries.iter().filter(|e| e.kind == "spend").collect();
        assert_eq!(spend.len(), 1);
        assert_eq!(spend[0].spend_microusd, Some(6000));
        assert_eq!(spend[0].subject, "grant-1");
        assert_eq!(ledger.verify().expect("verify"), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cache_policy_places_one_breakpoint_on_the_wire() {
        use tokio::io::AsyncWriteExt as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let captured: Arc<std::sync::Mutex<String>> =
            Arc::new(std::sync::Mutex::new(String::new()));
        let server_captured = captured.clone();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let body_text = read_request_body(&mut socket).await;
            *server_captured.lock().expect("capture") = body_text;
            let body = r#"{"content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":2}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });

        let provider: Arc<dyn LlmProvider> = Arc::new(AnthropicProvider::new(
            format!("http://127.0.0.1:{port}/v1"),
            "mock-model",
            None,
        ));
        let client = ProviderClient::with_egress(provider, loopback_policy(port))
            .expect("client builds")
            .with_cache_policy(CachePolicy::default());
        let mut request = ChatRequest::simple("mock-model", "latest turn");
        request.system = Some("x".repeat(5000));
        request
            .messages
            .insert(0, Message::user("established context"));
        client
            .complete(&request)
            .await
            .expect("completion succeeds");
        server.await.expect("server task");
        let wire = captured.lock().expect("capture").clone();
        assert_eq!(counting_cache(&wire), 1, "exactly one breakpoint: {wire}");
        assert!(
            wire.contains("\"cache_control\":{\"type\":\"ephemeral\"}"),
            "{wire}"
        );
        assert!(
            wire.contains("\"system\":\"xxxx"),
            "system prefix intact: {wire}"
        );
    }

    #[tokio::test]
    async fn strip_leading_utf8_bom_handles_split_chunks_and_plain_streams() {
        let split: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::from_static(&[0xEF, 0xBB])),
            Ok(Bytes::from_static(&[
                0xBF, b'd', b'a', b't', b'a', b':', b' ', b'x',
            ])),
            Ok(Bytes::from_static(b"\n\n")),
        ];
        let out: Vec<Bytes> = strip_leading_utf8_bom(futures_util::stream::iter(split))
            .map(|item| item.expect("chunk"))
            .collect()
            .await;
        assert_eq!(out.concat(), b"data: x\n\n");

        let plain: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::from_static(b"data")),
            Ok(Bytes::from_static(b": y\n\n")),
        ];
        let out: Vec<Bytes> = strip_leading_utf8_bom(futures_util::stream::iter(plain))
            .map(|item| item.expect("chunk"))
            .collect()
            .await;
        assert_eq!(out.concat(), b"data: y\n\n");
    }
}
