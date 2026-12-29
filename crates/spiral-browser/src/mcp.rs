//! Provenance (ADR-0009): clean-room browser-process MCP server
//! over the Miton-salvaged enforcement machinery
//! (`docs/decisions/0009-miton-salvage.md`).
//!
//! MCP server (M2-21 Slice 1, ADR 0021): an `rmcp` stdio server
//! exposing the browser tool surface to external MCP clients,
//! **behind** the `EnforcementGate`. The server holds no
//! enforcement state of its own: every tool call is authorised
//! by the gate (registry → schema → trust×mode matrix →
//! parameter-bound approvals → ledger), and the approval
//! *grant* decision is a browser-process operator action the
//! MCP client cannot perform itself — presenting a token
//! reference without an operator grant executes nothing.
//!
//! Tool effects run against an [`AgentPageSession`] in
//! per-site renderer processes (M3-27, ADR 0042):
//! navigate/snapshot/click/type_text/submit_form are
//! renderer IPC requests over the renderer's DOM
//! (documented selector subset: `tag`, `#id`, `.class`);
//! send_message posts to the current origin's
//! `/api/messages` endpoint through the confined client
//! without parsing any response. The shell's trusted
//! fixture surfaces keep the separate in-process
//! [`PageSession`].
//!
//! Trust is derived from the page per tool call (M3-20,
//! ADR 0036): the bridge holds only the operator's enrolled
//! origin list and classifies the session origin (governed by
//! the redirect-final URL when one was resolved) through
//! [`spiral_agent::trust::classify`] on every call, so
//! navigating away from an enrolled origin immediately drops
//! the call to untrusted handling. The loopback Streamable
//! HTTP transport (M2-29, ADR 0023) additionally requires the
//! per-launch bearer token minted at startup (M3-20); stdio
//! is unchanged — the spawning process is its trust boundary.
//!
//! The gate path is shared with the WebDriver BiDi server
//! (`crate::bidi`, M3-05, ADR 0048): [`McpBridge::call_tool_gated`]
//! returns a transport-neutral outcome that MCP formats as
//! above and BiDi formats as a success/error response — one
//! enforcement path behind both local automation surfaces.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rmcp::model::{
    CallToolRequestMethod, CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
    Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
    Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde_json::{json, Value};
use spiral_agent::{
    ActionKind, AgentMode, ApprovalToken, AuthorizeCall, CertificateState, FormSignal,
    GateDecision, OriginTrust, PageSignals,
};
use spiral_core::{
    validate_frame_rgba, AgentAction, AgentError, AgentErrorKind, AgentOutcome, BrowserToRenderer,
    IPCMessage, LoadFailure, RendererToBrowser, TabId,
};
use spiral_dom::{Dom, NodeId, NodeKind};
use spiral_net::{DnsResolver, EgressPolicy};
use spiral_network::Client;
use thiserror::Error;

use crate::agent::AgentRuntime;
use crate::find::{FindMatch, FindSession};
use crate::renderer_host::{
    classify_url, next_chain_initiator, shared_trusted_hosts, EnsureOutcome, IsolationClass,
    RendererHost,
};
use crate::slice::{document_from_response, read_document, DocumentError};

/// Gate/ledger grant id presented for MCP-originated calls.
const MCP_GRANT_ID: &str = "mcp";
/// Approval lifetime for MCP Ask decisions (seconds).
const MCP_APPROVAL_TTL_SECS: u64 = 300;
/// Reserved argument name a client echoes to present an
/// approval reference (stripped before gate validation).
const APPROVAL_REF_ARGUMENT_KEY: &str = "__spiral_approval_ref";

/// Cap on simultaneously pending (ungranted) approvals held
/// by a bridge: past it, new Asks fail closed instead of
/// accumulating references an operator cannot review.
const MAX_PENDING_APPROVALS: usize = 256;

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Page-session failures surfaced to MCP callers as tool errors.
#[derive(Clone, Debug, Error)]
pub enum McpSessionError {
    #[error("network: {0}")]
    Network(String),
    /// The server never delivered a page, for a known reason.
    #[error("network: {detail}")]
    Load {
        /// What went wrong.
        cause: LoadFailure,
        /// The host it went wrong with.
        host: String,
        /// Technical detail.
        detail: String,
    },
    /// The response is a file, which only the browser may save.
    #[error("{url} is a file, not a page Spiral can show; nothing was saved")]
    Download {
        /// The requested URL.
        url: String,
        /// The server's name for the file: untrusted, may be empty.
        filename: String,
    },
    #[error("page fetch returned HTTP {0} for {1}")]
    BadStatus(u16, String),
    #[error("parse failure for {0}: {1}")]
    Parse(String, String),
    #[error("no page is loaded in this session")]
    NoPage,
    #[error("selector {0:?} matched no element on the current page")]
    NoMatch(String),
    #[error("unsupported selector {0:?} (supported: tag, #id, .class)")]
    BadSelector(String),
    #[error("invalid MCP server configuration: {0}")]
    InvalidConfig(String),
}

impl From<spiral_core::Error> for McpSessionError {
    fn from(err: spiral_core::Error) -> Self {
        let detail = err.to_string();
        match err {
            spiral_core::Error::Load { cause, host, .. } => Self::Load {
                cause,
                host,
                detail,
            },
            _ => Self::Network(detail),
        }
    }
}

impl McpSessionError {
    /// The failure to show `url`'s response as a page.
    #[must_use]
    pub fn from_document(url: &str, err: DocumentError) -> Self {
        let url = url.to_string();
        match err {
            DocumentError::Network(err) => err.into(),
            DocumentError::Parse(detail) => Self::Parse(url, detail),
            DocumentError::Empty(status) => Self::BadStatus(status, url),
            DocumentError::File { filename } => Self::Download {
                url,
                filename: filename.unwrap_or_default(),
            },
        }
    }
}

/// ` (HTTP 404)` for an error page, nothing for an ordinary one.
#[must_use]
pub fn status_note(status: u16) -> String {
    if (200..300).contains(&status) {
        String::new()
    } else {
        format!(" (HTTP {status})")
    }
}

/// The browser-process page session tools act on.
pub struct PageSession {
    client: Client<DnsResolver>,
    url: Option<String>,
    /// Final URL after any redirect chain settled for the
    /// loaded page (M3-01 shell supply for the gate's
    /// navigation-egress classification, ADR 0018/0030). For
    /// the buffered POST path this is the submitted target —
    /// the buffered client does not report its final URL, and
    /// claiming otherwise would fabricate a resolution.
    final_url: Option<String>,
    /// Whether the loaded page's fetch observably redirected
    /// (final URL differs from the requested URL). A lower
    /// bound only — the streaming response reports the final
    /// URL, not the hop count (see `page_signals`).
    redirect_observed: bool,
    dom: Option<Dom>,
    /// Find-in-page state over the stored DOM (M3-02); cleared
    /// whenever a new page is stored.
    find: FindSession,
}

impl PageSession {
    /// A session with the production confined client.
    pub fn new() -> Result<Self, McpSessionError> {
        let mut resolver = DnsResolver::new();
        resolver
            .init()
            .map_err(|e| McpSessionError::Network(e.to_string()))?;
        let mut client = Client::new(resolver);
        client.confine_egress();
        Ok(Self {
            client,
            url: None,
            final_url: None,
            redirect_observed: false,
            dom: None,
            find: FindSession::new(),
        })
    }

    /// A session over an explicit client (tests inject a
    /// loopback-allowed confined policy).
    #[must_use]
    pub fn with_client(client: Client<DnsResolver>) -> Self {
        Self {
            client,
            url: None,
            final_url: None,
            redirect_observed: false,
            dom: None,
            find: FindSession::new(),
        }
    }

    /// Serialised origin of the loaded page, if any.
    #[must_use]
    pub fn current_origin(&self) -> Option<String> {
        let url = self.url.as_ref()?;
        spiral_core::Url::parse(url)
            .ok()
            .map(|parsed| parsed.serialised_origin())
    }

    /// The loaded page URL, if any.
    #[must_use]
    pub fn current_url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// One attribute of the first selector match (operator /
    /// test introspection of session effects).
    pub fn attribute(&self, selector: &str, name: &str) -> Result<Option<String>, McpSessionError> {
        let id = self.find(selector)?;
        let dom = self.dom.as_ref().expect("page checked above");
        Ok(dom.get_attribute(id, name).map(str::to_string))
    }

    /// Fetch and parse `url`, replacing the current page. A
    /// server's error page is a page (M3-59); a failure or a file
    /// leaves the previous page in place.
    ///
    /// Fetching is streaming (M3-01) so the resolved final URL
    /// after redirects is observable and stored for the gate's
    /// `AuthorizeCall` supply; the buffered `get` discards it.
    /// Body bytes are reassembled exactly as before.
    pub async fn navigate(&mut self, url: &str) -> Result<String, McpSessionError> {
        let mut response = self.client.get_streaming(url).await?;
        let final_url = response.final_url().to_string();
        let document = read_document(&mut response)
            .await
            .map_err(|err| McpSessionError::from_document(url, err))?;
        let redirect_observed = final_url != url;
        self.store_page(url, Some(final_url), redirect_observed, document.dom);
        Ok(format!(
            "loaded {url} ({} bytes){}",
            document.bytes,
            status_note(response.status())
        ))
    }

    /// Parse `html` and store it as the current page under
    /// `url` (the shell's fixture path, M3-02; no fetch).
    /// Find state resets with every stored page.
    pub fn load_document(&mut self, url: &str, html: &str) -> Result<(), McpSessionError> {
        let dom = spiral_fmt::parse_html(html)
            .map_err(|e| McpSessionError::Parse(url.to_string(), e.to_string()))?;
        self.store_page(url, Some(url.to_string()), false, dom);
        Ok(())
    }

    /// Shared store step for navigate/submit/load_document: swap
    /// page fields and clear find.
    fn store_page(
        &mut self,
        url: &str,
        final_url: Option<String>,
        redirect_observed: bool,
        dom: Dom,
    ) {
        self.redirect_observed = redirect_observed;
        self.final_url = final_url;
        self.url = Some(url.to_string());
        self.dom = Some(dom);
        self.find.clear();
    }

    /// The stored DOM, if a page is loaded.
    #[must_use]
    pub fn dom(&self) -> Option<&Dom> {
        self.dom.as_ref()
    }

