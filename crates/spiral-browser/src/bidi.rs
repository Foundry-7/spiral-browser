//! WebDriver BiDi server subset (M3-05, ADR 0048).
//!
//! A local automation surface in WebDriver BiDi's wire shape
//! (JSON messages over WebSocket: `{id, method, params}` in,
//! `{id, type: "success", result}` / `{id, type: "error",
//! error, message}` out), reusing the MCP bridge's
//! renderer-backed page sessions (M3-27) and — through
//! [`McpBridge::call_tool_gated`] — the exact same gate,
//! per-call page-derived trust (M3-20) and egress ledger.
//! BiDi is never an enforcement bypass: every effectful
//! command is authorised by the browser-process gate, and
//! an operator grant (browser process only, via
//! `McpBridge::operator_grant`) is the only path from an
//! approval-required Ask to acted, exactly as over MCP.
//!
//! ## Transport
//!
//! **Off by default**: nothing listens until a caller
//! invokes [`BidiServer::serve_loopback`]. The bind must be
//! loopback (non-loopback binds are refused). Every
//! WebSocket handshake must carry the per-launch 256-bit
//! bearer token (minted here from `spiral-crypto` via
//! [`spiral_agent::trust::generate_bearer_token`], printed
//! once to the operator's stderr at startup, never logged
//! or ledgered) as `Authorization: Bearer <token>`,
//! constant-time compared before any upgrade — the M3-20
//! posture, shared with the MCP loopback HTTP transport.
//! Host values are allowlisted to the bound loopback names
//! and Origin headers (when present) to the matching
//! loopback origins. The server side of RFC 6455 framing
//! lives in this module: client frames must be masked,
//! server frames are unmasked, fragmented messages are
//! reassembled, pings are answered with pongs, and payloads
//! are capped at [`MAX_MESSAGE_BYTES`]. The accept key uses
//! the vetted SHA-1/base64 helper from `spiral-network` —
//! no hand-rolled digest.
//!
//! ## Named subset
//!
//! Standard-shaped commands (the ADR records every
//! deviation from the W3C BiDi text):
//!
//! - `session.status` → `{ready, message}`
//! - `session.new` → `{sessionId, capabilities: {}}`
//! - `session.end` → `{}`
//! - `browsingContext.getTree` → `{contexts: [{context, url, children: []}]}`
//!   — the single context this transport drives.
//! - `browsingContext.navigate` `{context, url, wait}` →
//!   `{navigation: null, url}` (`wait` absent or `"complete"` only)
//!
//! Spiral extension commands (small, named as extensions
//! because the standard modules that would carry them —
//! `script.evaluate`, element-resolved input — are outside
//! the subset; see ADR 0048):
//!
//! - `browsingContext.snapshot` `{context, maxChars?}` →
//!   `{context, url, text}` (the MCP snapshot text outline)
//! - `input.click` `{context, selector, approvalRef?}` →
//!   `{context, url}` (the `click` tool)
//! - `input.typeText` `{context, selector, text, approvalRef?}` →
//!   `{context, url}` (the `type_text` tool)
//! - `input.submitForm` `{context, selector, approvalRef?}` →
//!   `{context, url}` (the `submit_form` tool)
//!
//! `approvalRef` is the Spiral retry carrier for an
//! operator-granted approval: when the gate answers Ask,
//! the command fails with an error whose `message` is the
//! approval JSON (`approval_required`, `approval_ref`,
//! `summary`, `reason` — the same payload MCP returns as
//! tool text); after the browser-process operator grants
//! that reference, the client retries the same command
//! with `approvalRef` and the call executes at most once.
//! Presenting a reference without a grant executes nothing
//! (the gate re-authorises, exactly as over MCP).
//!
//! Everything else is refused, never faked: standard
//! commands outside the subset (`script.evaluate`,
//! `browsingContext.create`, `input.performActions`, …)
//! answer `unsupported operation`; unrecognised method
//! strings answer `unknown command`; wrong context ids
//! answer `no such browsing context`; malformed params
//! answer `invalid argument`; commands outside a session
//! answer `invalid session id`; a second `session.new`
//! answers `session not created`. Gate outcomes map as:
//! executed → success; denied and failed executions →
//! error `unknown error` whose message carries the gate's
//! own text (`denied by policy: …` for a Deny, the session
//! error for a failed execution) — the BiDi error registry
//! has no policy-denial code, and nothing denied ever
//! executes. The subset emits no events.
//!
//! Starting this server from the shipped binary (profile,
//! ledger and trusted-origin configuration, and the
//! operator approval prompt) is M3-88; the embedder-facing
//! construction and serving API here is the same one that
//! wiring will call, and `bidi_drives_shell.rs` proves the
//! whole path over a real socket.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::mcp::{
    parse_bearer_token, GatedCallOutcome, HttpListenConfig, McpBridge, McpSessionError,
};

/// Largest WebSocket message (and single frame payload)
/// this server accepts from a BiDi client, in bytes.
/// Mirrors the MCP loopback transport's 1 MiB body cap: a
/// hostile local peer cannot make the browser buffer
/// unbounded input.
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// Largest HTTP upgrade handshake (status line + headers)
/// accepted, in bytes.
const MAX_HANDSHAKE_BYTES: usize = 16 * 1024;
/// Bound on one upgrade handshake read, so a peer that
/// connects and stalls cannot hold a connection slot.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// BiDi error code for malformed messages/parameters.
const ERR_INVALID_ARGUMENT: &str = "invalid argument";
/// BiDi error code when no session is active (or a command
/// names a session the connection does not hold).
const ERR_INVALID_SESSION: &str = "invalid session id";
/// BiDi error code when a session cannot be created (one
/// is already active on this connection, or ids cannot be
/// minted — fail closed, never an unauthenticated session).
const ERR_SESSION_NOT_CREATED: &str = "session not created";
/// BiDi error code for a context id this transport does
/// not drive (it drives exactly one).
const ERR_NO_SUCH_CONTEXT: &str = "no such browsing context";
/// BiDi error code for a standard command outside the
/// named subset.
const ERR_UNSUPPORTED: &str = "unsupported operation";
/// BiDi error code for an unrecognised method string.
const ERR_UNKNOWN_COMMAND: &str = "unknown command";
/// BiDi error code carrying gate outcomes (denied, failed,
/// approval-required): the registry has no policy code, so
/// the message text carries the gate's own words.
const ERR_GATE: &str = "unknown error";

/// The commands this subset implements, for refusal
/// messages. Kept beside the dispatcher so the two cannot
/// drift apart unnoticed (the integration test pins the
/// refusal text for the boundary cases).
const SUPPORTED_COMMANDS: &str = "session.status, session.new, session.end, \
    browsingContext.getTree, browsingContext.navigate, browsingContext.snapshot, \
    input.click, input.typeText, input.submitForm";

/// A BiDi error answer: registry code plus message.
#[derive(Clone, Debug, PartialEq, Eq)]
struct BidiError {
    code: &'static str,
    message: String,
}

impl BidiError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(ERR_INVALID_ARGUMENT, message)
    }
}

/// One connection's BiDi session state: at most one
/// session (and its single browsing context) per
/// WebSocket connection. Ending the BiDi session does not
/// unload the bridge's page — the page session is owned
/// by the embedder that built the bridge (ADR 0048).
#[derive(Default)]
struct ConnectionState {
    session_id: Option<String>,
    context_id: Option<String>,
}

impl ConnectionState {
    /// The active `(session id, context id)`, or the
    /// `invalid session id` refusal every session-scoped
    /// command answers outside a session.
    fn require_session(&self) -> Result<(&str, &str), BidiError> {
        match (&self.session_id, &self.context_id) {
            (Some(session), Some(context)) => Ok((session, context)),
            _ => Err(BidiError::new(
                ERR_INVALID_SESSION,
                "no active BiDi session on this connection; send session.new first",
            )),
        }
    }
}

