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

use std::sync::Arc;
use std::time::Duration;

use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde_json::{json, Value};
use spiral_net::EgressPolicy;
use thiserror::Error;

use crate::contracts::{
    ChatRequest, ChatResponse, ContentBlock, Message, Role, StopKind, StopReason, Usage,
};
use crate::ledger::EgressLedger;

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
        let mut system_parts: Vec<String> = Vec::new();
        if let Some(system) = &req.system {
            system_parts.push(system.clone());
        }
        let mut messages = Vec::new();
        for message in &req.messages {
            match message.role {
                Role::System => system_parts.push(message.text_content()),
                Role::Tool => messages.push(json!({
                    "role": "user",
                    "content": message.content.iter().map(anthropic_block).collect::<Vec<_>>()
                })),
                Role::User => messages.push(json!({
                    "role": "user",
                    "content": message.content.iter().map(anthropic_block).collect::<Vec<_>>()
                })),
                Role::Assistant => messages.push(json!({
                    "role": "assistant",
                    "content": message.content.iter().map(anthropic_block).collect::<Vec<_>>()
                })),
            }
        }
        let mut body = json!({
            "model": effective_model(&req.model, &self.model),
            "max_tokens": req.max_tokens.unwrap_or(4096),
            "messages": messages,
            "stream": stream,
        });
        if !system_parts.is_empty() {
            body["system"] = json!(system_parts.join("\n\n"));
        }
        if !req.tools.is_empty() {
            body["tools"] = json!(req
                .tools
                .iter()
                .map(|tool| json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.input_schema,
                }))
                .collect::<Vec<_>>());
        }
        if let Some(temperature) = req.temperature {
            body["temperature"] = json!(temperature);
        }
        body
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
        let usage = Usage {
            input_tokens: body
                .pointer("/usage/input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output_tokens: body
                .pointer("/usage/output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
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
        let usage = Usage {
            input_tokens: body
                .pointer("/usage/prompt_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output_tokens: body
                .pointer("/usage/completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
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

/// Host portion of a URL string for allowlists. Uses the WHATWG
/// parser (`spiral_core::Url`) so IDNA/literal handling matches
/// the rest of the browser — never substring splitting.
fn host_of(url: &str) -> String {
    match spiral_core::Url::parse(url) {
        Ok(parsed) => parsed.host_str().unwrap_or_default(),
        Err(_) => String::new(),
    }
}

/// An egress-confined, ledger-recording provider client. This
/// is the only path by which agent requests leave the process
/// in this slice.
pub struct ProviderClient {
    provider: Arc<dyn LlmProvider>,
    http: reqwest::Client,
    egress: EgressPolicy,
    ledger: Option<Arc<EgressLedger>>,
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
    /// ledger is attached.
    pub async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        self.check_egress()?;
        let body = self.provider.build_body(req, false);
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
        match &completion {
            Ok(_) => {
                self.record("provider_response", &subject, text.as_bytes(), "complete")?;
            }
            Err(_) => {
                self.record(
                    "provider_response",
                    &subject,
                    text.as_bytes(),
                    "parse_error",
                )?;
            }
        }
        completion
    }

    /// One streaming completion as an event stream. The
    /// transport is genuinely streamed (SSE parsed incrementally
    /// via eventsource-stream); ledger "complete" is recorded
    /// when the stream opens successfully, since a lazily
    /// polled stream cannot write at drop time.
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
        let body = self.provider.build_body(req, true);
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
        let events = response
            .bytes_stream()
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
}