    /// Document title text (first `<title>`), trimmed, if the
    /// page has one. Used for history entries (M3-02).
    #[must_use]
    pub fn document_title(&self) -> Option<String> {
        let dom = self.dom.as_ref()?;
        let title_id = dom
            .descendants_by_tag(dom.root, "title")
            .into_iter()
            .next()?;
        let mut parts = Vec::new();
        collect_text(dom, title_id, &mut parts);
        let joined = parts.join(" ");
        let trimmed = joined.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    /// Run a find over the stored DOM; returns the find-bar
    /// status pair `(current 1-based, total)`.
    pub fn find_text(&mut self, query: &str) -> Result<(usize, usize), McpSessionError> {
        let dom = self.dom.as_ref().ok_or(McpSessionError::NoPage)?;
        self.find.set_query(dom, query.to_string());
        Ok(self.find.status())
    }

    /// Advance the find position (wrapping). `None` when no
    /// page is loaded or the query matches nothing.
    #[must_use]
    pub fn find_next(&mut self) -> Option<FindMatch> {
        self.find.next_match()
    }

    /// Step the find position back (wrapping).
    #[must_use]
    pub fn find_previous(&mut self) -> Option<FindMatch> {
        self.find.previous_match()
    }

    /// Current find-bar status `(current 1-based, total)`.
    #[must_use]
    pub fn find_status(&self) -> (usize, usize) {
        self.find.status()
    }

    /// The active find query (empty when find is inactive).
    #[must_use]
    pub fn find_query(&self) -> &str {
        self.find.query()
    }

    /// Clear find query, matches and position.
    pub fn clear_find(&mut self) {
        self.find.clear();
    }

    /// Resolved final URL of the loaded page after redirects,
    /// if any. This is the value the bridge supplies as the
    /// gate's `redirect_final_url` (ADR 0018's open shell
    /// wiring item, landed in M3-01).
    #[must_use]
    pub fn current_final_url(&self) -> Option<&str> {
        self.final_url.as_deref()
    }

    /// Structural page signals for the Tier 0 advisory
    /// (M3-01): extracted from the stored DOM only — form
    /// shapes and origin facts, never form values or page text.
    ///
    /// Honest gaps, recorded rather than papered over:
    /// `certificate` is `Valid` exactly when the page was
    /// fetched over HTTPS (the TLS stack validated the chain
    /// or the fetch would have failed) and `Absent` on plain
    /// HTTP; the extractor does not inspect chains itself.
    /// `redirect_chain_len` is a lower bound (1 when a redirect
    /// was observed, else 0) because the streaming response
    /// reports the final URL, not the hop count.
    /// Permission prompts and dark patterns are not observed
    /// by this extractor and stay empty.
    /// `domain_age_days` is unknown (`None`): no age source is
    /// wired into the fetch path.
    pub fn page_signals(&self) -> Result<PageSignals, McpSessionError> {
        let dom = self.dom.as_ref().ok_or(McpSessionError::NoPage)?;
        let url = self.url.as_ref().ok_or(McpSessionError::NoPage)?;
        let page_url = self.final_url.as_deref().unwrap_or(url);
        page_signals_for(dom, page_url, self.redirect_observed)
    }
}

/// Structural page signals for one parsed DOM at `page_url`
/// (the redirect-final URL when one settled, so origin
/// facts and form-action resolution describe the page that
/// actually loaded). Shared by the in-process session above
/// and the renderer binary (M3-27), which computes signals
/// over its own DOM for the bridge.
pub fn page_signals_for(
    dom: &Dom,
    url: &str,
    redirect_observed: bool,
) -> Result<PageSignals, McpSessionError> {
    let parsed = spiral_core::Url::parse(url)
        .map_err(|e| McpSessionError::Parse(url.to_string(), e.to_string()))?;
    let origin_host = parsed.host_str().unwrap_or_default();
    let origin_https = parsed.scheme() == "https";
    let mut forms = Vec::new();
    for form_id in dom.descendants_by_tag(dom.root, "form") {
        let action_raw = dom.get_attribute(form_id, "action").unwrap_or("");
        let action_host = if action_raw.is_empty() {
            origin_host.clone()
        } else {
            resolve_url(url, action_raw)
                .ok()
                .and_then(|resolved| spiral_core::Url::parse(&resolved).ok())
                .and_then(|resolved| resolved.host_str())
                .unwrap_or_else(|| origin_host.clone())
        };
        let method_post = dom
            .get_attribute(form_id, "method")
            .is_some_and(|method| method.eq_ignore_ascii_case("post"));
        let inputs = dom.descendants_by_tag(form_id, "input");
        let has_password_field = inputs.iter().any(|id| {
            dom.get_attribute(*id, "type")
                .is_some_and(|t| t.eq_ignore_ascii_case("password"))
        });
        let has_payment_field = inputs.iter().any(|id| {
            ["autocomplete", "name", "id"].iter().any(|attr| {
                dom.get_attribute(*id, attr).is_some_and(|value| {
                    let value = value.to_ascii_lowercase();
                    value.contains("cc-")
                        || value.contains("card")
                        || value.contains("cvv")
                        || value.contains("expiry")
                })
            })
        });
        let field_count = (inputs.len()
            + dom.descendants_by_tag(form_id, "textarea").len()
            + dom.descendants_by_tag(form_id, "select").len()) as u32;
        forms.push(FormSignal {
            action_host,
            has_password_field,
            has_payment_field,
            field_count,
            method_post,
        });
    }
    Ok(PageSignals {
        origin_host,
        origin_https,
        forms,
        domain_age_days: None,
        certificate: if origin_https {
            CertificateState::Valid
        } else {
            CertificateState::Absent
        },
        permission_prompts: Vec::new(),
        dark_patterns: Vec::new(),
        redirect_chain_len: u32::from(redirect_observed),
    })
}

impl PageSession {
    /// Text outline of the current page: non-empty text nodes
    /// in document order, capped at `max_chars`.
    pub fn snapshot(&self, max_chars: Option<usize>) -> Result<String, McpSessionError> {
        let dom = self.dom.as_ref().ok_or(McpSessionError::NoPage)?;
        Ok(snapshot_text_of(dom, self.current_url(), max_chars))
    }

    fn find(&self, selector: &str) -> Result<NodeId, McpSessionError> {
        let dom = self.dom.as_ref().ok_or(McpSessionError::NoPage)?;
        find_first(dom, selector)
    }

    /// Mark the first match clicked (`data-spiral-clicked`).
    pub fn click(&mut self, selector: &str) -> Result<String, McpSessionError> {
        let id = self.find(selector)?;
        let dom = self.dom.as_mut().expect("page checked above");
        apply_click(dom, id, selector)
    }

    /// Set the `value` attribute of the first match.
    pub fn type_text(&mut self, selector: &str, text: &str) -> Result<String, McpSessionError> {
        let id = self.find(selector)?;
        let dom = self.dom.as_mut().expect("page checked above");
        apply_type(dom, id, selector, text)
    }

    /// Submit the first matching form: collect its named
    /// inputs, resolve the action against the page URL, and
    /// perform the submission through the confined client
    /// (GET navigations replace the page; POST bodies are
    /// form-encoded). The response becomes the current page.
    ///
    /// Only for the shell's built-in pages: a GET form here does not
    /// name the submitting page, so `SameSite=Strict` cookies would go
    /// to another site. Web pages use [`AgentPageSession`] (M3-49).
    pub async fn submit_form(&mut self, selector: &str) -> Result<String, McpSessionError> {
        let (action_raw, method, fields) = {
            let id = self.find(selector)?;
            let dom = self.dom.as_ref().expect("page checked above");
            if dom.get_tag(id) != Some("form") {
                return Err(McpSessionError::BadSelector(format!(
                    "{selector:?} matched a non-form element"
                )));
            }
            let action = dom
                .get_attribute(id, "action")
                .map(str::to_string)
                .unwrap_or_default();
            let method = dom
                .get_attribute(id, "method")
                .unwrap_or("get")
                .to_ascii_lowercase();
            let fields = form_fields(dom, id);
            (action, method, fields)
        };
        let current = self.url.clone().ok_or(McpSessionError::NoPage)?;
        let target = resolve_url(&current, &action_raw)?;
        let encoded = form_encode(&fields);
        match method.as_str() {
            "post" => {
                let response = self
                    .client
                    .post(&target, encoded.as_bytes())
                    .await
                    .map_err(|e| McpSessionError::Network(e.to_string()))?;
                self.load_response(&target, &response).await
            }
            _ => {
                let separator = if target.contains('?') { '&' } else { '?' };
                let url = if encoded.is_empty() {
                    target
                } else {
                    format!("{target}{separator}{encoded}")
                };
                self.navigate(&url).await
            }
        }
    }

    /// Egress-class send: POST the text as JSON to the current
    /// origin's `/api/messages` endpoint through the confined
    /// client. The response status is reported; the page does
    /// not change.
    pub async fn send_message(&self, text: &str) -> Result<String, McpSessionError> {
        let origin = self.current_origin().ok_or(McpSessionError::NoPage)?;
        let url = format!("{origin}/api/messages");
        let body = json!({"text": text}).to_string();
        let response = self
            .client
            .post(&url, body.as_bytes())
            .await
            .map_err(|e| McpSessionError::Network(e.to_string()))?;
        Ok(format!(
            "posted {} chars to {url} (HTTP {})",
            text.len(),
            response.status
        ))
    }

    async fn load_response(
        &mut self,
        url: &str,
        response: &spiral_core::HttpResponse,
    ) -> Result<String, McpSessionError> {
        let dom = document_from_response(response.status, &response.headers, &response.body)
            .map_err(|err| McpSessionError::from_document(url, err))?;
        // Buffered POST: final URL after redirects is not
        // reported by this client path, so the submitted
        // target is supplied as-is (documented on the field).
        self.store_page(url, Some(url.to_string()), false, dom);
        Ok(format!(
            "submitted; now on {url}{}",
            status_note(response.status)
        ))
    }
}

/// Tab id agent sessions use inside their own
/// `RendererHost` (the shell's host uses tab 1 in its own
/// host instance; hosts never share renderer processes).
const AGENT_TAB_ID: TabId = TabId(1_000_000);
/// Viewport agent navigations lay out at (the shell default).
const AGENT_VIEWPORT: (f32, f32) = (1024.0, 768.0);
/// Bound on one renderer navigation/action round-trip,
/// mirroring the shell host worker's navigation timeout.
/// A navigation drive applies it separately to the wait
/// for the first frame and to the settle after it
/// (M3-87, ADR 0050).
const AGENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Locate the `spiral-renderer` binary for this executable
/// (mirrors the shell's locator in `window.rs`):
/// `SPIRAL_RENDERER_PATH` when set is authoritative,
/// otherwise walk the executable directory's ancestors.
pub fn located_renderer_program() -> PathBuf {
    if let Ok(override_path) = std::env::var("SPIRAL_RENDERER_PATH") {
        if !override_path.is_empty() {
            return PathBuf::from(override_path);
        }
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("spiral-browser"));
    let dir = exe
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = if cfg!(windows) {
        "spiral-renderer.exe"
    } else {
        "spiral-renderer"
    };
    for ancestor in dir.ancestors() {
        let candidate = ancestor.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    dir.join(name)
}

/// Per-session renderer socket/scratch directory.
fn agent_runtime_dir() -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("spiral-agent-{}-{seq}", std::process::id()))
}

/// Construction config for an [`AgentPageSession`].
#[derive(Clone)]
pub struct AgentRendererConfig {
    /// The `spiral-renderer` binary to spawn.
    pub program: PathBuf,
    /// Socket/scratch directory for spawned renderers.
    pub runtime_dir: PathBuf,
    /// Profile directory handed to renderers (`None` keeps
    /// their security state, e.g. HSTS, in memory only).
    pub profile_dir: Option<PathBuf>,
    /// Egress policy the broker applies to every dial the
    /// session's renderers make (and the `send_message`
    /// client): production is confined; tests allow their
    /// loopback fixture explicitly.
    pub broker_egress: Option<EgressPolicy>,
    /// Cookie store for this session's renderers (M3-56):
    /// `None` gives the session its own memory-only store,
    /// separate from the user's browser store.
    pub cookie_store: Option<std::sync::Arc<dyn spiral_network::CookieStore>>,
}

impl std::fmt::Debug for AgentRendererConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentRendererConfig")
            .field("program", &self.program)
            .field("runtime_dir", &self.runtime_dir)
            .field("profile_dir", &self.profile_dir)
            .field("broker_egress", &self.broker_egress)
            .field("cookie_store", &self.cookie_store.is_some())
            .finish()
    }
}

impl AgentRendererConfig {
    /// The production agent-session renderer configuration: the
    /// located renderer binary, a unique runtime directory, the
    /// confined broker egress policy, and `profile_dir` (the
    /// profile passed by the shell) as a browser-owned subdirectory
    /// renderers may read and write.
    #[must_use]
    pub fn production(profile_dir: Option<PathBuf>) -> Self {
        Self {
            program: located_renderer_program(),
            runtime_dir: agent_runtime_dir(),
            profile_dir: profile_dir.map(|dir| dir.join("agent-renderer")),
            broker_egress: Some(EgressPolicy::confined()),
            cookie_store: None,
        }
    }
}

/// Commands from an [`AgentPageSession`] to its worker
/// thread, which owns the `RendererHost` on its own
/// current-thread runtime (transports are runtime-bound:
/// the host never migrates, mirroring the shell worker).
enum AgentCommand {
    Navigate {
        url: String,
        /// The page whose form this is; `None` for an address the
        /// agent named.
        initiator: Option<String>,
        reply: tokio::sync::oneshot::Sender<AgentNavReply>,
    },
    Request {
        request_id: u64,
        action: AgentAction,
        reply: tokio::sync::oneshot::Sender<Result<AgentOutcome, McpSessionError>>,
    },
    RendererCount {
        reply: tokio::sync::oneshot::Sender<usize>,
    },
}