/// Which refusal a method string gets: implemented here,
/// a standard BiDi command outside the subset, or unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandKind {
    SessionStatus,
    SessionNew,
    SessionEnd,
    GetTree,
    Navigate,
    Snapshot,
    Click,
    TypeText,
    SubmitForm,
    /// A recognised standard BiDi command this subset
    /// deliberately does not implement.
    Unsupported,
    /// Not a command this server or the standard knows.
    Unknown,
}

/// Classify one method string. The supported set is the
/// ADR 0048 subset; the unsupported set names standard
/// commands a BiDi client may plausibly send so their
/// refusal says "outside the subset" rather than
/// "unknown" — both are refusals, neither executes.
fn classify(method: &str) -> CommandKind {
    match method {
        "session.status" => CommandKind::SessionStatus,
        "session.new" => CommandKind::SessionNew,
        "session.end" => CommandKind::SessionEnd,
        "browsingContext.getTree" => CommandKind::GetTree,
        "browsingContext.navigate" => CommandKind::Navigate,
        "browsingContext.snapshot" => CommandKind::Snapshot,
        "input.click" => CommandKind::Click,
        "input.typeText" => CommandKind::TypeText,
        "input.submitForm" => CommandKind::SubmitForm,
        // Standard BiDi commands outside the named subset.
        // `script.evaluate` in particular must never be
        // faked: it would need a gated renderer IPC path
        // of its own (M3-89), and the gate has no evaluate
        // tool to authorise it today.
        "browsingContext.create"
        | "browsingContext.close"
        | "browsingContext.captureScreenshot"
        | "input.performActions"
        | "input.releaseActions"
        | "script.evaluate"
        | "script.callFunction"
        | "script.disown"
        | "script.getRealms"
        | "script.addPreloadScript"
        | "script.removePreloadScript"
        | "storage.getCookies"
        | "storage.setCookie"
        | "storage.deleteCookies"
        | "network.addIntercept"
        | "network.removeIntercept"
        | "network.continueRequest"
        | "network.continueResponse"
        | "network.continueWithAuth"
        | "network.provideResponse"
        | "permissions.setPermission"
        | "permissions.getPermissions"
        | "permissions.deletePermission"
        | "log.getLogEntries"
        | "emulation.setUserAgentOverride"
        | "emulation.setLocaleOverride"
        | "emulation.setScreenOverride"
        | "emulation.setGeolocationOverride"
        | "emulation.setTimeZoneOverride"
        | "webExtension.getList"
        | "webExtension.install"
        | "webExtension.uninstall"
        | "input.setFiles"
        | "browsingContext.subscribeByGroup"
        | "browsingContext.unsubscribeByGroup" => CommandKind::Unsupported,
        _ => CommandKind::Unknown,
    }
}

/// The `{id, type: "error", error, message}` envelope.
/// `id` echoes the request id exactly (string, number or
/// null when the request carried none parseable).
fn error_response(id: Value, code: &str, message: &str) -> Value {
    json!({"id": id, "type": "error", "error": code, "message": message})
}

/// The params object of a command, or the refusal a
/// non-object params value gets. An absent params reads
/// as `{}` (several commands take none); an explicit JSON
/// null does too, as BiDi clients commonly send it. The
/// map is cloned so the null case needs no borrowed
/// static (command params are small).
fn params_object(params: &Value) -> Result<Map<String, Value>, BidiError> {
    match params {
        Value::Null => Ok(Map::new()),
        Value::Object(map) => Ok(map.clone()),
        other => Err(BidiError::invalid_argument(format!(
            "params must be an object, got {other}"
        ))),
    }
}

impl ConnectionState {
    fn session_active(&self) -> bool {
        self.session_id.is_some()
    }
}

/// Refuse param keys outside the command's named subset
/// (the optional `approvalRef` carrier is in every
/// effectful command's allowed set and is stripped before
/// gate authorisation — it never reaches a tool schema).
fn reject_unknown_keys(
    params: &Map<String, Value>,
    allowed: &[&str],
    method: &str,
) -> Result<(), BidiError> {
    for key in params.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(BidiError::invalid_argument(format!(
                "{method} does not take param {key:?} in the Spiral BiDi subset \
                 (supported params: {})",
                allowed.join(", ")
            )));
        }
    }
    Ok(())
}

/// The `context` param every context-scoped command takes:
/// required, a string, and equal to the one context this
/// transport drives (anything else is named, never
/// silently redirected to the single context).
fn require_context<'a>(
    params: &'a Map<String, Value>,
    expected: &str,
) -> Result<&'a str, BidiError> {
    let context = params
        .get("context")
        .and_then(Value::as_str)
        .ok_or_else(|| BidiError::invalid_argument("param \"context\" (string) is required"))?;
    if context != expected {
        return Err(BidiError::new(
            ERR_NO_SUCH_CONTEXT,
            format!(
                "no browsing context {context:?} on this connection (this transport \
                 drives exactly one context)"
            ),
        ));
    }
    Ok(context)
}

/// A required non-empty string param.
fn require_non_empty<'a>(params: &'a Map<String, Value>, key: &str) -> Result<&'a str, BidiError> {
    let value = params
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            BidiError::invalid_argument(format!("param {key:?} (non-empty string) is required"))
        })?;
    Ok(value)
}

/// The optional Spiral `approvalRef` retry carrier:
/// absent → `None`; present must be a non-empty string.
fn optional_approval_ref(params: &Map<String, Value>) -> Result<Option<String>, BidiError> {
    match params.get("approvalRef") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(reference)) if !reference.is_empty() => Ok(Some(reference.clone())),
        Some(other) => Err(BidiError::invalid_argument(format!(
            "param \"approvalRef\" must be a non-empty string, got {other}"
        ))),
    }
}

/// The WebDriver BiDi server (M3-05, ADR 0048) over one
/// [`McpBridge`]: the bridge owns the gate, the ledger and
/// the renderer-backed page session; this server owns only
/// the transport and the per-connection session state.
pub struct BidiServer {
    bridge: Arc<McpBridge>,
}

impl BidiServer {
    /// A server over `bridge` (embedders keep their own
    /// `Arc<McpBridge>` clone for `operator_grant`).
    #[must_use]
    pub fn new(bridge: Arc<McpBridge>) -> Arc<Self> {
        Arc::new(Self { bridge })
    }

    /// Bind and serve the loopback WebSocket transport.
    /// **Off by default**: nothing listens until a caller
    /// invokes this. The bind address must be loopback;
    /// every handshake must carry the per-launch bearer
    /// token minted here (returned for the embedding
    /// operator process to hand to its BiDi client, and
    /// printed once to stderr at startup — handle it as a
    /// secret; do not log or re-print it). Generation
    /// failure refuses startup entirely. Aborting the
    /// returned handle stops the server; live connections
    /// end with it.
    ///
    /// # Errors
    ///
    /// [`McpSessionError::InvalidConfig`] for a non-loopback
    /// bind, token-generation failure, or a bind failure.
    pub async fn serve_loopback(
        self: &Arc<Self>,
        config: HttpListenConfig,
    ) -> Result<
        (
            SocketAddr,
            String,
            tokio::task::JoinHandle<Result<(), Box<dyn std::error::Error + Send + Sync>>>,
        ),
        McpSessionError,
    > {
        if !config.bind.ip().is_loopback() {
            return Err(McpSessionError::InvalidConfig(format!(
                "BiDi transport binds loopback only, got {}",
                config.bind
            )));
        }
        let token = spiral_agent::trust::generate_bearer_token().map_err(|err| {
            McpSessionError::InvalidConfig(format!("generate BiDi bearer token: {err}"))
        })?;
        let listener = tokio::net::TcpListener::bind(config.bind)
            .await
            .map_err(|e| McpSessionError::InvalidConfig(format!("bind {}: {e}", config.bind)))?;
        let addr = listener
            .local_addr()
            .map_err(|e| McpSessionError::InvalidConfig(format!("local addr: {e}")))?;
        // The one operator-facing printing of the per-launch
        // token (stderr, never the log crate), mirroring the
        // MCP loopback transport (M3-20): a caller that starts
        // this transport must already know the operator sees
        // it here exactly once.
        eprintln!(
            "spiral BiDi listening on {addr} (loopback only); \
             per-launch bearer token: {token}"
        );
        let expected = Arc::new(token.clone());
        let server = self.clone();
        let handle = tokio::spawn(async move {
            loop {
                let (stream, _peer) = listener
                    .accept()
                    .await
                    .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
                let connection_server = server.clone();
                let connection_token = expected.clone();
                tokio::spawn(async move {
                    if let Err(err) =
                        handle_connection(connection_server, stream, connection_token, addr).await
                    {
                        // The client-visible failures were
                        // already answered (or the peer is
                        // gone); this records the transport
                        // ending without echoing any token.
                        log::debug!("BiDi connection ended: {err}");
                    }
                });
            }
        });
        Ok((addr, token, handle))
    }