/// What a completed agent navigation reports back.
#[derive(Clone)]
struct AgentNavReport {
    requested_url: String,
    final_url: String,
    title: String,
    /// The renderer's word for the page's HTTP status, only ever
    /// repeated to the agent.
    status: String,
    /// What started the navigation, kept so that restoring the
    /// page sends the same cookies as loading it did.
    initiator: Option<String>,
}

/// The outcome of one worker navigation drive (review
/// round 1): on success `report` is the new committed
/// page; on failure it is the restored previous page
/// when rollback succeeded, `clear` tells the browser
/// session to drop its page facts when neither a page
/// nor a restore survives, and `error` is the original
/// navigation failure either way.
struct AgentNavReply {
    report: Option<AgentNavReport>,
    clear: bool,
    error: Option<McpSessionError>,
}

/// The MCP/agent page session (M3-27): every tool effect
/// runs in the per-site renderer process over IPC; this
/// browser-process handle keeps only the session facts the
/// gate needs (requested/final URL, title, page presence)
/// plus the confined `send_message` POST client (an egress
/// effect with no page parsing — see ADR 0042). Page bytes
/// are fetched, parsed, scripted and acted on only inside
/// the renderer; the gate and ledger never leave this
/// process.
pub struct AgentPageSession {
    commands: tokio::sync::mpsc::UnboundedSender<AgentCommand>,
    send_client: Client<DnsResolver>,
    url: Option<String>,
    final_url: Option<String>,
    redirect_observed: bool,
    title: Option<String>,
    has_page: bool,
    next_request_id: u64,
}

impl AgentPageSession {
    /// A production session: located renderer binary,
    /// unique runtime dir, confined broker egress (the
    /// M2-18 posture), in-memory renderer profile state.
    pub fn new() -> Result<Self, McpSessionError> {
        Self::with_config(AgentRendererConfig {
            program: located_renderer_program(),
            runtime_dir: agent_runtime_dir(),
            profile_dir: None,
            broker_egress: Some(EgressPolicy::confined()),
            cookie_store: None,
        })
    }

    /// A session over an explicit host config (tests pin
    /// the program and their loopback egress allowance).
    pub fn with_config(config: AgentRendererConfig) -> Result<Self, McpSessionError> {
        let mut resolver = DnsResolver::new();
        resolver
            .init()
            .map_err(|e| McpSessionError::Network(e.to_string()))?;
        let mut send_client = Client::new(resolver);
        send_client.set_egress_policy(config.broker_egress.clone());
        let mut host = RendererHost::new(
            &config.program,
            &config.runtime_dir,
            Vec::new(),
            config.profile_dir.clone(),
        )
        .map_err(|e| McpSessionError::Network(format!("renderer host unavailable: {e}")))?;
        host.set_broker_egress_policy(config.broker_egress);
        host.set_cookie_store(config.cookie_store.unwrap_or_else(|| {
            std::sync::Arc::new(crate::cookies::PersistentCookieStore::open(None))
                as std::sync::Arc<dyn spiral_network::CookieStore>
        }));
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || agent_worker_loop(host, rx));
        Ok(Self {
            commands: tx,
            send_client,
            url: None,
            final_url: None,
            redirect_observed: false,
            title: None,
            has_page: false,
            next_request_id: 1,
        })
    }

    /// Serialised origin of the loaded page, if any
    /// (governed by the redirect-final URL at classify time,
    /// exactly as the in-process session supplied it).
    #[must_use]
    pub fn current_origin(&self) -> Option<String> {
        let url = self.url.as_ref()?;
        spiral_core::Url::parse(url)
            .ok()
            .map(|parsed| parsed.serialised_origin())
    }

    /// The loaded page URL, if any.
    #[must_use]
    pub fn current_url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// Resolved final URL of the loaded page after redirects.
    #[must_use]
    pub fn current_final_url(&self) -> Option<&str> {
        self.final_url.as_deref()
    }

    /// Document title reported by the renderer for the
    /// loaded page, if it has one.
    #[must_use]
    pub fn document_title(&self) -> Option<String> {
        self.title.clone()
    }

    /// Live renderer processes serving this session's sites.
    pub async fn renderer_count(&self) -> usize {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .commands
            .send(AgentCommand::RendererCount { reply: tx })
            .is_err()
        {
            return 0;
        }
        rx.await.unwrap_or(0)
    }

    /// One IPC round-trip: send the action, await its
    /// outcome, and reconstruct session errors so tool-error
    /// text matches the in-process session exactly.
    async fn round_trip(&mut self, action: AgentAction) -> Result<AgentOutcome, McpSessionError> {
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.commands
            .send(AgentCommand::Request {
                request_id,
                action,
                reply: tx,
            })
            .map_err(|_| McpSessionError::Network("agent renderer worker unavailable".into()))?;
        rx.await
            .map_err(|_| McpSessionError::Network("agent renderer worker unavailable".into()))?
    }

    /// Fold a submit outcome's URL/title into the mirror state.
    fn apply_outcome_page(&mut self, outcome: &AgentOutcome) {
        if let Some(page_url) = &outcome.page_url {
            let requested = outcome
                .requested_url
                .clone()
                .unwrap_or_else(|| page_url.clone());
            self.redirect_observed = requested != *page_url;
            self.url = Some(requested);
            self.final_url = Some(page_url.clone());
            self.has_page = true;
        }
        if let Some(title) = &outcome.title {
            self.title = (!title.trim().is_empty()).then(|| title.clone());
        }
    }

    /// Fetch and parse `url` in the site's renderer,
    /// replacing the current page. On failure the
    /// previous committed page stays current (the worker
    /// rolls the tab binding back; review round 1), or
    /// the session clears to no-page when no restore is
    /// possible — browser facts and the renderer that
    /// will receive actions always agree.
    pub async fn navigate(&mut self, url: &str) -> Result<String, McpSessionError> {
        self.navigate_from(url, None).await
    }

    async fn navigate_from(
        &mut self,
        url: &str,
        initiator: Option<String>,
    ) -> Result<String, McpSessionError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.commands
            .send(AgentCommand::Navigate {
                url: url.to_string(),
                initiator,
                reply: tx,
            })
            .map_err(|_| McpSessionError::Network("agent renderer worker unavailable".into()))?;
        let reply = rx
            .await
            .map_err(|_| McpSessionError::Network("agent renderer worker unavailable".into()))?;
        if let Some(report) = &reply.report {
            self.redirect_observed = report.final_url != report.requested_url;
            self.url = Some(report.requested_url.clone());
            self.final_url = Some(report.final_url.clone());
            self.title = (!report.title.trim().is_empty()).then(|| report.title.clone());
            self.has_page = true;
        } else if reply.clear {
            self.url = None;
            self.final_url = None;
            self.title = None;
            self.redirect_observed = false;
            self.has_page = false;
        }
        match reply.error {
            Some(err) => Err(err),
            None => {
                let status = reply.report.and_then(|report| report.status.parse().ok());
                Ok(format!(
                    "loaded {url}{}",
                    status_note(status.unwrap_or(200))
                ))
            }
        }
    }

    /// Text outline of the current page, produced in the
    /// renderer from its DOM.
    pub async fn snapshot(&mut self, max_chars: Option<usize>) -> Result<String, McpSessionError> {
        if !self.has_page {
            return Err(McpSessionError::NoPage);
        }
        let outcome = self.round_trip(AgentAction::Snapshot { max_chars }).await?;
        outcome
            .snapshot
            .ok_or_else(|| McpSessionError::Network("renderer returned no snapshot".into()))
    }

    /// Structural page signals computed in the renderer
    /// over its DOM (form shapes and origin facts only).
    pub async fn page_signals(&mut self) -> Result<PageSignals, McpSessionError> {
        if !self.has_page {
            return Err(McpSessionError::NoPage);
        }
        let outcome = self.round_trip(AgentAction::PageSignals).await?;
        let wire = outcome
            .signals
            .ok_or_else(|| McpSessionError::Network("renderer returned no signals".into()))?;
        Ok(PageSignals {
            origin_host: wire.origin_host,
            origin_https: wire.origin_https,
            forms: wire
                .forms
                .into_iter()
                .map(|form| FormSignal {
                    action_host: form.action_host,
                    has_password_field: form.has_password_field,
                    has_payment_field: form.has_payment_field,
                    field_count: form.field_count,
                    method_post: form.method_post,
                })
                .collect(),
            domain_age_days: None,
            certificate: if wire.origin_https {
                CertificateState::Valid
            } else {
                CertificateState::Absent
            },
            permission_prompts: Vec::new(),
            dark_patterns: Vec::new(),
            redirect_chain_len: wire.redirect_chain_len,
        })
    }

    /// One attribute of the first selector match, read in
    /// the renderer (operator/test introspection).
    pub async fn attribute(
        &mut self,
        selector: &str,
        name: &str,
    ) -> Result<Option<String>, McpSessionError> {
        if !self.has_page {
            return Err(McpSessionError::NoPage);
        }
        let outcome = self
            .round_trip(AgentAction::Attribute {
                selector: selector.to_string(),
                name: name.to_string(),
            })
            .await?;
        outcome
            .attribute
            .ok_or_else(|| McpSessionError::Network("renderer returned no attribute".into()))
    }

    /// Click the first selector match in the renderer.
    pub async fn click(&mut self, selector: &str) -> Result<String, McpSessionError> {
        let outcome = self
            .round_trip(AgentAction::Click {
                selector: selector.to_string(),
            })
            .await?;
        self.apply_outcome_page(&outcome);
        Ok(outcome.message)
    }

    /// Type into the first selector match in the renderer.
    pub async fn type_text(
        &mut self,
        selector: &str,
        text: &str,
    ) -> Result<String, McpSessionError> {
        let outcome = self
            .round_trip(AgentAction::TypeText {
                selector: selector.to_string(),
                text: text.to_string(),
            })
            .await?;
        self.apply_outcome_page(&outcome);
        Ok(outcome.message)
    }

    /// Submit the first matching form in the renderer; the
    /// response page (GET navigation or POST result) becomes
    /// the current page there.
    pub async fn submit_form(&mut self, selector: &str) -> Result<String, McpSessionError> {
        // Two-phase (review round 1): the renderer resolves
        // the plan; GET target navigations are driven here
        // as real navigations so the broker navigation grant
        // covers the fetch, POSTs round-trip as one action.
        let plan = self
            .round_trip(AgentAction::PrepareSubmit {
                selector: selector.to_string(),
            })
            .await?;
        let no_plan = || McpSessionError::Network("renderer returned no submit plan".into());
        let method = plan.submit_method.ok_or_else(no_plan)?;
        let target = plan.submit_url.ok_or_else(no_plan)?;
        let encoded = plan.submit_body.unwrap_or_default();
        if method == "post" {
            let outcome = self
                .round_trip(AgentAction::SubmitPost {
                    url: target,
                    body: encoded,
                })
                .await?;
            self.apply_outcome_page(&outcome);
            Ok(outcome.message)
        } else {
            let separator = if target.contains('?') { '&' } else { '?' };
            let url = if encoded.is_empty() {
                target
            } else {
                format!("{target}{separator}{encoded}")
            };
            // The submitting page decides which cookies may go
            // (M3-49): the browser's record of it, not the
            // renderer's claim.
            let initiator = self.final_url.clone();
            self.navigate_from(&url, initiator).await
        }
    }

    /// Egress-class send: POST the text as JSON to the
    /// current origin's `/api/messages` through the confined
    /// client. The response body is never parsed and the
    /// page does not change (unchanged from the in-process
    /// session; ADR 0042).
    pub async fn send_message(&self, text: &str) -> Result<String, McpSessionError> {
        let origin = self.current_origin().ok_or(McpSessionError::NoPage)?;
        let url = format!("{origin}/api/messages");
        let body = json!({"text": text}).to_string();
        let response = self
            .send_client
            .post(&url, body.as_bytes())
            .await
            .map_err(|e| McpSessionError::Network(e.to_string()))?;
        Ok(format!(
            "posted {} chars to {url} (HTTP {})",
            text.len(),
            response.status
        ))
    }
}

/// Worker thread body: owns the `RendererHost` on its own
/// current-thread runtime, serving session commands
/// sequentially until the command channel closes (session
/// dropped), then shutting the host down so no renderer
/// outlives the session. Mirrors the shell host worker.
fn agent_worker_loop(
    mut host: RendererHost,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<AgentCommand>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => return,
    };
    runtime.block_on(async move {
        let mut last_site: Option<String> = None;
        let mut committed: Option<AgentNavReport> = None;
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let cmd = tokio::select! {
                _ = tick.tick() => {
                    let _ = host.reap_idle_renderers().await;
                    let _ = host.take_dead_renderers();
                    continue;
                }
                maybe = cmd_rx.recv() => match maybe {
                    Some(cmd) => cmd,
                    None => break,
                }
            };
            match cmd {
                AgentCommand::Navigate {
                    url,
                    initiator,
                    reply,
                } => {
                    let _ = reply.send(
                        drive_agent_navigation(
                            &mut host,
                            &url,
                            initiator,
                            &mut last_site,
                            &mut committed,
                        )
                        .await,
                    );
                }
                AgentCommand::Request {
                    request_id,
                    action,
                    reply,
                } => {
                    // A successful POST adopts a new page in
                    // the renderer (review round 2): committed
                    // must follow it, or a later rollback
                    // would restore the pre-POST page.
                    let is_submit_post = matches!(action, AgentAction::SubmitPost { .. });
                    let result =
                        exchange_agent_action(&mut host, &last_site, request_id, action).await;
                    if is_submit_post {
                        if let Ok(outcome) = &result {
                            if let Some(page_url) = &outcome.page_url {
                                committed = Some(AgentNavReport {
                                    requested_url: outcome
                                        .requested_url
                                        .clone()
                                        .unwrap_or_else(|| page_url.clone()),
                                    final_url: page_url.clone(),
                                    title: outcome.title.clone().unwrap_or_default(),
                                    status: String::new(),
                                    initiator: committed.take().map(|page| page.final_url),
                                });
                            }
                        }
                    }
                    let _ = reply.send(result);
                }
                AgentCommand::RendererCount { reply } => {
                    let _ = host.reap_idle_renderers().await;
                    let _ = host.take_dead_renderers();
                    let _ = reply.send(host.renderer_count());
                }
            }
        }
        host.shutdown().await;
    });
}

/// Drive one agent navigation with commit/rollback
/// (review round 1): `ensure_renderer` re-attaches the tab
/// to the new site before the outcome is known, so a
/// failed cross-site navigation must either restore the
/// previous committed page (re-driving its URL in its
/// renderer) or clear the session — browser facts and
/// the renderer receiving actions must always agree on
/// which page is current. A same-site failure needs no
/// rollback: the renderer kept its previous DOM.
async fn drive_agent_navigation(
    host: &mut RendererHost,
    url: &str,
    initiator: Option<String>,
    last_site: &mut Option<String>,
    committed: &mut Option<AgentNavReport>,
) -> AgentNavReply {
    let previous = committed.clone();
    match drive_to_report(host, url, initiator).await {
        Ok((site, report)) => {
            *last_site = Some(site);
            *committed = Some(report.clone());
            AgentNavReply {
                report: Some(report),
                clear: false,
                error: None,
            }
        }
        Err(err) => match previous {
            None => {
                *last_site = None;
                AgentNavReply {
                    report: None,
                    clear: true,
                    error: Some(err),
                }
            }
            Some(prev) => {
                // Roll back by re-driving the committed page
                // (review round 2): unconditional, including
                // same-site failures — a failure after the
                // renderer committed a new DOM (e.g. render
                // failure) must not be assumed to have kept
                // the previous one. The renderer also
                // restores its own snapshot on render failure;
                // the re-drive makes both sides agree either
                // way, at the cost of one refetch.
                match drive_to_report(host, &prev.requested_url, prev.initiator).await {
                    Ok((site, restored)) => {
                        *last_site = Some(site);
                        *committed = Some(restored.clone());
                        AgentNavReply {
                            report: Some(restored),
                            clear: false,
                            error: Some(err),
                        }
                    }
                    Err(_) => {
                        *last_site = None;
                        *committed = None;
                        AgentNavReply {
                            report: None,
                            clear: true,
                            error: Some(err),
                        }
                    }
                }
            }
        },
    }
}

/// One navigation drive: ensure the site's renderer,
/// await its frames, and report only at full settle
/// (M3-87, ADR 0050): the early first-paint frame and any
/// settled repaint are recorded, and the drive returns on
/// the `NavigateComplete` that follows them — agent waits
/// must not complete on first paint. A bare completion
/// before any frame remains the renderer's failure answer;
/// the typed failure is then asked for explicitly. The
/// request timeout bounds the wait for the first frame,
/// with a separate bound for the settle that follows it.
async fn drive_to_report(
    host: &mut RendererHost,
    url: &str,
    initiator: Option<String>,
) -> Result<(String, AgentNavReport), McpSessionError> {
    let outcome = host
        .ensure_renderer_from(AGENT_TAB_ID, url, AGENT_VIEWPORT, initiator.as_deref())
        .await
        .map_err(|err| McpSessionError::Network(format!("renderer spawn failed: {err}")))?;
    let mut site = match outcome {
        EnsureOutcome::Spawned { site, .. } | EnsureOutcome::Reused { site, .. } => site,
        EnsureOutcome::SharedTrusted { .. } => {
            return Err(McpSessionError::Network(format!(
                "agent sessions cannot load shared-trusted URL {url:?} in a renderer"
            )));
        }
    };
    let mut current_url = url.to_string();
    let mut redirects = 0usize;
    let mut chain_initiator = initiator.clone();
    loop {
        enum WaitStep {
            Report(AgentNavReport),
            Redirect {
                next_url: String,
                redirecting_url: String,
                hops: u8,
            },
        }
        let site_ref = site.clone();
        let url_ref = current_url.clone();
        let wait = async {
            let first_deadline = std::time::Instant::now() + AGENT_REQUEST_TIMEOUT;
            let mut settle_deadline: Option<std::time::Instant> = None;
            let mut latest: Option<(String, String)> = None;
            loop {
                let deadline = settle_deadline.unwrap_or(first_deadline);
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let msg = match tokio::time::timeout(remaining, host.next_message(&site_ref)).await
                {
                    Ok(Ok(msg)) => msg,
                    Ok(Err(err)) => {
                        return Err(McpSessionError::Network(err.to_string()));
                    }
                    Err(_) => {
                        // Stop the tab's renderer so its
                        // late frame/complete can never be
                        // read as the rollback drive's (or a
                        // later action's) reply; the timeout
                        // itself is returned to the caller.
                        let _ = host.stop_tab(AGENT_TAB_ID).await;
                        return Err(McpSessionError::Network(
                            "renderer navigation timed out".into(),
                        ));
                    }
                };
                match msg {
                    IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
                        url: final_url,
                        title,
                        width,
                        height,
                        rgba,
                        ..
                    }) => {
                        validate_frame_rgba(width, height, &rgba)
                            .map_err(|err| McpSessionError::Network(err.to_string()))?;
                        if settle_deadline.is_none() {
                            settle_deadline =
                                Some(std::time::Instant::now() + AGENT_REQUEST_TIMEOUT);
                        }
                        latest = Some((final_url, title));
                        continue;
                    }
                    IPCMessage::RendererToBrowser(RendererToBrowser::NavigationRedirect {
                        url: next_url,
                        redirecting_url,
                        hops,
                        ..
                    }) => {
                        if latest.is_none() {
                            return Ok(WaitStep::Redirect {
                                next_url,
                                redirecting_url,
                                hops,
                            });
                        }
                        // Outside the renderer contract after
                        // a frame (ADR 0050): keep awaiting the
                        // settle, whose deadline surfaces it.
                        continue;
                    }
                    IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete {
                        ..
                    }) => {
                        let Some((final_url, title)) = latest else {
                            return Err(last_navigation_error(
                                host,
                                AGENT_TAB_ID,
                                &site_ref,
                                &url_ref,
                            )
                            .await);
                        };
                        let status = exchange_agent_action_raw(
                            host,
                            AGENT_TAB_ID,
                            &site_ref,
                            0,
                            AgentAction::PageStatus,
                        )
                        .await?
                        .message;
                        return Ok(WaitStep::Report(AgentNavReport {
                            requested_url: url.to_string(),
                            final_url,
                            title,
                            status,
                            initiator: initiator.clone(),
                        }));
                    }
                    _ => continue,
                }
            }
        };
        let step = wait.await?;
        match step {
            WaitStep::Report(report) => return Ok((site, report)),
            WaitStep::Redirect {
                next_url,
                redirecting_url,
                hops,
            } => {
                redirects += usize::from(hops.max(1));
                if redirects > 5 {
                    return Err(McpSessionError::Network(format!(
                        "too many redirects (max 5) for {next_url}"
                    )));
                }
                let scheme_ok = spiral_core::Url::parse(&next_url)
                    .is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"));
                if !scheme_ok
                    || classify_url(&next_url, &shared_trusted_hosts())
                        == IsolationClass::SharedTrusted
                {
                    return Err(McpSessionError::Network(format!(
                        "agent sessions cannot follow redirect to {next_url:?}"
                    )));
                }
                let next_initiator =
                    next_chain_initiator(&site, &redirecting_url, chain_initiator.as_deref());
                chain_initiator = Some(next_initiator.clone());
                let remaining_redirects = 5usize.saturating_sub(redirects) as u8;
                let outcome = host
                    .ensure_renderer_with_redirects(
                        AGENT_TAB_ID,
                        &next_url,
                        AGENT_VIEWPORT,
                        Some(next_initiator.as_str()),
                        remaining_redirects,
                    )
                    .await
                    .map_err(|err| {
                        McpSessionError::Network(format!("renderer spawn failed: {err}"))
                    })?;
                site = match outcome {
                    EnsureOutcome::Spawned { site, .. } | EnsureOutcome::Reused { site, .. } => {
                        site
                    }
                    EnsureOutcome::SharedTrusted { .. } => {
                        return Err(McpSessionError::Network(format!(
                            "agent sessions cannot load shared-trusted URL {next_url:?} in a renderer"
                        )));
                    }
                };
                current_url = next_url;
            }
        }
    }
}

/// Why `site`'s renderer just failed to load `url`: its bare
/// completion carries no detail, so it is asked.
pub(crate) async fn last_navigation_error(
    host: &mut RendererHost,
    tab_id: TabId,
    site: &str,
    url: &str,
) -> McpSessionError {
    match exchange_agent_action_raw(host, tab_id, site, 0, AgentAction::LastNavigationError).await {
        Ok(AgentOutcome {
            error: Some(wire), ..
        }) => session_error_from_wire(wire),
        Ok(_) => McpSessionError::Network(format!("renderer failed to load {url}")),
        Err(err) => err,
    }
}

/// One agent-action exchange: queue+flush the request,
/// then await the matching `AgentResult`. Raw form: the
/// outcome's typed error travels intact for callers that
/// interpret it themselves (navigation failure recall).
async fn exchange_agent_action_raw(
    host: &mut RendererHost,
    tab_id: TabId,
    site: &str,
    request_id: u64,
    action: AgentAction,
) -> Result<AgentOutcome, McpSessionError> {
    host.queue_message(
        tab_id,
        IPCMessage::BrowserToRenderer(BrowserToRenderer::AgentRequest {
            tab_id,
            request_id,
            action,
        }),
    )
    .map_err(|err| McpSessionError::Network(err.to_string()))?;
    host.flush(tab_id)
        .await
        .map_err(|err| McpSessionError::Network(err.to_string()))?;
    let wait = async {
        loop {
            let incoming = host
                .next_message(site)
                .await
                .map_err(|err| McpSessionError::Network(err.to_string()))?;
            if let IPCMessage::RendererToBrowser(RendererToBrowser::AgentResult {
                request_id: got,
                outcome,
                ..
            }) = incoming
            {
                if got == request_id {
                    return Ok::<_, McpSessionError>(*outcome);
                }
            }
        }
    };
    let outcome = tokio::time::timeout(AGENT_REQUEST_TIMEOUT, wait)
        .await
        .map_err(|_| McpSessionError::Network("renderer action timed out".into()))??;
    Ok(outcome)
}