    /// One bridge session's current URL for result and
    /// tree answers: the redirect-final URL when one
    /// settled, else the requested URL, else `about:blank`
    /// (the single context exists before any navigation).
    async fn current_url(&self) -> String {
        let session = self.bridge.session().lock().await;
        session
            .current_final_url()
            .or_else(|| session.current_url())
            .map(str::to_string)
            .unwrap_or_else(|| "about:blank".to_string())
    }

    /// Run one tool through the shared gate and map its
    /// outcome: executed → its message; denied / failed /
    /// approval-required → the [`ERR_GATE`] error carrying
    /// the gate's own text (approval-required carries the
    /// approval JSON in the message, mirroring MCP tool
    /// text, so a BiDi client retries with `approvalRef`
    /// after the operator grants the reference).
    async fn run_tool(
        &self,
        tool: &str,
        params: Value,
        approval_ref: Option<String>,
    ) -> Result<String, BidiError> {
        match self
            .bridge
            .call_tool_gated(tool, params, approval_ref)
            .await
        {
            GatedCallOutcome::Executed(message) => Ok(message),
            GatedCallOutcome::Denied(reason) => Err(BidiError::new(
                ERR_GATE,
                format!("denied by policy: {reason}"),
            )),
            GatedCallOutcome::ApprovalRequired {
                reference,
                summary,
                reason,
            } => {
                let payload = json!({
                    "approval_required": true,
                    "approval_ref": reference,
                    "summary": summary,
                    "reason": reason,
                    "detail": "execute only after the browser-process operator grants this reference; presenting it alone executes nothing",
                });
                Err(BidiError::new(ERR_GATE, payload.to_string()))
            }
            GatedCallOutcome::Failed(text) => Err(BidiError::new(ERR_GATE, text)),
        }
    }

    /// Dispatch one decoded message against `state`,
    /// answering the full BiDi envelope. This is the
    /// transport-agnostic core the WebSocket loop feeds;
    /// malformed envelopes (non-object, missing/non-string
    /// `method`) answer `invalid argument` with whatever
    /// `id` was parseable (null when none was).
    async fn handle_message(&self, state: &mut ConnectionState, message: &Value) -> Value {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return error_response(
                id,
                ERR_INVALID_ARGUMENT,
                "message must be an object with a string \"method\" and an \"id\"",
            );
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match self.dispatch(state, method, &params).await {
            Ok(result) => json!({"id": id, "type": "success", "result": result}),
            Err(err) => error_response(id, err.code, &err.message),
        }
    }

    /// The named subset itself (see the module docs).
    /// Every arm validates its params before any gate call,
    /// so a malformed command never reaches authorisation.
    async fn dispatch(
        &self,
        state: &mut ConnectionState,
        method: &str,
        params: &Value,
    ) -> Result<Value, BidiError> {
        match classify(method) {
            CommandKind::SessionStatus => {
                let params = params_object(params)?;
                reject_unknown_keys(&params, &[], method)?;
                Ok(json!({
                    "ready": true,
                    "message": if state.session_active() {
                        "ready; a BiDi session is active on this connection"
                    } else {
                        "ready; no active BiDi session (send session.new)"
                    },
                }))
            }
            CommandKind::SessionNew => {
                let params = params_object(params)?;
                reject_unknown_keys(&params, &["capabilities"], method)?;
                if let Some(capabilities) = params.get("capabilities") {
                    let empty = capabilities.as_object().is_some_and(Map::is_empty);
                    if !empty {
                        return Err(BidiError::invalid_argument(
                            "session.new capabilities negotiation is not supported by \
                             the Spiral BiDi subset; send an empty capabilities object",
                        ));
                    }
                }
                if state.session_active() {
                    return Err(BidiError::new(
                        ERR_SESSION_NOT_CREATED,
                        "a BiDi session is already active on this connection; \
                         send session.end before session.new",
                    ));
                }
                let session_id = spiral_agent::trust::generate_bearer_token().map_err(|err| {
                    BidiError::new(
                        ERR_SESSION_NOT_CREATED,
                        format!("could not mint a session id: {err}"),
                    )
                })?;
                let context_id = spiral_agent::trust::generate_bearer_token().map_err(|err| {
                    BidiError::new(
                        ERR_SESSION_NOT_CREATED,
                        format!("could not mint a browsing context id: {err}"),
                    )
                })?;
                state.session_id = Some(session_id.clone());
                state.context_id = Some(context_id);
                Ok(json!({"sessionId": session_id, "capabilities": {}}))
            }
            CommandKind::SessionEnd => {
                let params = params_object(params)?;
                reject_unknown_keys(&params, &[], method)?;
                state.require_session()?;
                state.session_id = None;
                state.context_id = None;
                Ok(json!({}))
            }
            CommandKind::GetTree => {
                let params = params_object(params)?;
                reject_unknown_keys(&params, &["context"], method)?;
                let (_, context_id) = state.require_session()?;
                let context_id = context_id.to_string();
                if let Some(context) = params.get("context") {
                    let context = context.as_str().ok_or_else(|| {
                        BidiError::invalid_argument("param \"context\" must be a string")
                    })?;
                    if context != context_id {
                        return Err(BidiError::new(
                            ERR_NO_SUCH_CONTEXT,
                            format!(
                                "no browsing context {context:?} on this connection \
                                 (this transport drives exactly one context)"
                            ),
                        ));
                    }
                }
                let url = self.current_url().await;
                Ok(json!({
                    "contexts": [{
                        "context": context_id,
                        "url": url,
                        "children": [],
                    }],
                }))
            }
            CommandKind::Navigate => {
                let params = params_object(params)?;
                reject_unknown_keys(&params, &["context", "url", "wait", "approvalRef"], method)?;
                let (_, context_id) = state.require_session()?;
                let context_id = context_id.to_string();
                require_context(&params, &context_id)?;
                let url = require_non_empty(&params, "url")?.to_string();
                match params.get("wait") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(w)) if w == "complete" => {}
                    Some(Value::String(w)) => {
                        return Err(BidiError::invalid_argument(format!(
                            "wait={w:?} is not supported by the Spiral BiDi subset; \
                             navigations complete synchronously (wait absent or \"complete\")"
                        )));
                    }
                    Some(other) => {
                        return Err(BidiError::invalid_argument(format!(
                            "param \"wait\" must be a string, got {other}"
                        )));
                    }
                }
                let approval_ref = optional_approval_ref(&params)?;
                // The bridge's navigate is synchronous-complete
                // (the renderer round-trip has finished when it
                // returns), so `navigation` is honestly null:
                // the agent session exposes no navigation id
                // (M3-89 owns navigation ids and events).
                self.run_tool("navigate", json!({"url": url}), approval_ref)
                    .await?;
                let landed = self.current_url().await;
                Ok(json!({"navigation": Value::Null, "url": landed}))
            }
            CommandKind::Snapshot => {
                let params = params_object(params)?;
                reject_unknown_keys(&params, &["context", "maxChars"], method)?;
                let (_, context_id) = state.require_session()?;
                let context_id = context_id.to_string();
                require_context(&params, &context_id)?;
                let mut tool_params = Map::new();
                if let Some(max_chars) = params.get("maxChars") {
                    let max_chars = max_chars.as_u64().ok_or_else(|| {
                        BidiError::invalid_argument(
                            "param \"maxChars\" must be a non-negative integer",
                        )
                    })?;
                    tool_params.insert("max_chars".to_string(), json!(max_chars));
                }
                let text = self
                    .run_tool("snapshot", Value::Object(tool_params), None)
                    .await?;
                let url = self.current_url().await;
                Ok(json!({"context": context_id, "url": url, "text": text}))
            }
            CommandKind::Click => {
                let params = params_object(params)?;
                reject_unknown_keys(&params, &["context", "selector", "approvalRef"], method)?;
                let (_, context_id) = state.require_session()?;
                let context_id = context_id.to_string();
                require_context(&params, &context_id)?;
                let selector = require_non_empty(&params, "selector")?.to_string();
                let approval_ref = optional_approval_ref(&params)?;
                self.run_tool("click", json!({"selector": selector}), approval_ref)
                    .await?;
                let url = self.current_url().await;
                Ok(json!({"context": context_id, "url": url}))
            }
            CommandKind::TypeText => {
                let params = params_object(params)?;
                reject_unknown_keys(
                    &params,
                    &["context", "selector", "text", "approvalRef"],
                    method,
                )?;
                let (_, context_id) = state.require_session()?;
                let context_id = context_id.to_string();
                require_context(&params, &context_id)?;
                let selector = require_non_empty(&params, "selector")?.to_string();
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        BidiError::invalid_argument("param \"text\" (string) is required")
                    })?
                    .to_string();
                let approval_ref = optional_approval_ref(&params)?;
                self.run_tool(
                    "type_text",
                    json!({"selector": selector, "text": text}),
                    approval_ref,
                )
                .await?;
                let url = self.current_url().await;
                Ok(json!({"context": context_id, "url": url}))
            }
            CommandKind::SubmitForm => {
                let params = params_object(params)?;
                reject_unknown_keys(&params, &["context", "selector", "approvalRef"], method)?;
                let (_, context_id) = state.require_session()?;
                let context_id = context_id.to_string();
                require_context(&params, &context_id)?;
                let selector = require_non_empty(&params, "selector")?.to_string();
                let approval_ref = optional_approval_ref(&params)?;
                self.run_tool("submit_form", json!({"selector": selector}), approval_ref)
                    .await?;
                let url = self.current_url().await;
                Ok(json!({"context": context_id, "url": url}))
            }
            CommandKind::Unsupported => Err(BidiError::new(
                ERR_UNSUPPORTED,
                format!(
                    "{method:?} is a standard WebDriver BiDi command outside the \
                     Spiral subset (ADR 0048); supported commands: {SUPPORTED_COMMANDS}"
                ),
            )),
            CommandKind::Unknown => Err(BidiError::new(
                ERR_UNKNOWN_COMMAND,
                format!("unknown command {method:?}; supported commands: {SUPPORTED_COMMANDS}"),
            )),
        }
    }
}