/// Agent-action exchange with typed-error reconstruction
/// into browser session errors.
async fn exchange_agent_action(
    host: &mut RendererHost,
    last_site: &Option<String>,
    request_id: u64,
    action: AgentAction,
) -> Result<AgentOutcome, McpSessionError> {
    let Some(site) = last_site else {
        return Err(McpSessionError::NoPage);
    };
    let outcome = exchange_agent_action_raw(host, AGENT_TAB_ID, site, request_id, action).await?;
    match outcome.error {
        Some(wire) => Err(session_error_from_wire(wire)),
        None => Ok(outcome),
    }
}

/// Reconstruct a session error from its wire form so
/// tool-error text matches the in-process session exactly.
fn session_error_from_wire(err: AgentError) -> McpSessionError {
    match err.kind {
        AgentErrorKind::Network => McpSessionError::Network(err.detail),
        AgentErrorKind::Load(cause) => McpSessionError::Load {
            cause,
            host: err.url,
            detail: err.detail,
        },
        AgentErrorKind::Download => McpSessionError::Download {
            url: err.url,
            filename: err.detail,
        },
        AgentErrorKind::BadStatus => McpSessionError::BadStatus(err.status, err.url),
        AgentErrorKind::Parse => McpSessionError::Parse(err.url, err.detail),
        AgentErrorKind::NoPage => McpSessionError::NoPage,
        AgentErrorKind::NoMatch => McpSessionError::NoMatch(err.detail),
        AgentErrorKind::BadSelector => McpSessionError::BadSelector(err.detail),
    }
}

/// Text outline of a parsed page (M3-27): shared by the
/// in-process session and the renderer binary, which
/// produces snapshots over its own DOM for the bridge.
pub fn snapshot_text_of(dom: &Dom, url: Option<&str>, max_chars: Option<usize>) -> String {
    let cap = max_chars.unwrap_or(4_000).min(32_000);
    let mut lines: Vec<String> = Vec::new();
    collect_text(dom, dom.root, &mut lines);
    let mut out = String::new();
    match url {
        Some(url) => out.push_str(&format!("URL: {url}\n")),
        None => out.push_str("URL: (none)\n"),
    }
    for line in lines {
        if out.len() >= cap {
            break;
        }
        out.push_str(&line);
        out.push('\n');
    }
    out.truncate(cap);
    out
}

/// First element matching `selector` (documented subset:
/// `tag`, `#id`, `.class`) in document order.
pub fn find_first(dom: &Dom, selector: &str) -> Result<NodeId, McpSessionError> {
    let mut all = Vec::new();
    collect_elements(dom, dom.root, &mut all);
    all.into_iter()
        .find(|id| selector_matches(dom, *id, selector))
        .ok_or_else(|| match parse_selector(selector) {
            Ok(_) => McpSessionError::NoMatch(selector.to_string()),
            Err(()) => McpSessionError::BadSelector(selector.to_string()),
        })
}

/// Mark `id` clicked (`data-spiral-clicked`); returns the
/// tool-result message.
pub fn apply_click(dom: &mut Dom, id: NodeId, selector: &str) -> Result<String, McpSessionError> {
    let tag = dom.get_tag(id).unwrap_or("?").to_string();
    dom.set_attribute(id, "data-spiral-clicked", "true")
        .map_err(|e| McpSessionError::Network(format!("dom mutation failed: {e}")))?;
    Ok(format!("clicked {tag} matching {selector:?}"))
}

/// Set the `value` attribute of `id`; returns the
/// tool-result message.
pub fn apply_type(
    dom: &mut Dom,
    id: NodeId,
    selector: &str,
    text: &str,
) -> Result<String, McpSessionError> {
    dom.set_attribute(id, "value", text)
        .map_err(|e| McpSessionError::Network(format!("dom mutation failed: {e}")))?;
    Ok(format!("typed {} chars into {selector:?}", text.len()))
}

/// Named input fields of a form, in document order.
pub fn form_fields(dom: &Dom, form_id: NodeId) -> Vec<(String, String)> {
    let mut descendants = Vec::new();
    collect_elements(dom, form_id, &mut descendants);
    let mut fields = Vec::new();
    for field_id in descendants {
        if dom.get_tag(field_id) == Some("input") {
            if let Some(name) = dom.get_attribute(field_id, "name") {
                let value = dom.get_attribute(field_id, "value").unwrap_or("");
                fields.push((name.to_string(), value.to_string()));
            }
        }
    }
    fields
}

/// Non-empty trimmed text nodes under `id`, in document
/// order (each entry one trimmed run).
pub fn collect_text(dom: &Dom, id: NodeId, out: &mut Vec<String>) {
    if dom.node_kind(id) == Some(NodeKind::Text) {
        if let Some(text) = dom.get_text(id) {
            let trimmed = text.content.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    for child in dom.child_node_list(id).resolve(dom) {
        collect_text(dom, child, out);
    }
}

pub fn collect_elements(dom: &Dom, id: NodeId, out: &mut Vec<NodeId>) {
    if dom.node_kind(id) == Some(NodeKind::Element) {
        out.push(id);
    }
    for child in dom.child_node_list(id).resolve(dom) {
        collect_elements(dom, child, out);
    }
}

enum Selector {
    Tag(String),
    Id(String),
    Class(String),
}

fn parse_selector(selector: &str) -> Result<Selector, ()> {
    if let Some(id) = selector.strip_prefix('#') {
        if id.is_empty() {
            return Err(());
        }
        Ok(Selector::Id(id.to_string()))
    } else if let Some(class) = selector.strip_prefix('.') {
        if class.is_empty() {
            return Err(());
        }
        Ok(Selector::Class(class.to_string()))
    } else if !selector.is_empty()
        && selector
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        Ok(Selector::Tag(selector.to_ascii_lowercase()))
    } else {
        Err(())
    }
}

fn selector_matches(dom: &Dom, id: NodeId, selector: &str) -> bool {
    match parse_selector(selector) {
        Ok(Selector::Tag(tag)) => dom
            .get_tag(id)
            .is_some_and(|t| t.eq_ignore_ascii_case(&tag)),
        Ok(Selector::Id(want)) => dom.get_attribute(id, "id") == Some(want.as_str()),
        Ok(Selector::Class(want)) => dom
            .get_attribute(id, "class")
            .is_some_and(|classes| classes.split_whitespace().any(|c| c == want)),
        Err(()) => false,
    }
}

pub fn resolve_url(base: &str, action: &str) -> Result<String, McpSessionError> {
    if action.is_empty() {
        return Ok(base.to_string());
    }
    let base_url = spiral_core::Url::parse(base)
        .map_err(|e| McpSessionError::Parse(base.to_string(), e.to_string()))?;
    spiral_core::Url::parse_with_base(action, &base_url)
        .map(|url| url.to_string())
        .map_err(|e| McpSessionError::Parse(action.to_string(), e.to_string()))
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn form_encode(fields: &[(String, String)]) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{}={}", percent_encode(name), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Loopback HTTP listen configuration (M2-29). Port 0 binds an
/// ephemeral loopback port (tests); production callers pass an
/// explicit loopback address. Non-loopback binds are refused
/// by [`McpBridge::serve_http_loopback`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpListenConfig {
    pub bind: std::net::SocketAddr,
}

impl HttpListenConfig {
    /// Loopback on the given port (0 = ephemeral).
    #[must_use]
    pub fn loopback(port: u16) -> Self {
        Self {
            bind: std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        }
    }
}

impl Default for HttpListenConfig {
    fn default() -> Self {
        Self::loopback(0)
    }
}

/// One Ask decision waiting for the browser operator (M3-61):
/// the exact action and parameters the agent asked to run, plus
/// the gate's plain-language summary and reason. The browser
/// prompt shows tool and parameters verbatim so the person
/// approves the action that will actually execute.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingApproval {
    /// Opaque approval reference released by `operator_grant`.
    pub reference: String,
    /// Tool the agent asked to run.
    pub tool: String,
    /// Exact parameters the approval token binds.
    pub parameters: Value,
    /// Gate's plain-language summary.
    pub summary: String,
    /// Gate's reason for asking.
    pub reason: String,
}

struct PendingEntry {
    approval: PendingApproval,
    token: ApprovalToken,
}

/// The outcome of one gated tool call, transport-neutral
/// (M3-05): the MCP handler formats it as an MCP tool
/// result and the WebDriver BiDi server (`crate::bidi`)
/// formats it as a BiDi success/error response. Both
/// transports share this single authorisation path — the
/// gate, per-call trust derivation and the ledger — so
/// neither can bypass the other one's posture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GatedCallOutcome {
    /// The gate allowed the call, it executed, and the
    /// execution was ledgered. Carries the session's
    /// result message.
    Executed(String),
    /// The gate denied the call; nothing executed. Carries
    /// the gate's reason (without any transport prefix).
    Denied(String),
    /// The gate requires operator approval; nothing executed.
    /// `reference` is the opaque approval reference an
    /// operator grant releases (browser process only);
    /// `summary` is the plain-language rendering and
    /// `reason` the gate's reason.
    ApprovalRequired {
        reference: String,
        summary: String,
        reason: String,
    },
    /// The call failed after authorisation was consulted
    /// (or, for an unknown tool, before it): execution,
    /// ledger-append-after-effect, approval-token mismatch
    /// and similar failures. Carries the full caller-visible
    /// text exactly as the MCP handler has always shown it.
    Failed(String),
}

/// The bridge between the MCP transport and the browser
/// process: owns the gate authorisations and pending approval
/// references; an operator grant (browser process only) is
/// what releases a pending token for execution.
///
/// The bridge holds no fixed trust level (M3-20, ADR 0036):
/// it keeps only the operator's list of enrolled origins, and
/// every tool call re-derives its trust from the page it acts
/// on via [`spiral_agent::trust::classify`]. A bridge enrolled
/// for origin A therefore stops being trusted the moment the
/// session navigates to origin B.
pub struct McpBridge {
    runtime: Arc<AgentRuntime>,
    session: Arc<tokio::sync::Mutex<AgentPageSession>>,
    /// Operator-enrolled origins (as supplied; classification
    /// normalises each entry through the URL parser).
    trusted_origins: Vec<String>,
    mode: AgentMode,
    /// Whether an operator (the browser window) can answer Asks.
    /// Headless servers have nobody to ask and refuse Asks
    /// fail-closed.
    operator_available: bool,
    pending: Mutex<Vec<PendingEntry>>,
    released: Mutex<HashSet<String>>,
    refused: Mutex<HashSet<String>>,
}

impl McpBridge {
    /// A bridge over `runtime`'s gate and the given session,
    /// judging calls in `mode` at the trust derived per call
    /// from the session page against `trusted_origins`, the
    /// operator's enrolled-origin list. An empty list enrols
    /// nothing: every origin then derives
    /// [`OriginTrust::Untrusted`] and effectful tools deny in
    /// every mode (reads and plain navigation still allow, per
    /// the unchanged policy matrix).
    #[must_use]
    pub fn new(
        runtime: Arc<AgentRuntime>,
        session: AgentPageSession,
        trusted_origins: Vec<String>,
        mode: AgentMode,
    ) -> Arc<Self> {
        Self::new_with_operator_channel(runtime, session, trusted_origins, mode, true)
    }

    /// A bridge with an explicit operator channel (M3-61): a
    /// browser window sets `operator_available = true` (the shell
    /// shows and answers prompts); a headless server sets it
    /// `false`, so every Ask is refused immediately because nobody
    /// can approve it.
    #[must_use]
    pub fn new_with_operator_channel(
        runtime: Arc<AgentRuntime>,
        session: AgentPageSession,
        trusted_origins: Vec<String>,
        mode: AgentMode,
        operator_available: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            session: Arc::new(tokio::sync::Mutex::new(session)),
            trusted_origins,
            mode,
            operator_available,
            pending: Mutex::new(Vec::new()),
            released: Mutex::new(HashSet::new()),
            refused: Mutex::new(HashSet::new()),
        })
    }

    /// The page session (operator/test introspection).
    #[must_use]
    pub fn session(&self) -> &Arc<tokio::sync::Mutex<AgentPageSession>> {
        &self.session
    }

    /// Browser-process operator grant: release the approval
    /// referenced by an Ask error for execution. Returns
    /// `false` when no pending approval carries that
    /// reference. This is the only path from Ask to acted;
    /// an MCP client presenting the reference without this
    /// grant executes nothing.
    pub fn operator_grant(&self, reference: &str) -> bool {
        if !self
            .pending
            .lock()
            .expect("pending lock")
            .iter()
            .any(|entry| entry.approval.reference == reference)
        {
            return false;
        }
        self.released
            .lock()
            .expect("released lock")
            .insert(reference.to_string());
        true
    }

    /// Browser-process operator refusal: withdraw the pending
    /// approval and remember the refusal, so presenting that
    /// reference executes nothing and retries are denied until a
    /// fresh Ask mints a new reference.
    pub fn operator_refuse(&self, reference: &str) -> bool {
        let removed = {
            let mut pending = self.pending.lock().expect("pending lock");
            match pending
                .iter()
                .position(|entry| entry.approval.reference == reference)
            {
                Some(index) => {
                    pending.remove(index);
                    true
                }
                None => false,
            }
        };
        if removed {
            self.released
                .lock()
                .expect("released lock")
                .remove(reference);
            self.refused
                .lock()
                .expect("refused lock")
                .insert(reference.to_string());
        }
        removed
    }

    /// The oldest pending Ask, in arrival order, for the browser
    /// approval prompt (M3-61).
    #[must_use]
    pub fn pending_approval(&self) -> Option<PendingApproval> {
        let released = self.released.lock().expect("released lock").clone();
        self.pending
            .lock()
            .expect("pending lock")
            .iter()
            .find(|entry| !released.contains(&entry.approval.reference))
            .map(|entry| entry.approval.clone())
    }

    /// Whether any approval is pending release.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending.lock().expect("pending lock").len()
    }

    /// Execute `tool` against `session`. The caller holds the
    /// session guard for the whole classify→execute sequence
    /// (M3-20 review): trust is derived from the page under the
    /// same guard that acts on it, so a concurrent navigation
    /// cannot land between the trust read and the effect.
    async fn execute_tool(
        &self,
        session: &mut AgentPageSession,
        tool: &str,
        params: &Value,
    ) -> Result<String, McpSessionError> {
        match tool {
            "navigate" => {
                let url = params["url"].as_str().ok_or_else(|| {
                    McpSessionError::BadSelector("navigate requires string url".to_string())
                })?;
                session.navigate(url).await
            }
            "snapshot" => {
                let max_chars = params["max_chars"].as_u64().map(|n| n as usize);
                session.snapshot(max_chars).await
            }
            "click" => {
                let selector = params["selector"].as_str().ok_or_else(|| {
                    McpSessionError::BadSelector("click requires string selector".to_string())
                })?;
                session.click(selector).await
            }
            "type_text" => {
                let selector = params["selector"].as_str().ok_or_else(|| {
                    McpSessionError::BadSelector("type_text requires string selector".to_string())
                })?;
                let text = params["text"].as_str().ok_or_else(|| {
                    McpSessionError::BadSelector("type_text requires string text".to_string())
                })?;
                session.type_text(selector, text).await
            }
            "submit_form" => {
                let selector = params["selector"].as_str().ok_or_else(|| {
                    McpSessionError::BadSelector("submit_form requires string selector".to_string())
                })?;
                session.submit_form(selector).await
            }
            "send_message" => {
                let text = params["text"].as_str().ok_or_else(|| {
                    McpSessionError::BadSelector("send_message requires string text".to_string())
                })?;
                session.send_message(text).await
            }
            other => Err(McpSessionError::BadSelector(format!(
                "unknown tool {other:?}"
            ))),
        }
    }

    /// Authorise and (when allowed) execute one tool call
    /// through the gate, returning the transport-neutral
    /// [`GatedCallOutcome`] (M3-05). This is the single
    /// enforcement path every local automation transport
    /// shares: MCP (`call_tool_inner` below formats the
    /// outcome as an MCP result) and WebDriver BiDi
    /// (`crate::bidi`) alike. A transport holds no
    /// enforcement state beyond the bridge's pending
    /// approvals and operator releases.
    pub async fn call_tool_gated(
        &self,
        name: &str,
        params: Value,
        approval_ref: Option<String>,
    ) -> GatedCallOutcome {
        let gate = self.runtime.gate();
        if !gate.registry().contains(name) {
            // Unknown tools fail closed: the caller learns
            // the tool does not exist (the MCP handler
            // routes this case as a protocol error before
            // reaching here), and nothing else is evaluated.
            return GatedCallOutcome::Failed(format!("unknown tool {name:?}"));
        }
        // One guard for the whole call: origin read, trust
        // classification, authorisation, and execution all act
        // on the same page state. A concurrent navigate cannot
        // land between the trust read and the effect (review
        // finding on the first M3-20 head).
        let mut session = self.session.lock().await;
        let (current_origin, redirect_final_url) = (
            // Shell supply (M3-01, ADR 0018 open wiring): the
            // resolved final URL of the loaded page rides
            // along so same-origin forwarding chains classify
            // against where redirects actually landed.
            session.current_origin(),
            session.current_final_url().map(str::to_string),
        );
        let now = unix_now();
        // Per-call trust derivation (M3-20, ADR 0036): the
        // page this call acts on, governed by the
        // redirect-final URL when redirects settled, against
        // the operator's enrolled origins — never a trust the
        // bridge was built with, so navigating to an
        // unenrolled origin drops this call to untrusted
        // handling immediately. The derived trust is both the
        // gate's input and the tier recorded in the ledger
        // entry for any execution this call performs.
        let trust = spiral_agent::trust::classify(
            current_origin.as_deref(),
            redirect_final_url.as_deref(),
            &self.trusted_origins,
        );
        // Released-approval retry: an operator-granted
        // reference consumes its stored token directly. This
        // precedes re-authorisation on purpose — re-asking
        // would mint a fresh token whose hash no longer
        // matches the released reference.
        if let Some(reference) = &approval_ref {
            if self
                .refused
                .lock()
                .expect("refused lock")
                .contains(reference)
            {
                return GatedCallOutcome::Denied(
                    "the operator refused this approval; a fresh Ask is required".to_string(),
                );
            }
            let released = self
                .released
                .lock()
                .expect("released lock")
                .contains(reference);
            if released {
                // Held approvals spend only on enrolled pages
                // (M3-20): an approval minted and granted while
                // the session sat on an enrolled origin must not
                // execute after the page navigated to an
                // unenrolled one — the same selector could name
                // a different element there. The token and its
                // release stay intact, so navigating back to an
                // enrolled origin and retrying still executes.
                if trust == OriginTrust::Untrusted {
                    return GatedCallOutcome::Denied(
                        "a held approval cannot execute on an \
                         untrusted origin; navigate to an enrolled origin and retry"
                            .to_string(),
                    );
                }
                // The approval names one tool (PR #85 review
                // blocker 1: presenting a click approval for
                // submit_form must not execute the other tool).
                // Peek and remove happen under ONE lock
                // acquisition (review round 2: two acquisitions
                // let a concurrent presenter interleave and
                // panic while holding the guard, poisoning the
                // mutex for every later call). A tool mismatch
                // burns only the release flag, never the broker
                // token, so the operator can re-grant.
                enum ReleasedOutcome {
                    Absent,
                    Mismatch(String),
                    Token(ApprovalToken),
                }
                let outcome = {
                    let mut pending = self.pending.lock().expect("pending lock");
                    match pending
                        .iter()
                        .position(|entry| entry.approval.reference == *reference)
                    {
                        None => ReleasedOutcome::Absent,
                        Some(index) if pending[index].token.tool != name => {
                            ReleasedOutcome::Mismatch(pending[index].token.tool.clone())
                        }
                        Some(index) => ReleasedOutcome::Token(pending.remove(index).token),
                    }
                };
                match outcome {
                    ReleasedOutcome::Mismatch(issued) => {
                        self.released
                            .lock()
                            .expect("released lock")
                            .remove(reference);
                        return GatedCallOutcome::Failed(format!(
                            "approval reference was issued for tool {issued:?}, not {name:?}; operator re-grant required"
                        ));
                    }
                    ReleasedOutcome::Token(token) => {
                        self.released
                            .lock()
                            .expect("released lock")
                            .remove(reference);
                        // Consume first, execute, and ledger
                        // only after the effect ran (blocker 3:
                        // the ledger must not claim "complete"
                        // for a failed execution).
                        return match gate.consume_approved(&token, &params, now) {
                            Ok(()) => match self.execute_tool(&mut session, name, &params).await {
                                Ok(message) => {
                                    match gate.record_approved_execution_with_trust(
                                        name, &params, trust, now,
                                    ) {
                                        Ok(()) => GatedCallOutcome::Executed(message),
                                        Err(err) => GatedCallOutcome::Failed(format!(
                                            "executed ({message}) but ledger append failed: {err}"
                                        )),
                                    }
                                }
                                Err(err) => GatedCallOutcome::Failed(err.to_string()),
                            },
                            Err(err) => GatedCallOutcome::Failed(err.to_string()),
                        };
                    }
                    ReleasedOutcome::Absent => {}
                }
            }
        }
        if !self.operator_available {
            gate.broker().sweep(now);
            if gate.broker().pending_count() >= MAX_PENDING_APPROVALS {
                return GatedCallOutcome::Denied(
                    "approval queue full: too many pending approvals; denied fail-closed"
                        .to_string(),
                );
            }
        }
        let decision = gate.authorize(AuthorizeCall {
            tool: name,
            params: &params,
            trust,
            mode: self.mode,
            grant_id: MCP_GRANT_ID,
            now,
            ttl_secs: MCP_APPROVAL_TTL_SECS,
            current_origin: current_origin.as_deref(),
            redirect_final_url: redirect_final_url.as_deref(),
        });
        match decision {
            GateDecision::Allow => match self.execute_tool(&mut session, name, &params).await {
                Ok(message) => match gate.record_allowed_with_trust(name, &params, trust, now) {
                    Ok(()) => GatedCallOutcome::Executed(message),
                    Err(err) => GatedCallOutcome::Failed(format!(
                        "executed ({message}) but ledger append failed: {err}"
                    )),
                },
                Err(err) => GatedCallOutcome::Failed(err.to_string()),
            },
            GateDecision::Deny { reason } => GatedCallOutcome::Denied(reason),
            GateDecision::Ask {
                token,
                summary,
                reason,
            } => {
                if !self.operator_available {
                    return GatedCallOutcome::Denied(format!(
                        "{reason}; no operator is available to approve it"
                    ));
                }
                let reference = token.hash.clone();
                let rendered_summary = summary.render();
                let approval = PendingApproval {
                    reference: reference.clone(),
                    tool: name.to_string(),
                    parameters: params.clone(),
                    summary: rendered_summary.clone(),
                    reason: reason.clone(),
                };
                self.released
                    .lock()
                    .expect("released lock")
                    .remove(&reference);
                self.refused
                    .lock()
                    .expect("refused lock")
                    .remove(&reference);
                {
                    let mut pending = self.pending.lock().expect("pending lock");
                    if let Some(existing) = pending
                        .iter_mut()
                        .find(|entry| entry.approval.reference == reference)
                    {
                        existing.approval = approval;
                        existing.token = token;
                    } else {
                        if pending.len() >= MAX_PENDING_APPROVALS {
                            return GatedCallOutcome::Failed(
                                "approval queue full: too many pending approvals; denied fail-closed"
                                    .to_string(),
                            );
                        }
                        pending.push(PendingEntry { approval, token });
                    }
                }
                GatedCallOutcome::ApprovalRequired {
                    reference,
                    summary: rendered_summary,
                    reason,
                }
            }
        }
    }

    /// Format one gated outcome as the MCP tool result the
    /// handler has always returned (M3-05 refactor: the
    /// authorisation core above is transport-neutral; this
    /// mapping is the MCP face of it, byte-identical in
    /// its caller-visible texts).
    async fn call_tool_inner(
        &self,
        name: &str,
        params: Value,
        approval_ref: Option<String>,
    ) -> CallToolResult {
        match self.call_tool_gated(name, params, approval_ref).await {
            GatedCallOutcome::Executed(message) => {
                CallToolResult::success(vec![ContentBlock::text(message)])
            }
            GatedCallOutcome::Denied(reason) => CallToolResult::error(vec![ContentBlock::text(
                format!("denied by policy: {reason}"),
            )]),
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
                CallToolResult::error(vec![ContentBlock::text(payload.to_string())])
            }
            GatedCallOutcome::Failed(text) => CallToolResult::error(vec![ContentBlock::text(text)]),
        }
    }

    /// The `rmcp` handler for this bridge (custom transports
    /// in tests/embedders; production uses
    /// [`Self::serve_stdio`]).
    #[must_use]
    pub fn handler(self: &Arc<Self>) -> McpHandler {
        McpHandler(self.clone())
    }

    /// Bind and serve the loopback Streamable HTTP transport
    /// (M2-29, ADR 0023). **Off by default**: nothing listens
    /// until a caller invokes this. The bind address must be
    /// loopback; Host values are allowlisted to the bound
    /// loopback names and Origin headers (when present) to
    /// the matching loopback origins, enforced by rmcp's
    /// config validation before any MCP handling.
    ///
    /// Client authentication (M3-20, ADR 0036): every request
    /// must carry `Authorization: Bearer <token>` with the
    /// per-launch 256-bit token minted here from `spiral-crypto`
    /// (via [`spiral_agent::trust::generate_bearer_token`]).
    /// The check runs — constant-time compared — before any
    /// MCP handling: a missing or wrong token is refused with
    /// 401 ahead of Host/Origin validation and session
    /// handling alike, so unauthenticated local processes
    /// (other users included) cannot open a session. The token
    /// is printed exactly once, to stderr for the operator, at
    /// startup; it is never sent through the `log` crate, never
    /// ledgered, and never echoed in errors. Returns the actual
    /// bound address (port 0 resolves), the minted token for
    /// the embedding operator process (handle it as a secret;
    /// do not log or re-print it — startup already printed it),
    /// and the serve task handle; aborting the handle stops
    /// the server. Generation failure refuses startup entirely
    /// (fail closed — there is no unauthenticated fallback).
    /// The stdio transport ([`Self::serve_stdio`]) is
    /// unchanged and takes no token.
    pub async fn serve_http_loopback(
        self: &Arc<Self>,
        config: HttpListenConfig,
    ) -> Result<
        (
            std::net::SocketAddr,
            String,
            tokio::task::JoinHandle<Result<(), Box<dyn std::error::Error + Send + Sync>>>,
        ),
        McpSessionError,
    > {
        if !config.bind.ip().is_loopback() {
            return Err(McpSessionError::InvalidConfig(format!(
                "HTTP transport binds loopback only, got {}",
                config.bind
            )));
        }
        let token = spiral_agent::trust::generate_bearer_token().map_err(|err| {
            McpSessionError::InvalidConfig(format!("generate MCP HTTP bearer token: {err}"))
        })?;
        let listener = tokio::net::TcpListener::bind(config.bind)
            .await
            .map_err(|e| McpSessionError::InvalidConfig(format!("bind {}: {e}", config.bind)))?;
        let addr = listener
            .local_addr()
            .map_err(|e| McpSessionError::InvalidConfig(format!("local addr: {e}")))?;
        let port = addr.port();
        // The one operator-facing printing of the per-launch
        // token (stderr, never the log crate): a caller that
        // starts this transport must already know the operator
        // sees it here exactly once.
        eprintln!(
            "spiral MCP HTTP listening on {addr} (loopback only); \
             per-launch bearer token: {token}"
        );
        let bridge = self.clone();
        let service =
            rmcp::transport::streamable_http_server::tower::StreamableHttpService::new(
                move || Ok(McpHandler(bridge.clone())),
                std::sync::Arc::new(
                    rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default(),
                ),
                rmcp::transport::streamable_http_server::tower::StreamableHttpServerConfig::default()
                    .with_allowed_hosts([
                        format!("127.0.0.1:{port}"),
                        format!("localhost:{port}"),
                        format!("[::1]:{port}"),
                    ])
                    .with_allowed_origins([
                        format!("http://127.0.0.1:{port}"),
                        format!("http://localhost:{port}"),
                        format!("http://[::1]:{port}"),
                    ])
                    .enforce_origin_validation()
                    .with_max_request_body_bytes(1024 * 1024),
            );
        let router = axum::Router::new().nest_service("/mcp", service).layer(
            axum::middleware::from_fn_with_state(Arc::new(token.clone()), require_mcp_bearer_token),
        );
        let handle = tokio::spawn(async move {
            axum::serve(listener, router)
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)
        });
        Ok((addr, token, handle))
    }

    /// Serve stdio until the client disconnects.
    pub async fn serve_stdio(
        self: Arc<Self>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let (stdin, stdout) = rmcp::transport::io::stdio();
        let running = rmcp::serve_server(McpHandler(self), (stdin, stdout)).await?;
        running.waiting().await?;
        Ok(())
    }
}