/// One parsed HTTP upgrade request head.
struct Handshake {
    method: String,
    target: String,
    /// Header names lower-cased; duplicates already refused
    /// at parse time (an ambiguous second `Authorization`
    /// must never be the one that happens to be compared).
    headers: HashMap<String, String>,
}

/// Parse a request head (status line + headers, already
/// bounded by the reader). Header values are trimmed;
/// names are lower-cased for case-insensitive lookup.
fn parse_handshake(head: &str) -> Result<Handshake, String> {
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();
    let version = parts.next().unwrap_or_default();
    if method.is_empty() || target.is_empty() || parts.next().is_some() {
        return Err(format!("malformed request line {request_line:?}"));
    }
    if version != "HTTP/1.1" {
        return Err(format!("unsupported HTTP version {version:?}"));
    }
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(format!("malformed header line {line:?}"));
        };
        let name = name.trim().to_ascii_lowercase();
        if headers
            .insert(name.clone(), value.trim().to_string())
            .is_some()
        {
            return Err(format!("duplicate header {name:?}"));
        }
    }
    Ok(Handshake {
        method,
        target,
        headers,
    })
}

/// Loopback host names (with the bound port) a handshake's
/// `Host` may name — the same allowlist shape the MCP
/// loopback transport enforces.
fn allowed_hosts(bound: SocketAddr) -> Vec<String> {
    let port = bound.port();
    vec![
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ]
}

/// Loopback origins (when an `Origin` header is present) a
/// handshake may carry, matching [`allowed_hosts`].
fn allowed_origins(bound: SocketAddr) -> Vec<String> {
    let port = bound.port();
    vec![
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
        format!("http://[::1]:{port}"),
    ]
}