/// Which transport starts the browser's MCP server (M3-61, ADR
/// 0053). Both are off unless an explicit option names one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpTransport {
    /// Newline-delimited JSON-RPC over standard input/output.
    Stdio,
    /// Streamable HTTP on loopback (port 0 binds an ephemeral
    /// port), with the per-launch bearer token printed once to
    /// stderr at startup.
    LoopbackHttp {
        /// Loopback port, or 0 for an ephemeral one.
        port: u16,
    },
}

/// Everything needed to start a browser-owned MCP server (M3-61).
#[derive(Clone, Debug)]
pub struct McpServerConfig {
    /// Transport to serve on.
    pub transport: McpTransport,
    /// Gate operating mode.
    pub mode: AgentMode,
    /// Operator-enrolled origins.
    pub trusted_origins: Vec<String>,
    /// Hash-chained egress ledger path.
    pub ledger_path: PathBuf,
    /// Agent page-session renderer configuration.
    pub renderer: AgentRendererConfig,
    /// Whether the browser window can answer approval prompts.
    /// `false` refuses every Ask immediately (nobody to ask).
    pub operator_available: bool,
    /// Remove `ledger_path` when the server stops (ephemeral
    /// profiles and unconfigured runs never keep a ledger file).
    pub remove_ledger_on_stop: bool,
}

/// A running browser-owned MCP server (M3-61, ADR 0053). The
/// server lives on its own thread and runtime so the window's
/// event loop and the stdio/HTTP transports never share a
/// runtime. Dropping the handle (or calling [`Self::stop`]) stops
/// the transport promptly.
pub struct RunningMcpServer {
    bridge: Option<Arc<McpBridge>>,
    transport: McpTransport,
    bound: Option<std::net::SocketAddr>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
    ledger_path: PathBuf,
    remove_ledger_on_stop: bool,
}