/// Whether a comma-separated header value carries `token`
/// (case-insensitive), for `Connection`/`Upgrade` checks.
fn header_has_token(value: &str, token: &str) -> bool {
    value
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

/// Validate one upgrade handshake in the documented order:
/// bearer token first (401, before any other validation —
/// the M3-20 posture), then Host (403), Origin when present
/// (403), path (404: `/` or `/session`), then the RFC 6455
/// upgrade requirements (400). Returns the HTTP refusal to
/// send, which never echoes the presented or expected token.
fn validate_handshake(
    handshake: &Handshake,
    expected_token: &str,
    bound: SocketAddr,
) -> Result<(), (u16, &'static str)> {
    let presented = handshake
        .headers
        .get("authorization")
        .and_then(|value| parse_bearer_token(value));
    let authorised = presented.is_some_and(|token| {
        spiral_agent::trust::bearer_token_matches(token.as_bytes(), expected_token.as_bytes())
    });
    if !authorised {
        return Err((401, "unauthorized"));
    }
    let host = handshake
        .headers
        .get("host")
        .map(String::as_str)
        .unwrap_or("");
    if !allowed_hosts(bound).iter().any(|allowed| allowed == host) {
        return Err((403, "forbidden"));
    }
    if let Some(origin) = handshake.headers.get("origin") {
        if !allowed_origins(bound)
            .iter()
            .any(|allowed| allowed == origin)
        {
            return Err((403, "forbidden"));
        }
    }
    let path = handshake.target.split('?').next().unwrap_or("");
    if path != "/" && path != "/session" {
        return Err((404, "not found"));
    }
    if handshake.method != "GET" {
        return Err((400, "bad request"));
    }
    let upgrade_ok = handshake
        .headers
        .get("upgrade")
        .is_some_and(|value| header_has_token(value, "websocket"));
    let connection_ok = handshake
        .headers
        .get("connection")
        .is_some_and(|value| header_has_token(value, "upgrade"));
    let key_ok = handshake
        .headers
        .get("sec-websocket-key")
        .is_some_and(|value| !value.trim().is_empty());
    let version_ok = handshake
        .headers
        .get("sec-websocket-version")
        .is_some_and(|value| value.trim() == "13");
    if !upgrade_ok || !connection_ok || !key_ok || !version_ok {
        return Err((400, "bad request"));
    }
    Ok(())
}

/// Read one upgrade handshake head (through the blank
/// line), bounded in total and in time by the caller. The
/// byte cap is checked against each buffered chunk before
/// it is copied into `head`, so a stream with no newline
/// fails closed as soon as the cap is exceeded instead of
/// buffering without bound until the timeout fires.
///
/// Termination is judged on the accumulated `head`, never
/// on the current chunk alone: a `\r\n` (or `\n`) that only
/// terminates a header line split across reads must not be
/// mistaken for the blank line ending the whole head, or
/// headers arriving in later chunks (`Origin`,
/// `Authorization`, …) would never be read and validated.
async fn read_handshake_head<R>(reader: &mut BufReader<R>) -> Result<String, String>
where
    R: AsyncRead + Unpin,
{
    let mut head = Vec::new();
    loop {
        let (line_len, head_complete) = {
            let available = reader
                .fill_buf()
                .await
                .map_err(|e| format!("handshake read failed: {e}"))?;
            if available.is_empty() {
                return Err("handshake closed before headers completed".to_string());
            }
            let line_len = match available.iter().position(|&byte| byte == b'\n') {
                Some(pos) => pos + 1,
                None => available.len(),
            };
            if head.len() + line_len > MAX_HANDSHAKE_BYTES {
                return Err(format!("handshake exceeds {MAX_HANDSHAKE_BYTES} bytes"));
            }
            head.extend_from_slice(&available[..line_len]);
            // The head ends at a blank line: a line ending
            // (`\n` or `\r\n`) immediately followed by a
            // blank line (`\n` or `\r\n`). Judging the
            // accumulated head keeps a split line terminator
            // (chunk ending before `\r\n`, or between `\r`
            // and `\n`) from masquerading as that blank line,
            // and still fires when the blank line itself is
            // split across chunks.
            let head_complete =
                head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") || head.ends_with(b"\n\r\n");
            (line_len, head_complete)
        };
        reader.consume(line_len);
        if head_complete {
            break;
        }
    }
    String::from_utf8(head).map_err(|e| format!("handshake is not UTF-8: {e}"))
}

/// Write a bare HTTP refusal (status + reason body) and
/// shut the write half down. The body is the reason phrase
/// only — it never carries credential material.
async fn write_http_rejection<W>(writer: &mut W, status: u16, reason: &str) -> Result<(), String>
where
    W: AsyncWrite + Unpin,
{
    let body = format!("{reason}\n");
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    writer
        .write_all(response.as_bytes())
        .await
        .map_err(|e| format!("rejection write failed: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("rejection flush failed: {e}"))?;
    writer
        .shutdown()
        .await
        .map_err(|e| format!("rejection shutdown failed: {e}"))?;
    Ok(())
}

/// One complete message from a BiDi client.
#[derive(Debug)]
enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Close,
}

/// One raw frame off the wire.
struct WsFrame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

/// The server side of one WebSocket connection (RFC 6455
/// roles reversed from `spiral-network`'s client): client
/// frames must be masked and are unmasked here; server
/// frames are sent unmasked. Fragmented messages are
/// reassembled, pings answered with pongs, and every
/// payload is capped at [`MAX_MESSAGE_BYTES`].
struct WsServerConnection<R, W> {
    reader: BufReader<R>,
    writer: W,
    close_sent: bool,
}

impl<R, W> WsServerConnection<R, W>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    /// Wrap a buffered reader, keeping any bytes it has
    /// read past the handshake head in play for the frame
    /// loop instead of discarding them by unwrapping to
    /// the inner stream.
    fn with_buffered_reader(reader: BufReader<R>, writer: W) -> Self {
        Self {
            reader,
            writer,
            close_sent: false,
        }
    }

    /// Send one fin=1 unmasked frame.
    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut frame = Vec::with_capacity(payload.len() + 10);
        frame.push(0x80 | opcode);
        let len = payload.len();
        if len < 126 {
            frame.push(len as u8);
        } else if len <= u16::MAX as usize {
            frame.push(126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        self.writer
            .write_all(&frame)
            .await
            .map_err(|e| format!("websocket send failed: {e}"))?;
        self.writer
            .flush()
            .await
            .map_err(|e| format!("websocket flush failed: {e}"))?;
        Ok(())
    }

    /// Send a text message.
    async fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_frame(0x1, text.as_bytes()).await
    }

    /// Send a close frame (code + reason) once; further
    /// calls are no-ops returning `Ok`.
    async fn send_close(&mut self, code: u16, reason: &str) -> Result<(), String> {
        if self.close_sent {
            return Ok(());
        }
        self.close_sent = true;
        let mut payload = code.to_be_bytes().to_vec();
        // Close reasons are capped so the frame stays a
        // legal control frame (payload ≤ 125 bytes).
        payload.extend_from_slice(&reason.as_bytes()[..reason.len().min(123)]);
        self.send_frame(0x8, &payload).await
    }

    /// Best-effort protocol close before a receive error
    /// ends the connection: the peer is usually already
    /// gone or misbehaving, so a failed close write is
    /// logged at debug level, never hidden at info.
    async fn send_protocol_close(&mut self, reason: &str) {
        if let Err(err) = self.send_close(1002, reason).await {
            log::debug!("BiDi protocol close write failed: {err}");
        }
    }

    /// Read one frame. A clean EOF at a frame boundary is
    /// `Ok(None)`; anything else malformed is Err with the
    /// reason named (the caller protocol-closes).
    async fn read_frame(&mut self) -> Result<Option<WsFrame>, String> {
        let mut first = [0u8; 1];
        let read = self
            .reader
            .read(&mut first)
            .await
            .map_err(|e| format!("websocket receive failed: {e}"))?;
        if read == 0 {
            return Ok(None);
        }
        let mut head = [first[0], 0u8];
        self.reader
            .read_exact(&mut head[1..])
            .await
            .map_err(|e| format!("websocket protocol error: truncated frame: {e}"))?;
        let fin = head[0] & 0x80 != 0;
        if head[0] & 0x70 != 0 {
            return Err("websocket protocol error: RSV bits set".to_string());
        }
        let opcode = head[0] & 0x0f;
        match opcode {
            0x0 | 0x1 | 0x2 | 0x8 | 0x9 | 0xa => {}
            other => {
                return Err(format!("websocket protocol error: unknown opcode {other}"));
            }
        }
        if head[1] & 0x80 == 0 {
            return Err("websocket protocol error: unmasked client frame".to_string());
        }
        let len7 = head[1] & 0x7f;
        let payload_len: u64 = match len7 {
            126 => {
                let mut ext = [0u8; 2];
                self.reader
                    .read_exact(&mut ext)
                    .await
                    .map_err(|e| format!("websocket protocol error: truncated frame: {e}"))?;
                u16::from_be_bytes(ext) as u64
            }
            127 => {
                let mut ext = [0u8; 8];
                self.reader
                    .read_exact(&mut ext)
                    .await
                    .map_err(|e| format!("websocket protocol error: truncated frame: {e}"))?;
                u64::from_be_bytes(ext)
            }
            n => u64::from(n),
        };
        if opcode >= 0x8 && payload_len > 125 {
            return Err(
                "websocket protocol error: control frame payload exceeds 125 bytes".to_string(),
            );
        }
        if payload_len > MAX_MESSAGE_BYTES as u64 {
            return Err(format!(
                "websocket protocol error: frame payload exceeds {MAX_MESSAGE_BYTES} bytes"
            ));
        }
        let mut mask = [0u8; 4];
        self.reader
            .read_exact(&mut mask)
            .await
            .map_err(|e| format!("websocket protocol error: truncated frame: {e}"))?;
        let mut payload = vec![0u8; payload_len as usize];
        self.reader
            .read_exact(&mut payload)
            .await
            .map_err(|e| format!("websocket protocol error: truncated frame: {e}"))?;
        for (byte, mask_byte) in payload.iter_mut().zip(mask.iter().cycle()) {
            *byte ^= mask_byte;
        }
        Ok(Some(WsFrame {
            fin,
            opcode,
            payload,
        }))
    }

    /// Receive the next complete message. Ping frames are
    /// answered with pong before handling continues;
    /// fragmented messages are reassembled (control frames
    /// may interleave). A clean EOF at a message boundary
    /// yields `Ok(None)`; protocol violations protocol-
    /// close (best effort) and return Err.
    async fn recv_message(&mut self) -> Result<Option<WsMessage>, String> {
        let mut fragmented: Option<(u8, Vec<u8>)> = None;
        loop {
            let frame = match self.read_frame().await {
                Ok(Some(frame)) => frame,
                Ok(None) => {
                    if fragmented.is_some() {
                        self.send_protocol_close("truncated fragmented message")
                            .await;
                        return Err(
                            "websocket protocol error: EOF inside fragmented message".to_string()
                        );
                    }
                    return Ok(None);
                }
                Err(err) => {
                    self.send_protocol_close(&err).await;
                    return Err(err);
                }
            };
            match frame.opcode {
                0x9 => {
                    // Ping: answer pong (auto-reply like the
                    // network client), then keep assembling.
                    self.send_frame(0xa, &frame.payload).await?;
                }
                0xa => {
                    // Pong: nothing owed.
                }
                0x8 => {
                    if !self.close_sent {
                        self.send_close(1000, "").await?;
                    }
                    return Ok(Some(WsMessage::Close));
                }
                0x1 | 0x2 => {
                    if fragmented.is_some() {
                        let reason = "websocket protocol error: new message during \
                                      fragmented message";
                        self.send_protocol_close(reason).await;
                        return Err(reason.to_string());
                    }
                    if frame.fin {
                        return ws_data_message(frame.opcode, frame.payload).map(Some);
                    }
                    fragmented = Some((frame.opcode, frame.payload));
                }
                0x0 => {
                    let Some((data_opcode, mut assembled)) = fragmented.take() else {
                        let reason = "websocket protocol error: continuation without a \
                                      fragmented message";
                        self.send_protocol_close(reason).await;
                        return Err(reason.to_string());
                    };
                    assembled.extend_from_slice(&frame.payload);
                    if assembled.len() > MAX_MESSAGE_BYTES {
                        let reason = format!(
                            "websocket protocol error: message exceeds {MAX_MESSAGE_BYTES} bytes"
                        );
                        self.send_protocol_close(&reason).await;
                        return Err(reason);
                    }
                    if frame.fin {
                        return ws_data_message(data_opcode, assembled).map(Some);
                    }
                    fragmented = Some((data_opcode, assembled));
                }
                other => {
                    // read_frame already refused unknown opcodes.
                    return Err(format!("websocket protocol error: unknown opcode {other}"));
                }
            }
        }
    }
}

/// Build a data message, validating text as UTF-8.
fn ws_data_message(opcode: u8, payload: Vec<u8>) -> Result<WsMessage, String> {
    match opcode {
        0x1 => String::from_utf8(payload)
            .map(WsMessage::Text)
            .map_err(|e| format!("websocket protocol error: invalid UTF-8 text: {e}")),
        0x2 => Ok(WsMessage::Binary(payload)),
        _ => Err(format!(
            "websocket internal error: opcode {opcode} reached data_message"
        )),
    }
}

/// Serve one accepted connection: bounded handshake
/// (token, host/origin allowlists, RFC 6455 upgrade), then
/// the message loop. Refusals the client can act on are
/// answered in-band (HTTP status before upgrade, BiDi
/// error envelopes after); transport failures end the
/// connection and are returned for the accept loop to log.
async fn handle_connection(
    server: Arc<BidiServer>,
    stream: tokio::net::TcpStream,
    expected_token: Arc<String>,
    bound: SocketAddr,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut buffered = BufReader::new(read_half);
    let head = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_handshake_head(&mut buffered))
        .await
        .map_err(|_| "BiDi handshake timed out".to_string())?
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let handshake = parse_handshake(&head)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    if let Err((status, reason)) = validate_handshake(&handshake, &expected_token, bound) {
        write_http_rejection(&mut write_half, status, reason).await?;
        return Ok(());
    }
    let key = handshake
        .headers
        .get("sec-websocket-key")
        .map(String::as_str)
        .unwrap_or_default();
    let accept = spiral_network::websocket::compute_accept_key(key);
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    write_half.write_all(response.as_bytes()).await?;
    write_half.flush().await?;

    let mut connection = WsServerConnection::with_buffered_reader(buffered, write_half);
    let mut state = ConnectionState::default();
    loop {
        let Some(message) = connection.recv_message().await? else {
            break;
        };
        match message {
            WsMessage::Text(text) => {
                let response = match serde_json::from_str::<Value>(&text) {
                    Ok(value) => server.handle_message(&mut state, &value).await,
                    Err(err) => error_response(
                        Value::Null,
                        ERR_INVALID_ARGUMENT,
                        &format!("message is not valid JSON: {err}"),
                    ),
                };
                connection.send_text(&response.to_string()).await?;
            }
            WsMessage::Binary(payload) => {
                // BiDi messages are JSON text; a binary
                // frame is a protocol refusal, not a command.
                log::debug!(
                    "BiDi binary frame refused ({} bytes): BiDi messages are JSON text",
                    payload.len()
                );
                connection
                    .send_close(1003, "BiDi messages are JSON text")
                    .await?;
                break;
            }
            WsMessage::Close => break,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::DuplexStream;

    /// A client-style frame (masked when `masked`) for
    /// feeding `WsServerConnection` over a duplex.
    fn client_frame(fin: bool, opcode: u8, payload: &[u8], masked: bool) -> Vec<u8> {
        let mut frame = vec![(if fin { 0x80 } else { 0x00 }) | opcode];
        let mask_bit = if masked { 0x80 } else { 0x00 };
        let len = payload.len();
        if len < 126 {
            frame.push(mask_bit | len as u8);
        } else if len <= u16::MAX as usize {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        if masked {
            let mask = [0x11u8, 0x22, 0x33, 0x44];
            frame.extend_from_slice(&mask);
            frame.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
        } else {
            frame.extend_from_slice(payload);
        }
        frame
    }

    /// Parse one server-style (unmasked) frame off a
    /// duplex end, as a shadow assertion on the wire.
    async fn read_server_frame(stream: &mut DuplexStream) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).await.expect("head");
        assert!(head[1] & 0x80 == 0, "server frames must be unmasked");
        let opcode = head[0] & 0x0f;
        let len7 = head[1] & 0x7f;
        let len: usize = match len7 {
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).await.expect("ext");
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext).await.expect("ext");
                u64::from_be_bytes(ext) as usize
            }
            n => n as usize,
        };
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).await.expect("payload");
        (opcode, payload)
    }

    fn server_over_duplex() -> (
        WsServerConnection<tokio::io::ReadHalf<DuplexStream>, tokio::io::WriteHalf<DuplexStream>>,
        DuplexStream,
    ) {
        let (server_end, client_end) = tokio::io::duplex(8192);
        let (read_half, write_half) = tokio::io::split(server_end);
        (
            WsServerConnection::with_buffered_reader(BufReader::new(read_half), write_half),
            client_end,
        )
    }

    #[tokio::test]
    async fn masked_text_frame_is_unmasked_and_delivered() {
        let (mut server, mut client) = server_over_duplex();
        client
            .write_all(&client_frame(true, 0x1, b"hello", true))
            .await
            .expect("write");
        let message = tokio::time::timeout(Duration::from_secs(5), server.recv_message())
            .await
            .expect("within timeout")
            .expect("recv ok")
            .expect("a message");
        assert!(matches!(message, WsMessage::Text(ref text) if text == "hello"));
    }

    #[tokio::test]
    async fn fragmented_text_with_interleaved_ping_reassembles_and_pongs() {
        let (mut server, mut client) = server_over_duplex();
        let mut wire = client_frame(true, 0x9, b"pi", true);
        wire.extend(client_frame(false, 0x1, b"hel", true));
        wire.extend(client_frame(true, 0x0, b"lo", true));
        client.write_all(&wire).await.expect("write");
        let message = tokio::time::timeout(Duration::from_secs(5), server.recv_message())
            .await
            .expect("within timeout")
            .expect("recv ok")
            .expect("a message");
        assert!(matches!(message, WsMessage::Text(ref text) if text == "hello"));
        let (opcode, payload) =
            tokio::time::timeout(Duration::from_secs(5), read_server_frame(&mut client))
                .await
                .expect("pong within timeout");
        assert_eq!(opcode, 0xa, "ping answered with pong");
        assert_eq!(payload, b"pi");
    }

    #[tokio::test]
    async fn unmasked_client_frame_is_refused() {
        let (mut server, mut client) = server_over_duplex();
        client
            .write_all(&client_frame(true, 0x1, b"x", false))
            .await
            .expect("write");
        let result = tokio::time::timeout(Duration::from_secs(5), server.recv_message()).await;
        let err = result
            .expect("within timeout")
            .expect_err("unmasked client frame must err");
        assert!(err.contains("unmasked"), "{err}");
    }

    #[tokio::test]
    async fn server_text_sends_one_unmasked_fin_frame() {
        let (mut server, mut client) = server_over_duplex();
        server.send_text("out").await.expect("send");
        let (opcode, payload) =
            tokio::time::timeout(Duration::from_secs(5), read_server_frame(&mut client))
                .await
                .expect("frame within timeout");
        assert_eq!(opcode, 0x1);
        assert_eq!(payload, b"out");
    }

    /// Build and parse a handshake head with the given
    /// extra header lines (callers pass the host line).
    fn handshake_with(extra_lines: &str, target: &str) -> Handshake {
        let text = format!("GET {target} HTTP/1.1\r\n{extra_lines}\r\n");
        parse_handshake(&text).expect("parse")
    }

    /// The full documented header set for a token, as head
    /// lines (host on loopback port 9).
    fn good_head(token: &str) -> String {
        format!(
            "host: 127.0.0.1:9\r\n\
             authorization: Bearer {token}\r\n\
             upgrade: websocket\r\n\
             connection: keep-alive, Upgrade\r\n\
             sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             sec-websocket-version: 13"
        )
    }

    #[test]
    fn handshake_token_gate_runs_before_host_and_upgrade() {
        let bound: SocketAddr = "127.0.0.1:9".parse().expect("addr");
        // Wrong token + evil host: 401 wins (the token check
        // runs ahead of host/origin validation).
        let bad = handshake_with(
            "host: evil.example:9\r\nauthorization: Bearer wrong",
            "/session",
        );
        assert_eq!(
            validate_handshake(&bad, "right-token", bound),
            Err((401, "unauthorized"))
        );
        // Right token + evil host: 403.
        let evil = handshake_with(
            "host: evil.example:9\r\nauthorization: Bearer right-token",
            "/session",
        );
        assert_eq!(
            validate_handshake(&evil, "right-token", bound),
            Err((403, "forbidden"))
        );
    }

    #[test]
    fn handshake_accepts_only_the_documented_shape() {
        let bound: SocketAddr = "127.0.0.1:9".parse().expect("addr");
        let good = handshake_with(&good_head("t0ken"), "/session");
        assert_eq!(validate_handshake(&good, "t0ken", bound), Ok(()));
        let root = handshake_with(&good_head("t0ken"), "/");
        assert_eq!(validate_handshake(&root, "t0ken", bound), Ok(()));
        let wrong_path = handshake_with(&good_head("t0ken"), "/elsewhere");
        assert_eq!(
            validate_handshake(&wrong_path, "t0ken", bound),
            Err((404, "not found"))
        );
        let no_key_head =
            good_head("t0ken").replace("sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n", "");
        let no_key = handshake_with(&no_key_head, "/session");
        assert_eq!(
            validate_handshake(&no_key, "t0ken", bound),
            Err((400, "bad request"))
        );
    }

    #[test]
    fn duplicate_headers_are_refused_at_parse() {
        let text = "GET /session HTTP/1.1\r\nhost: 127.0.0.1:9\r\n\
                    authorization: Bearer a\r\nauthorization: Bearer b\r\n\r\n";
        // No `expect_err`: Handshake carries the bearer
        // header and deliberately has no Debug printing.
        match parse_handshake(text) {
            Ok(_) => panic!("duplicate refused"),
            Err(err) => assert!(err.contains("duplicate"), "{err}"),
        }
    }

    #[tokio::test]
    async fn handshake_head_reads_through_the_blank_line() {
        let (server_end, mut client) = tokio::io::duplex(65_536);
        let expected = "GET /session HTTP/1.1\r\nhost: 127.0.0.1:9\r\n\r\n";
        client
            .write_all(expected.as_bytes())
            .await
            .expect("write head");
        // The client stays open: the read must finish at
        // the blank line, not wait for EOF.
        let mut buffered = BufReader::new(server_end);
        let head = tokio::time::timeout(Duration::from_secs(5), read_handshake_head(&mut buffered))
            .await
            .expect("within timeout")
            .expect("head read");
        assert_eq!(head, expected);
    }

    #[tokio::test]
    async fn oversized_single_line_handshake_fails_closed_without_newline() {
        let (server_end, mut client) = tokio::io::duplex(65_536);
        // One byte past the cap and no newline anywhere:
        // the read must refuse as soon as the cap is
        // exceeded, while the client is still connected,
        // rather than buffering until EOF or the timeout.
        let oversized = vec![b'a'; MAX_HANDSHAKE_BYTES + 1];
        client.write_all(&oversized).await.expect("write oversized");
        let mut buffered = BufReader::new(server_end);
        let err = tokio::time::timeout(Duration::from_secs(5), read_handshake_head(&mut buffered))
            .await
            .expect("within timeout")
            .expect_err("oversized single line must be refused");
        assert!(err.contains("handshake exceeds"), "{err}");
        assert!(err.contains(&MAX_HANDSHAKE_BYTES.to_string()), "{err}");
    }

    /// An [`AsyncRead`] that hands out one predetermined
    /// chunk per read, so handshake splitting across reads
    /// is deterministic rather than at the mercy of duplex
    /// scheduling.
    struct ChunkedReader {
        chunks: Vec<Vec<u8>>,
        index: usize,
        offset: usize,
    }

    impl AsyncRead for ChunkedReader {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let this = self.as_mut().get_mut();
            while this.index < this.chunks.len() && this.offset >= this.chunks[this.index].len() {
                this.index += 1;
                this.offset = 0;
            }
            if this.index >= this.chunks.len() {
                return std::task::Poll::Ready(Ok(()));
            }
            let count = {
                let chunk = &this.chunks[this.index];
                let count = (chunk.len() - this.offset).min(buf.remaining());
                buf.put_slice(&chunk[this.offset..this.offset + count]);
                count
            };
            this.offset += count;
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// Read a handshake head fed in exactly these chunks.
    async fn read_head_from_chunks(chunks: &[&[u8]]) -> String {
        let reader = ChunkedReader {
            chunks: chunks.iter().map(|chunk| chunk.to_vec()).collect(),
            index: 0,
            offset: 0,
        };
        let mut buffered = BufReader::new(reader);
        tokio::time::timeout(Duration::from_secs(5), read_handshake_head(&mut buffered))
            .await
            .expect("within timeout")
            .expect("head read")
    }

    /// A complete valid head (token `t0ken`, bound port 9)
    /// whose `Origin` is not on the loopback allowlist.
    fn head_with_evil_origin() -> String {
        "GET /session HTTP/1.1\r\n\
         host: 127.0.0.1:9\r\n\
         authorization: Bearer t0ken\r\n\
         upgrade: websocket\r\n\
         connection: keep-alive, Upgrade\r\n\
         sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         sec-websocket-version: 13\r\n\
         origin: https://evil.example\r\n\r\n"
            .to_string()
    }

    #[tokio::test]
    async fn split_before_crlf_ahead_of_origin_still_reads_and_refuses_it() {
        // The chunk boundary sits right before the `\r\n`
        // terminating `sec-websocket-version: 13`. That
        // terminator arriving at the start of the next chunk
        // must not be mistaken for the blank line ending the
        // head: the `Origin` header after it is read and
        // refused by the allowlist (403), not silently
        // dropped by an early upgrade.
        let prefix = "GET /session HTTP/1.1\r\n\
                      host: 127.0.0.1:9\r\n\
                      authorization: Bearer t0ken\r\n\
                      upgrade: websocket\r\n\
                      connection: keep-alive, Upgrade\r\n\
                      sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                      sec-websocket-version: 13";
        let rest = "\r\norigin: https://evil.example\r\n\r\n";
        let head = read_head_from_chunks(&[prefix.as_bytes(), rest.as_bytes()]).await;
        assert_eq!(head, format!("{prefix}{rest}"));
        assert_eq!(head, head_with_evil_origin());
        let handshake = parse_handshake(&head).expect("parse");
        assert_eq!(
            handshake.headers.get("origin").map(String::as_str),
            Some("https://evil.example")
        );
        let bound: SocketAddr = "127.0.0.1:9".parse().expect("addr");
        assert_eq!(
            validate_handshake(&handshake, "t0ken", bound),
            Err((403, "forbidden"))
        );
    }

    #[tokio::test]
    async fn split_before_lf_ahead_of_origin_still_reads_and_refuses_it() {
        // The LF-only shape of the same split: the `\n` at
        // the start of the second chunk terminates the
        // version line, it is not the blank line.
        let prefix = "GET /session HTTP/1.1\n\
                      host: 127.0.0.1:9\n\
                      authorization: Bearer t0ken\n\
                      upgrade: websocket\n\
                      connection: keep-alive, Upgrade\n\
                      sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\n\
                      sec-websocket-version: 13";
        let rest = "\norigin: https://evil.example\n\n";
        let head = read_head_from_chunks(&[prefix.as_bytes(), rest.as_bytes()]).await;
        assert_eq!(head, format!("{prefix}{rest}"));
        let handshake = parse_handshake(&head).expect("parse");
        assert_eq!(
            handshake.headers.get("origin").map(String::as_str),
            Some("https://evil.example")
        );
        let bound: SocketAddr = "127.0.0.1:9".parse().expect("addr");
        assert_eq!(
            validate_handshake(&handshake, "t0ken", bound),
            Err((403, "forbidden"))
        );
    }

    #[tokio::test]
    async fn split_between_cr_and_lf_ahead_of_authorization_still_reads_it() {
        // The chunk boundary sits between `\r` and `\n` of
        // the `Host` line terminator, ahead of the
        // `Authorization` header. The lone `\n` starting
        // the next chunk completes that line; it does not
        // end the head, so the token is read and the
        // handshake validates.
        let prefix = "GET /session HTTP/1.1\r\nhost: 127.0.0.1:9\r";
        let rest = "\nauthorization: Bearer t0ken\r\n\
                    upgrade: websocket\r\n\
                    connection: keep-alive, Upgrade\r\n\
                    sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                    sec-websocket-version: 13\r\n\r\n";
        let head = read_head_from_chunks(&[prefix.as_bytes(), rest.as_bytes()]).await;
        assert_eq!(head, format!("{prefix}{rest}"));
        let handshake = parse_handshake(&head).expect("parse");
        assert_eq!(
            handshake.headers.get("authorization").map(String::as_str),
            Some("Bearer t0ken")
        );
        let bound: SocketAddr = "127.0.0.1:9".parse().expect("addr");
        assert_eq!(validate_handshake(&handshake, "t0ken", bound), Ok(()));
    }

    #[tokio::test]
    async fn split_across_the_blank_line_still_terminates_there() {
        // The final blank line is itself split, between
        // its `\r` and `\n`: termination must fire exactly
        // when the second half arrives, neither earlier
        // (on the previous line's terminator) nor never.
        let headers = "GET /session HTTP/1.1\r\n\
                       host: 127.0.0.1:9\r\n\
                       authorization: Bearer t0ken\r\n\
                       upgrade: websocket\r\n\
                       connection: keep-alive, Upgrade\r\n\
                       sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                       sec-websocket-version: 13\r\n";
        let head = read_head_from_chunks(&[headers.as_bytes(), b"\r", b"\n"]).await;
        assert_eq!(head, format!("{headers}\r\n"));
        let handshake = parse_handshake(&head).expect("parse");
        assert_eq!(
            handshake
                .headers
                .get("sec-websocket-version")
                .map(String::as_str),
            Some("13")
        );
        let bound: SocketAddr = "127.0.0.1:9".parse().expect("addr");
        assert_eq!(validate_handshake(&handshake, "t0ken", bound), Ok(()));
    }

    #[test]
    fn classify_separates_subset_unsupported_and_unknown() {
        for method in [
            "session.status",
            "session.new",
            "session.end",
            "browsingContext.getTree",
            "browsingContext.navigate",
            "browsingContext.snapshot",
            "input.click",
            "input.typeText",
            "input.submitForm",
        ] {
            assert_ne!(classify(method), CommandKind::Unknown, "{method}");
            assert_ne!(classify(method), CommandKind::Unsupported, "{method}");
        }
        assert_eq!(classify("script.evaluate"), CommandKind::Unsupported);
        assert_eq!(classify("input.performActions"), CommandKind::Unsupported);
        assert_eq!(classify("totally.bogus"), CommandKind::Unknown);
    }

    #[test]
    fn error_envelope_echoes_id_and_code() {
        let response = error_response(json!(7), ERR_UNKNOWN_COMMAND, "nope");
        assert_eq!(response["id"], json!(7));
        assert_eq!(response["type"], json!("error"));
        assert_eq!(response["error"], json!("unknown command"));
        assert_eq!(response["message"], json!("nope"));
        let null_id = error_response(Value::Null, ERR_INVALID_ARGUMENT, "bad");
        assert_eq!(null_id["id"], Value::Null);
    }

    #[test]
    fn context_param_must_match_the_one_driven_context() {
        let mut params = Map::new();
        params.insert("context".to_string(), json!("ctx-1"));
        assert_eq!(require_context(&params, "ctx-1").expect("match"), "ctx-1");
        let err = require_context(&params, "ctx-2").expect_err("mismatch");
        assert_eq!(err.code, ERR_NO_SUCH_CONTEXT);
        let err = require_context(&Map::new(), "ctx-1").expect_err("missing");
        assert_eq!(err.code, ERR_INVALID_ARGUMENT);
    }

    #[test]
    fn unknown_param_keys_are_named_in_the_refusal() {
        let mut params = Map::new();
        params.insert("bogus".to_string(), json!(true));
        let err =
            reject_unknown_keys(&params, &["context"], "input.click").expect_err("bogus refused");
        assert_eq!(err.code, ERR_INVALID_ARGUMENT);
        assert!(err.message.contains("\"bogus\""), "{}", err.message);
        assert!(err.message.contains("input.click"), "{}", err.message);
    }

    #[test]
    fn params_must_be_an_object_when_present() {
        let absent: Map<String, Value> = Map::new();
        assert!(params_object(&Value::Null)
            .expect("null reads empty")
            .is_empty());
        assert!(params_object(&json!({"a": 1})).is_ok());
        let err = params_object(&json!([1, 2])).expect_err("array refused");
        assert_eq!(err.code, ERR_INVALID_ARGUMENT);
        assert!(params_object(&json!({})).expect("empty").is_empty());
        assert!(absent.is_empty());
    }
}