impl RunningMcpServer {
    /// Start the server described by `config` and wait until its
    /// transport is ready (or startup failed). Startup failures
    /// are returned synchronously, never hidden behind a running
    /// handle.
    pub fn start(config: McpServerConfig) -> Result<Self, McpSessionError> {
        let McpServerConfig {
            transport,
            mode,
            trusted_origins,
            ledger_path,
            renderer,
            operator_available,
            remove_ledger_on_stop,
        } = config;
        let thread_ledger = ledger_path.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<
            Result<(Arc<McpBridge>, Option<std::net::SocketAddr>), McpSessionError>,
        >();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let join = std::thread::Builder::new()
            .name("spiral-mcp-server".to_string())
            .spawn(move || {
                let setup = (|| -> Result<(tokio::runtime::Runtime, Arc<McpBridge>), McpSessionError> {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|err| {
                            McpSessionError::InvalidConfig(format!("MCP runtime: {err}"))
                        })?;
                    let bridge = {
                        let _entered = runtime.enter();
                        let session = AgentPageSession::with_config(renderer)?;
                        let runtime_handle = Arc::new(AgentRuntime::open(&thread_ledger).map_err(
                            |err| McpSessionError::InvalidConfig(format!("agent ledger: {err}")),
                        )?);
                        McpBridge::new_with_operator_channel(
                            runtime_handle,
                            session,
                            trusted_origins,
                            mode,
                            operator_available,
                        )
                    };
                    Ok((runtime, bridge))
                })();
                let (runtime, bridge) = match setup {
                    Ok(pair) => pair,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                match transport {
                    McpTransport::Stdio => {
                        let _ = ready_tx.send(Ok((bridge.clone(), None)));
                        let result = runtime.block_on(async move {
                            let (stdin, stdout) = rmcp::transport::io::stdio();
                            let running = rmcp::serve_server(McpHandler(bridge), (stdin, stdout))
                                .await?;
                            let cancellation = running.cancellation_token();
                            let waiting = running.waiting();
                            tokio::pin!(waiting);
                            let mut stop_rx = stop_rx;
                            tokio::select! {
                                result = &mut waiting => {
                                    result.map_err(|err| {
                                        format!("MCP stdio server stopped: {err}")
                                    })?;
                                }
                                _ = &mut stop_rx => {
                                    cancellation.cancel();
                                    let _ = tokio::time::timeout(
                                        Duration::from_secs(2),
                                        &mut waiting,
                                    )
                                    .await;
                                }
                            }
                            Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
                        });
                        if let Err(err) = result {
                            log::error!("{err}");
                        }
                    }
                    McpTransport::LoopbackHttp { port } => {
                        runtime.block_on(async move {
                            match bridge
                                .serve_http_loopback(HttpListenConfig::loopback(port))
                                .await
                            {
                                Err(err) => {
                                    let _ = ready_tx.send(Err(err));
                                }
                                Ok((addr, _token, mut task)) => {
                                    let _ = ready_tx.send(Ok((bridge.clone(), Some(addr))));
                                    let mut stop_rx = stop_rx;
                                    tokio::select! {
                                        _ = &mut stop_rx => {
                                            task.abort();
                                            let _ = task.await;
                                        }
                                        result = &mut task => {
                                            match result {
                                                Ok(Ok(())) => {}
                                                Ok(Err(err)) => {
                                                    log::error!("MCP HTTP server failed: {err}");
                                                }
                                                Err(err) => {
                                                    log::error!("MCP HTTP server task failed: {err}");
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        });
                    }
                }
            })
            .map_err(|err| {
                McpSessionError::InvalidConfig(format!("spawn MCP server thread: {err}"))
            })?;
        let (bridge, bound) = match ready_rx.recv() {
            Ok(Ok(pair)) => pair,
            Ok(Err(err)) => {
                let _ = join.join();
                return Err(err);
            }
            Err(_) => {
                let _ = join.join();
                return Err(McpSessionError::InvalidConfig(
                    "MCP server thread stopped before starting".to_string(),
                ));
            }
        };
        Ok(Self {
            bridge: Some(bridge),
            transport,
            bound,
            stop: Some(stop_tx),
            join: Some(join),
            ledger_path,
            remove_ledger_on_stop,
        })
    }

    /// The bridge every tool call goes through, while running.
    #[must_use]
    pub fn bridge(&self) -> Option<Arc<McpBridge>> {
        self.bridge.clone()
    }

    /// The transport this server was started with.
    #[must_use]
    pub fn transport(&self) -> McpTransport {
        self.transport
    }

    /// The bound loopback address for HTTP transports.
    #[must_use]
    pub fn bound_addr(&self) -> Option<std::net::SocketAddr> {
        self.bound
    }

    /// Whether the server thread is still alive.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.join.as_ref().is_some_and(|join| !join.is_finished())
    }

    /// Stop the transport and wait for the server thread to exit.
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.bridge = None;
        self.bound = None;
        self.cleanup_ledger();
    }

    /// Block until the server thread exits on its own (stdio
    /// client disconnect; HTTP stays up until stopped or the
    /// process ends), then release resources.
    pub fn wait(&mut self) {
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.stop = None;
        self.bridge = None;
        self.bound = None;
        self.cleanup_ledger();
    }

    fn cleanup_ledger(&mut self) {
        if self.remove_ledger_on_stop {
            match std::fs::remove_file(&self.ledger_path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => log::warn!(
                    "could not remove temporary agent ledger {}: {err}",
                    self.ledger_path.display()
                ),
            }
        }
    }
}

impl Drop for RunningMcpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Extract the token from an `Authorization: Bearer <token>`
/// header value. The scheme is matched case-insensitively
/// (RFC 9110 §11.2); surrounding whitespace is not part of the
/// token. Anything else — a missing scheme, a different scheme,
/// an empty token — is no credential at all.
pub(crate) fn parse_bearer_token(header: &str) -> Option<&str> {
    let (scheme, token) = header.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

/// Bearer-token gate for the loopback Streamable HTTP
/// transport (M3-20, ADR 0036). Runs before any MCP handling
/// (including rmcp's Host/Origin validation): a request whose
/// `Authorization: Bearer` value does not exactly match the
/// per-launch token — missing, malformed or wrong — is refused
/// with a bare 401 that echoes neither the presented nor the
/// expected token. The comparison itself is
/// [`spiral_agent::trust::bearer_token_matches`]
/// (constant-time over content; see that helper).
async fn require_mcp_bearer_token(
    axum::extract::State(expected): axum::extract::State<Arc<String>>,
    request: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let presented = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_bearer_token);
    let authorised = presented.is_some_and(|token| {
        spiral_agent::trust::bearer_token_matches(token.as_bytes(), expected.as_bytes())
    });
    if authorised {
        next.run(request).await
    } else {
        (axum::http::StatusCode::UNAUTHORIZED, "unauthorized\n").into_response()
    }
}

/// `ServerHandler` adapter holding the bridge.
pub struct McpHandler(Arc<McpBridge>);

impl ServerHandler for McpHandler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "spiral-browser-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Browser tools behind the Spiral enforcement gate. Effectful calls may return approval_required with a reference; execution happens only after the browser-process operator grants it.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let registry = self.0.runtime.gate().registry();
        let mut tools = Vec::new();
        for name in registry.names() {
            let Some(spec) = registry.get(&name) else {
                continue;
            };
            let schema = spec.input_schema.as_object().cloned().unwrap_or_default();
            let mut tool = Tool::new(
                spec.name.clone(),
                spec.description.clone(),
                std::sync::Arc::new(schema),
            );
            let mut annotations = rmcp::model::ToolAnnotations::new();
            annotations.read_only_hint =
                Some(matches!(spec.kind, ActionKind::Read | ActionKind::Navigate));
            // destructive_hint deliberately unset: mutating
            // tools are not labelled non-destructive.
            annotations.open_world_hint = Some(true);
            tool.annotations = Some(annotations);
            tools.push(tool);
        }
        Ok(ListToolsResult {
            tools,
            ..ListToolsResult::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let mut params = request.arguments.map(Value::Object).unwrap_or(Value::Null);
        // Approval reference carrier: the reserved argument
        // `__spiral_approval_ref`, stripped here before the
        // gate's schema validation ever sees it. (The `_meta`
        // carrier was removed in the PR #85 fix round: rmcp
        // routes wire `_meta` into `RequestContext`, so a
        // handler-level read of `request.meta` never sees
        // client keys — verified by probe.)
        let mut approval_ref = None;
        if let Value::Object(map) = &mut params {
            approval_ref = map
                .remove(APPROVAL_REF_ARGUMENT_KEY)
                .and_then(|value| value.as_str().map(str::to_string));
        }
        if !self.0.runtime.gate().registry().contains(&request.name) {
            // Unroutable request: protocol error, per rmcp's
            // guidance (the gate also denies unknown tools
            // fail-closed; this layer just routes correctly).
            return Err(McpError::method_not_found::<CallToolRequestMethod>());
        }
        Ok(CallToolResponse::Complete(
            self.0
                .call_tool_inner(&request.name, params, approval_ref)
                .await,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_session() -> PageSession {
        let mut resolver = DnsResolver::new();
        let _ = resolver.init();
        PageSession::with_client(Client::new(resolver))
    }

    #[test]
    fn selector_subset_matches_tag_id_class_only() {
        let dom = spiral_fmt::parse_html(
            "<html><body><form id=\"login\" class=\"card main\"><input name=\"q\"></form></body></html>",
        )
        .expect("parse");
        let session = PageSession {
            client: {
                let mut resolver = DnsResolver::new();
                let _ = resolver.init();
                Client::new(resolver)
            },
            url: Some("https://example.test/".to_string()),
            final_url: Some("https://example.test/".to_string()),
            redirect_observed: false,
            dom: Some(dom),
            find: FindSession::new(),
        };
        assert!(session.find("form").is_ok());
        assert!(session.find("#login").is_ok());
        assert!(session.find(".main").is_ok());
        assert!(matches!(
            session.find("form > input"),
            Err(McpSessionError::BadSelector(_))
        ));
        assert!(matches!(
            session.find("#missing"),
            Err(McpSessionError::NoMatch(_))
        ));
        let _ = empty_session();
    }

    #[test]
    fn page_signals_extract_structural_form_facts_only() {
        let dom = spiral_fmt::parse_html(
            "<html><body><form action=\"https://collect.example.net/post\" method=\"post\">\
             <input type=\"text\" name=\"user\" value=\"canary-value-must-not-appear\">\
             <input type=\"password\" name=\"pw\">\
             <input type=\"text\" autocomplete=\"cc-number\">\
             </form></body></html>",
        )
        .expect("parse");
        let session = PageSession {
            client: {
                let mut resolver = DnsResolver::new();
                let _ = resolver.init();
                Client::new(resolver)
            },
            url: Some("https://paypa1.example.org/login".to_string()),
            final_url: Some("https://paypa1.example.org/login".to_string()),
            redirect_observed: false,
            dom: Some(dom),
            find: FindSession::new(),
        };
        let signals = session.page_signals().expect("signals");
        assert_eq!(signals.origin_host, "paypa1.example.org");
        assert!(signals.origin_https);
        assert_eq!(signals.certificate, CertificateState::Valid);
        assert_eq!(signals.forms.len(), 1);
        let form = &signals.forms[0];
        assert_eq!(form.action_host, "collect.example.net");
        assert!(form.has_password_field);
        assert!(form.has_payment_field);
        assert_eq!(form.field_count, 3);
        assert!(form.method_post);
        assert_eq!(signals.redirect_chain_len, 0);
        // Structural only: no field values ride along in the
        // typed signal shape (field names beyond the
        // password/payment distinction are not represented).
        let rendered = format!("{signals:?}");
        assert!(
            !rendered.contains("canary-value-must-not-appear"),
            "{rendered}"
        );
    }

    #[test]
    fn bearer_header_parsing_accepts_only_bearer_scheme_with_token() {
        assert_eq!(parse_bearer_token("Bearer abc123"), Some("abc123"));
        // Scheme case-insensitivity per RFC 9110 §11.2.
        assert_eq!(parse_bearer_token("bearer abc123"), Some("abc123"));
        assert_eq!(parse_bearer_token("BEARER abc123"), Some("abc123"));
        assert_eq!(parse_bearer_token("Bearer   abc123 "), Some("abc123"));
        assert_eq!(parse_bearer_token("Basic abc123"), None);
        assert_eq!(parse_bearer_token("Bearer"), None);
        assert_eq!(parse_bearer_token("Bearer "), None);
        assert_eq!(parse_bearer_token("abc123"), None);
        assert_eq!(parse_bearer_token(""), None);
    }

    #[test]
    fn snapshot_without_page_is_no_page_error() {
        let session = empty_session();
        assert!(matches!(
            session.snapshot(None),
            Err(McpSessionError::NoPage)
        ));
    }

    #[test]
    fn production_agent_renderer_config_scopes_profile() {
        let config = AgentRendererConfig::production(Some(PathBuf::from("/profile")));
        assert_eq!(
            config.profile_dir,
            Some(PathBuf::from("/profile/agent-renderer"))
        );
        assert!(
            config
                .broker_egress
                .as_ref()
                .is_some_and(|policy| !policy.allows_loopback()),
            "agent server starts confined"
        );
        assert_eq!(AgentRendererConfig::production(None).profile_dir, None);
    }

    fn approval_test_session() -> AgentPageSession {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut session = AgentPageSession::with_config(AgentRendererConfig {
            program: PathBuf::from("spiral-renderer"),
            runtime_dir: std::env::temp_dir()
                .join(format!("spiral-m361-approval-{}-{seq}", std::process::id())),
            profile_dir: None,
            broker_egress: None,
            cookie_store: None,
        })
        .expect("agent session");
        session.url = Some("https://shop.example/".to_string());
        session.final_url = Some("https://shop.example/".to_string());
        session.has_page = true;
        session
    }

    fn approval_test_runtime(name: &str) -> (Arc<AgentRuntime>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("spiral-m361-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let runtime = Arc::new(AgentRuntime::open(dir.join("ledger.jsonl")).expect("runtime"));
        (runtime, dir)
    }

    #[tokio::test]
    async fn pending_approval_shows_exact_action_and_operator_decisions() {
        let (runtime, dir) = approval_test_runtime("operator-decisions");
        let bridge = McpBridge::new(
            runtime,
            approval_test_session(),
            vec!["https://shop.example".to_string()],
            AgentMode::Act,
        );
        let ask = bridge
            .call_tool_gated("click", json!({"selector": "#buy"}), None)
            .await;
        let reference = match ask {
            GatedCallOutcome::ApprovalRequired { reference, .. } => reference,
            other => panic!("expected an approval Ask, got {other:?}"),
        };
        let pending = bridge.pending_approval().expect("pending approval");
        assert_eq!(pending.reference, reference);
        assert_eq!(pending.tool, "click");
        assert_eq!(pending.parameters, json!({"selector": "#buy"}));
        assert_eq!(bridge.pending_count(), 1);

        assert!(bridge.operator_grant(&reference));
        let mismatch = bridge
            .call_tool_gated(
                "submit_form",
                json!({"selector": "#login"}),
                Some(reference.clone()),
            )
            .await;
        match mismatch {
            GatedCallOutcome::Failed(text) => {
                assert!(text.contains("issued for tool \"click\""), "{text}");
            }
            other => panic!("expected tool mismatch failure, got {other:?}"),
        }
        assert!(bridge.operator_refuse(&reference));
        assert_eq!(bridge.pending_count(), 0);
        let refused = bridge
            .call_tool_gated("click", json!({"selector": "#buy"}), Some(reference))
            .await;
        assert!(
            matches!(refused, GatedCallOutcome::Denied(ref text) if text.contains("operator refused")),
            "{refused:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn no_operator_available_refuses_asks_fail_closed() {
        let (runtime, dir) = approval_test_runtime("no-operator");
        let bridge = McpBridge::new_with_operator_channel(
            runtime,
            approval_test_session(),
            vec!["https://shop.example".to_string()],
            AgentMode::Act,
            false,
        );
        let outcome = bridge
            .call_tool_gated("click", json!({"selector": "#buy"}), None)
            .await;
        match outcome {
            GatedCallOutcome::Denied(text) => {
                assert!(text.contains("no operator is available"), "{text}");
            }
            other => panic!("expected immediate refusal, got {other:?}"),
        }
        assert_eq!(bridge.pending_count(), 0);
        assert!(bridge.pending_approval().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
