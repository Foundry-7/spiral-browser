//! `spiral-renderer` — the per-site renderer process binary.
//!
//! Spawned by `spiral_browser::RendererHost` (one process per
//! site, ADR 0008 hybrid isolation) with:
//!
//! ```text
//! spiral-renderer --socket <endpoint> --tab <id> --width <w> --height <h>
//!                 --broker <endpoint> --broker-token <hex> [--profile-dir <dir>]
//! ```
//!
//! (`<endpoint>` is a Unix socket path on Unix, a
//! `\\.\pipe\…` name on Windows.)
//!
//! This process never resolves or dials (M3-34, ADR 0039): after
//! the handshake it connects the socket broker channel, presents
//! its token, and every client dial goes through
//! `spiral_browser::broker::BrokeredConnector` — the browser
//! resolves, applies policy, connects, and hands the connected
//! socket over; TLS and HTTP run here as before.
//!
//! It connects to the browser's IPC endpoint, sends the `Hello`
//! handshake, announces readiness, and then serves messages.
//! `Navigate` runs the real fetch → filter → parse → layout →
//! paint → rasterise pipeline in this process (M3-19): the
//! fetch runs under the M2-11 security-policy suite (M3-22) —
//! a navigation `SecurityContext` installed before the fetch
//! (HSTS upgrades from the per-profile persisted store apply
//! per hop), then a document context built from the response
//! security headers plus `<meta>`-delivered policies installed
//! for subsequent fetches through this client. Classic
//! `<script>` elements then run in this process (M3-24):
//! parser scripts in document order (inline, and
//! same-origin external fetched through the same client)
//! execute in Vortex against the live DOM under the
//! document CSP, followed by `DOMContentLoaded`/`load`
//! dispatch and a bounded timer pump — all before
//! layout/paint, so script mutations are what the shell
//! presents. The finished
//! RGBA pixels go back as an early `RendererToBrowser::Frame`
//! after first paint, a settled `Frame` once the page's images
//! have loaded (when any decoded), and finally
//! `NavigateComplete` carrying the final URL and document
//! title (M3-87, ADR 0050). `Reload` re-runs the tab's current URL. Find runs
//! over IPC against the parsed DOM held here. A failed fetch
//! or render, and a response that is a file, is answered with a
//! bare `NavigateComplete` (no frame); the browser then asks why
//! and draws its own page (M3-59). Channel closure (browser exited or
//! closed the tab) ends the process with success.

#[cfg(any(unix, windows))]
use std::collections::HashMap;
use std::process::ExitCode;

#[cfg(any(unix, windows))]
use spiral_browser::broker::{BrokerClient, BrokerOnlyResolver, BrokeredConnector};
#[cfg(any(unix, windows))]
use spiral_browser::mcp::{
    apply_click, apply_type, find_first, form_encode, form_fields, page_signals_for, resolve_url,
    snapshot_text_of, status_note, McpSessionError,
};
#[cfg(any(unix, windows))]
use spiral_browser::slice::{document_from_response, read_document};
#[cfg(any(unix, windows))]
use spiral_browser::FindSession;
#[cfg(any(unix, windows))]
use spiral_core::{
    validate_frame_rgba, AgentAction, AgentError, AgentErrorKind, AgentFormSignal, AgentOutcome,
    AgentPageSignals, BrowserToRenderer, FieldKey, HelloMessage, IPCMessage, RendererToBrowser,
    TabId, Url, WindowSubmitPlan,
};
#[cfg(windows)]
use spiral_ipc::pipe::PipeTransport;
#[cfg(unix)]
use spiral_ipc::unix::UnixTransport;
#[cfg(any(unix, windows))]
use spiral_ipc::IpcTransport;
#[cfg(any(unix, windows))]
use spiral_network::merge_hsts_snapshots;
#[cfg(any(unix, windows))]
use spiral_network::policy::{csp_allows_eval, sri_matches, CspFetchKind};
use spiral_network::policy::{
    decode_hsts_snapshot, encode_hsts_snapshot, HstsSnapshotEntry, HstsStore,
};
#[cfg(any(unix, windows))]
use spiral_network::{
    document_security_context, navigation_security_context, Client, ResponseSecurityHeaders,
    SecurityContext, WebSocketMessage, WebSocketReader, WebSocketWriter,
};
#[cfg(any(unix, windows))]
use spiral_socket_handoff::HandoffChannel;
#[cfg(any(unix, windows))]
use spiral_vortex::builtins::fetch::{
    new_page_network_queue, FetchResponseData, PageNetworkQueue, PendingFetch, WebSocketEvent,
    WsData, WsOp,
};
#[cfg(any(unix, windows))]
use spiral_vortex::dom_bindings::{
    dispatch_page_event, dispatch_page_event_with_current_target, new_listener_registry, PageDom,
};
#[cfg(any(unix, windows))]
use spiral_vortex::{JsValue, Vortex};
#[cfg(any(unix, windows))]
use std::cell::RefCell;
#[cfg(any(unix, windows))]
use std::rc::Rc;

#[cfg(not(any(unix, windows)))]
fn main() -> ExitCode {
    eprintln!("spiral-renderer: renderer processes are supported on Unix and Windows only");
    ExitCode::FAILURE
}

#[cfg(any(unix, windows))]
struct RendererArgs {
    socket: String,
    tab_id: TabId,
    width: f32,
    height: f32,
    scale: f32,
    profile_dir: Option<std::path::PathBuf>,
    broker: String,
    broker_token: String,
    storage: String,
    storage_token: String,
}

#[cfg(any(unix, windows))]
fn parse_args() -> Result<RendererArgs, String> {
    let mut socket: Option<String> = None;
    let mut tab_id: Option<u64> = None;
    let mut width: Option<f32> = None;
    let mut height: Option<f32> = None;
    let mut scale: Option<f32> = None;
    let mut profile_dir: Option<std::path::PathBuf> = None;
    let mut broker: Option<String> = None;
    let mut broker_token: Option<String> = None;
    let mut storage: Option<String> = None;
    let mut storage_token: Option<String> = None;
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let flag = argv[i].as_str();
        let value = argv
            .get(i + 1)
            .ok_or_else(|| format!("{flag} requires a value"))?;
        match flag {
            "--socket" => socket = Some(value.clone()),
            "--tab" => {
                tab_id = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("--tab value {value:?} is not a u64"))?,
                )
            }
            "--width" => {
                width = Some(
                    value
                        .parse::<f32>()
                        .map_err(|_| format!("--width value {value:?} is not a number"))?,
                )
            }
            "--height" => {
                height = Some(
                    value
                        .parse::<f32>()
                        .map_err(|_| format!("--height value {value:?} is not a number"))?,
                )
            }
            "--scale" => {
                scale = Some(
                    value
                        .parse::<f32>()
                        .map_err(|_| format!("--scale value {value:?} is not a number"))?,
                )
            }
            "--profile-dir" => profile_dir = Some(std::path::PathBuf::from(value)),
            "--broker" => broker = Some(value.clone()),
            "--broker-token" => broker_token = Some(value.clone()),
            "--storage" => storage = Some(value.clone()),
            "--storage-token" => storage_token = Some(value.clone()),
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 2;
    }
    Ok(RendererArgs {
        socket: socket.ok_or("--socket is required")?.to_string(),
        tab_id: TabId(tab_id.ok_or("--tab is required")?),
        width: width.ok_or("--width is required")?,
        height: height.ok_or("--height is required")?,
        scale: scale
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(1.0),
        profile_dir,
        broker: broker.ok_or("--broker is required")?,
        broker_token: broker_token.ok_or("--broker-token is required")?,
        storage: storage.ok_or("--storage is required")?,
        storage_token: storage_token.ok_or("--storage-token is required")?,
    })
}

/// Connect the socket broker channel and present the token.
#[cfg(any(unix, windows))]
async fn connect_broker(
    endpoint: &str,
    token: &str,
) -> Result<std::sync::Arc<BrokerClient>, Box<dyn std::error::Error>> {
    #[cfg(unix)]
    let channel = HandoffChannel::new(tokio::net::UnixStream::connect(endpoint).await?);
    #[cfg(windows)]
    let channel = {
        // The browser created the pipe's only instance before
        // spawning us; retry briefly if it is momentarily busy.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(9);
        let client = loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
                Ok(client) => break client,
                Err(err) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(Box::new(err));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        };
        // The renderer only receives sockets: no target pid.
        HandoffChannel::new(client, None)
    };
    Ok(BrokerClient::hello(channel, token).await?)
}

#[cfg(any(unix, windows))]
fn main() -> ExitCode {
    // Layout/paint/decode recursion runs deep on this
    // thread: Windows gives the main thread a 1 MiB stack
    // (macOS 8 MiB), which the AVIF page already overflowed
    // (M3-55 round 2 Windows CI). Run the runtime on an
    // explicit 8 MiB thread stack, matching dev platforms.
    let spawned = std::thread::Builder::new()
        .name("spiral-renderer".to_string())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    eprintln!("spiral-renderer: {err}");
                    return ExitCode::FAILURE;
                }
            };
            runtime.block_on(run_main())
        });
    match spawned {
        Ok(handle) => handle.join().unwrap_or(ExitCode::FAILURE),
        Err(err) => {
            eprintln!("spiral-renderer: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(any(unix, windows))]
async fn run_main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("spiral-renderer: {err}");
            return ExitCode::FAILURE;
        }
    };
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("spiral-renderer: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Wall-clock seconds for HSTS snapshot expiry stamps.
#[cfg(any(unix, windows))]
fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The persisted HSTS snapshot path inside the profile dir
/// (beside the shell's `history.postcard`).
#[cfg(any(unix, windows))]
fn hsts_file(profile_dir: &std::path::Path) -> std::path::PathBuf {
    profile_dir.join("hsts.txt")
}

/// Read the persisted HSTS entries for `profile_dir`. A missing
/// file is a first run (no entries); a corrupt file is refused
/// wholesale (no entries, logged) — never partially trusted.
#[cfg(any(unix, windows))]
fn read_hsts_entries(profile_dir: &std::path::Path) -> Vec<HstsSnapshotEntry> {
    let path = hsts_file(profile_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => match decode_hsts_snapshot(&text) {
            Some(entries) => entries,
            None => {
                eprintln!("spiral-renderer: discarding corrupt HSTS snapshot {path:?}");
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

/// Load the persisted HSTS store for `profile_dir`.
#[cfg(any(unix, windows))]
fn load_hsts_store(profile_dir: &std::path::Path) -> HstsStore {
    HstsStore::restore(
        &read_hsts_entries(profile_dir),
        std::time::Duration::ZERO,
        unix_now_secs(),
    )
}

/// Persist the HSTS snapshot atomically via a per-process
/// temp file and rename (the same shape as the shell's history
/// snapshot); the temp name carries the pid so concurrent
/// renderer processes never write the same temp path.
#[cfg(any(unix, windows))]
fn save_hsts_store(
    profile_dir: &std::path::Path,
    entries: &[HstsSnapshotEntry],
) -> std::io::Result<()> {
    std::fs::create_dir_all(profile_dir)?;
    let path = hsts_file(profile_dir);
    let tmp = std::path::PathBuf::from(format!("{}.tmp.{}", path.display(), std::process::id()));
    std::fs::write(&tmp, encode_hsts_snapshot(entries))?;
    std::fs::rename(&tmp, &path)
}

/// Collect visible text under `id` (trimmed, non-empty runs),
/// mirroring the browser session's title extraction.
#[cfg(any(unix, windows))]
fn collect_text(dom: &spiral_dom::Dom, id: spiral_dom::NodeId, out: &mut Vec<String>) {
    if dom.node_kind(id) == Some(spiral_dom::NodeKind::Text) {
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

/// One parser-inserted classic script queued from the
/// parsed DOM (M3-24). External sources are resolved
/// against the document URL at collection time; the
/// same-origin and CSP verdicts are taken at run time.
#[cfg(any(unix, windows))]
enum PageScriptKind {
    Inline {
        source: String,
        nonce: Option<String>,
    },
    External {
        resolved: String,
        integrity: Option<String>,
    },
}

/// One `<script>` element queued from the parsed DOM (M3-24, M3-45).
#[cfg(any(unix, windows))]
struct PageScript {
    node_id: spiral_dom::NodeId,
    is_module: bool,
    is_async: bool,
    is_defer: bool,
    kind: PageScriptKind,
}

/// Wall-clock budget charged per script execution (M3-45) so
/// a tight loop cannot hang the renderer process.
#[cfg(any(unix, windows))]
const PAGE_EXEC_BUDGET: std::time::Duration = std::time::Duration::from_millis(2_000);

/// Wall-clock budget charged per timer-pump stage and per
/// script `execute` (M3-24, review round 2): only time in
/// timer callbacks and waits counts — script fetch and
/// script-body execution time never silently drop due
/// timers. A page scheduling distant or endless timers
/// delays its first frame by at most a few budgets; the
/// timers stay scheduled in the (discarded) runtime
/// either way — a retained event loop across frames is
/// deferred to follow-up work.
#[cfg(any(unix, windows))]
const PAGE_TIMER_BUDGET: std::time::Duration = std::time::Duration::from_millis(1_000);

/// Largest external script body fetched (M3-24 subset
/// bound; larger scripts are skipped with a log line).
#[cfg(any(unix, windows))]
const MAX_SCRIPT_BYTES: usize = 10 * 1024 * 1024;

/// Raw text of a `<script>` or `<style>` element (its text
/// children, untrimmed — unlike the title/find walker above).
#[cfg(any(unix, windows))]
fn collect_element_text(dom: &spiral_dom::Dom, id: spiral_dom::NodeId, out: &mut String) {
    if dom.node_kind(id) == Some(spiral_dom::NodeKind::Text) {
        if let Some(text) = dom.get_text(id) {
            out.push_str(&text.content);
        }
        return;
    }
    for child in dom.get_children(id).unwrap_or_default() {
        collect_element_text(dom, child, out);
    }
}

/// Collect `<script>` elements in document order not yet in `seen`
/// (M3-24, M3-45): classic scripts and `type="module"` scripts.
/// A script with `src` ignores its inline body, per spec.
#[cfg(any(unix, windows))]
fn collect_page_scripts(
    dom: &spiral_dom::Dom,
    base: &Url,
    seen: &mut std::collections::HashSet<spiral_dom::NodeId>,
) -> Vec<PageScript> {
    let mut scripts = Vec::new();
    for id in dom.descendants_by_tag(dom.root, "script") {
        if !seen.insert(id) || dom.is_script_inert(id) {
            continue;
        }
        let ty = dom
            .get_attribute(id, "type")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let is_module = match ty.as_str() {
            ""
            | "text/javascript"
            | "application/javascript"
            | "text/ecmascript"
            | "application/ecmascript" => false,
            "module" => true,
            _ => continue,
        };
        let is_async = dom.has_attribute(id, "async");
        // Module scripts are deferred by default unless `async` is set;
        // classic `defer` only applies when `src` is present.
        let src = dom.get_attribute(id, "src").map(str::trim);
        let is_defer = if is_module {
            !is_async
        } else {
            src.is_some() && !is_async && dom.has_attribute(id, "defer")
        };
        match src {
            // Present-but-empty src fetches nothing and
            // suppresses the inline body (review round 2).
            Some("") => {
                eprintln!("spiral-renderer: empty script src; skipping");
            }
            Some(src) => match Url::parse_with_base(src, base) {
                Ok(resolved) => scripts.push(PageScript {
                    node_id: id,
                    is_module,
                    is_async,
                    is_defer,
                    kind: PageScriptKind::External {
                        resolved: resolved.as_str(),
                        integrity: dom.get_attribute(id, "integrity").map(str::to_string),
                    },
                }),
                Err(err) => {
                    eprintln!("spiral-renderer: unresolvable script src {src:?}: {err}");
                }
            },
            None => {
                let mut source = String::new();
                collect_element_text(dom, id, &mut source);
                scripts.push(PageScript {
                    node_id: id,
                    is_module,
                    is_async,
                    is_defer,
                    kind: PageScriptKind::Inline {
                        source,
                        nonce: dom.get_attribute(id, "nonce").map(str::to_string),
                    },
                });
            }
        }
    }
    scripts
}

/// One author stylesheet source queued for the cascade, in
/// document order (M3-50, M3-51): an inline `<style>` block
/// (raw text and `nonce`; the document CSP inline verdict is
/// taken when the sheet is assembled, against the same
/// installed `SecurityContext` scripts are judged under), or
/// an external `<link rel="stylesheet">` (resolved URL and
/// `integrity`, fetched through the shared subresource
/// loader, whose client-side per-hop checks include the CSP
/// fetch verdict).
#[cfg(any(unix, windows))]
enum StylesheetItem {
    Inline {
        text: String,
        nonce: Option<String>,
    },
    Linked {
        url: String,
        integrity: Option<String>,
    },
}

/// Queue the document's `<style>` elements and stylesheet
/// links in document order (M3-50; links since M3-51). Only
/// CSS applies: a present `type` other than `text/css` is
/// skipped, and a `media` attribute Gyre has no context to
/// evaluate (anything beyond a bare `all`/`screen` token,
/// e.g. `print` or a query) does not apply (M3-13 evaluates
/// media properly). A link applies only when its `rel`
/// token list contains `stylesheet`, it is not `disabled`,
/// and its `href` resolves against the document URL.
/// Collection runs at render time, after page scripts, so
/// styles they added or changed count.
#[cfg(any(unix, windows))]
fn collect_stylesheet_items(dom: &spiral_dom::Dom, base: &Url) -> Vec<StylesheetItem> {
    let mut items = Vec::new();
    collect_stylesheet_items_into(dom, dom.root, base, &mut items);
    items
}

#[cfg(any(unix, windows))]
fn collect_stylesheet_items_into(
    dom: &spiral_dom::Dom,
    id: spiral_dom::NodeId,
    base: &Url,
    out: &mut Vec<StylesheetItem>,
) {
    for child in dom.get_children(id).unwrap_or_default() {
        let tag = dom.get_tag(child).unwrap_or_default();
        if tag.eq_ignore_ascii_case("style") {
            if css_type_applies(dom, child)
                && style_media_applies(dom.get_attribute(child, "media"))
            {
                let mut text = String::new();
                collect_element_text(dom, child, &mut text);
                out.push(StylesheetItem::Inline {
                    text,
                    nonce: dom.get_attribute(child, "nonce").map(str::to_string),
                });
            }
        } else if tag.eq_ignore_ascii_case("link") {
            let rel = dom.get_attribute(child, "rel").unwrap_or_default();
            let is_stylesheet = rel
                .split_whitespace()
                .any(|token| token.eq_ignore_ascii_case("stylesheet"));
            // An alternate stylesheet is a named alternative
            // set, not applied by default.
            let is_alternate = rel
                .split_whitespace()
                .any(|token| token.eq_ignore_ascii_case("alternate"));
            let href = dom.get_attribute(child, "href").map(str::trim);
            if is_stylesheet
                && !is_alternate
                && dom.get_attribute(child, "disabled").is_none()
                && css_type_applies(dom, child)
                && style_media_applies(dom.get_attribute(child, "media"))
                && href.is_some_and(|href| !href.is_empty())
            {
                match Url::parse_with_base(href.expect("checked non-empty"), base) {
                    Ok(resolved) => out.push(StylesheetItem::Linked {
                        url: resolved.as_str().to_string(),
                        integrity: dom.get_attribute(child, "integrity").map(str::to_string),
                    }),
                    Err(err) => {
                        eprintln!("spiral-renderer: unresolvable stylesheet href {href:?}: {err}");
                    }
                }
            }
        }
        // Recurse into every element, including `style` and
        // `link`: the parser keeps void head elements (such
        // as `link`) on its open-elements stack, so following
        // siblings nest inside them in the DOM (M3-51 found
        // this; the parser-side fix is M3-58's). Pre-order
        // traversal still yields document order.
        collect_stylesheet_items_into(dom, child, base, out);
    }
}

/// Whether an element's `type` attribute allows CSS: absent
/// or empty (the default), or `text/css`.
#[cfg(any(unix, windows))]
fn css_type_applies(dom: &spiral_dom::Dom, id: spiral_dom::NodeId) -> bool {
    let ty = dom
        .get_attribute(id, "type")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    ty.is_empty() || ty == "text/css"
}

/// Whether a `<style media>` value selects this (screen-like)
/// rendering: absent/empty, or a comma list containing a bare
/// `all` or `screen` token. Anything Gyre cannot evaluate yet
/// does not apply by accident (M3-50 goal 2; M3-13).
#[cfg(any(unix, windows))]
fn style_media_applies(media: Option<&str>) -> bool {
    let Some(media) = media.map(str::trim) else {
        return true;
    };
    if media.is_empty() {
        return true;
    }
    media
        .split(',')
        .any(|token| matches!(token.trim().to_ascii_lowercase().as_str(), "all" | "screen"))
}

/// Split stylesheet text into top-level rule chunks
/// (M3-50 review round 2): a chunk ends at a `}` that closes
/// its block, or at a `;` outside any block. Braces and
/// semicolons inside strings and comments do not split.
/// Splitting is deliberately shallow — nesting is tracked
/// only by depth — so one construct the parser cannot handle
/// (an `@font-face` block, a `@keyframes` percentage
/// selector) fails alone instead of discarding every other
/// rule in its `<style>` block.
#[cfg(any(unix, windows))]
fn split_css_rules(css: &str) -> Vec<String> {
    let bytes = css.as_bytes();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut in_comment = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let byte = bytes[i];
        if in_comment {
            if byte == b'*' && bytes.get(i + 1) == Some(&b'/') {
                in_comment = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match byte {
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                in_comment = true;
                i += 2;
                continue;
            }
            b'"' | b'\'' => quote = Some(byte),
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    chunks.push(css[start..=i].to_string());
                    start = i + 1;
                }
            }
            b';' if depth == 0 => {
                chunks.push(css[start..=i].to_string());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < bytes.len() && !css[start..].trim().is_empty() {
        chunks.push(css[start..].to_string());
    }
    chunks
}

/// One sheet being expanded into the page's author
/// stylesheet (M3-51): its remaining top-level rule chunks,
/// the URL its relative `@import`s resolve against, its
/// `@import` depth (the document's own sheets are 0), and
/// whether a non-`@import` rule has been seen (an `@import`
/// after one is invalid and ignored, as in CSS).
#[cfg(any(unix, windows))]
struct SheetFrame {
    chunks: std::collections::VecDeque<String>,
    base: Url,
    depth: usize,
    seen_non_import: bool,
}

#[cfg(any(unix, windows))]
fn sheet_frame(text: &str, base: Url, depth: usize) -> SheetFrame {
    SheetFrame {
        chunks: split_css_rules(text).into(),
        base,
        depth,
        seen_non_import: false,
    }
}

/// Strip leading whitespace and whole `/* … */` comments,
/// so a licence header before `@import`/`@charset` does not
/// hide the at-rule (bot review round 1). An unterminated
/// comment swallows the rest.
#[cfg(any(unix, windows))]
fn strip_leading_css_comments(css: &str) -> &str {
    let mut rest = css.trim_start();
    while let Some(after_open) = rest.strip_prefix("/*") {
        match after_open.find("*/") {
            Some(close) => rest = after_open[close + 2..].trim_start(),
            None => return "",
        }
    }
    rest
}

/// Parse an `@import` chunk into its raw URL reference and
/// trailing media list (`""` when absent), accepting both
/// the `url(…)` and quoted-string forms. Anything else is
/// not an import this loader understands.
#[cfg(any(unix, windows))]
fn parse_import_chunk(chunk: &str) -> Option<(String, String)> {
    let trimmed = strip_leading_css_comments(chunk);
    if !trimmed.get(..7)?.eq_ignore_ascii_case("@import") {
        return None;
    }
    let rest = trimmed[7..].trim_start();
    let (url, after) = if rest
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("url("))
    {
        let inner = &rest[4..];
        let close = inner.find(')')?;
        let raw = inner[..close]
            .trim()
            .trim_matches(|c| c == '"' || c == '\'');
        (raw.to_string(), &inner[close + 1..])
    } else {
        let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let body = &rest[quote.len_utf8()..];
        let close = body.find(quote)?;
        (body[..close].to_string(), &body[close + quote.len_utf8()..])
    };
    let media = after.trim().trim_end_matches(';').trim();
    Some((url, media.to_string()))
}

/// Decode a loaded stylesheet body with its declared
/// charset, else UTF-8 lossily (the transport-charset
/// handling `spiral_fmt::encoding` already provides for
/// documents).
#[cfg(any(unix, windows))]
fn decode_loaded_stylesheet(loaded: &spiral_browser::subresource::LoadedSubresource) -> String {
    let charset = loaded.content_type.as_deref().and_then(|content_type| {
        content_type.split(';').skip(1).find_map(|parameter| {
            let (key, value) = parameter.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| value.trim().trim_matches(|c| c == '"' || c == '\''))
        })
    });
    spiral_fmt::encoding::decode_text_bytes(&loaded.body, charset)
}

/// Rewrite quoted `url(…)` references in `background` /
/// `background-image` declarations to absolute URLs against
/// the owning sheet's base (M3-52 review round 1: CSS
/// relative URLs resolve against the stylesheet, not the
/// document; the concatenated sheet would otherwise lose
/// which base each rule came from). Inline `style=""`
/// attributes are untouched: they resolve against the
/// document, as paint/collect already do.
#[cfg(any(unix, windows))]
fn absolutise_background_urls(rules: &mut [spiral_fmt::Rule], base: &Url) {
    fn rewrite(value: &mut spiral_fmt::Value, base: &Url) {
        match value {
            spiral_fmt::Value::Function(name, args) if name == "url" => {
                if let Some(spiral_fmt::Value::String(url)) = args.first_mut() {
                    if let Ok(resolved) = Url::parse_with_base(url.trim(), base) {
                        *url = resolved.as_str();
                    }
                }
            }
            spiral_fmt::Value::List(parts) => {
                for part in parts {
                    rewrite(part, base);
                }
            }
            _ => {}
        }
    }
    for rule in rules {
        match rule {
            spiral_fmt::Rule::Qualified(qualified) => {
                for declaration in &mut qualified.declarations {
                    if declaration.name == "background" || declaration.name == "background-image" {
                        rewrite(&mut declaration.value, base);
                    }
                }
            }
            spiral_fmt::Rule::At(at_rule) => {
                if let Some(block) = &mut at_rule.block {
                    absolutise_background_urls(&mut block.rules, base);
                }
            }
        }
    }
}

/// Expand the frame stack into `sheet` (M3-51): frames are
/// processed depth-first in document order, so an imported
/// sheet's rules land exactly where its `@import` stood. An
/// import is honoured only before any other rule in its
/// sheet (`@charset` excepted), within the loader's depth
/// limit and media gate, and through the shared loader —
/// a refused import is logged and skipped like any other
/// refused rule.
#[cfg(any(unix, windows))]
async fn drain_sheet_frames<R: spiral_core::Resolver>(
    stack: &mut Vec<SheetFrame>,
    loader: &mut spiral_browser::subresource::SubresourceLoader,
    client: &Client<R>,
    sheet: &mut spiral_fmt::Stylesheet,
    font_faces: &mut Vec<(spiral_gyre::fonts::FontFaceSource, Url)>,
) {
    while !stack.is_empty() {
        let (chunk, depth, base, seen_non_import) = {
            let frame = stack.last_mut().expect("stack checked non-empty");
            match frame.chunks.pop_front() {
                Some(chunk) => (
                    chunk,
                    frame.depth,
                    frame.base.clone(),
                    frame.seen_non_import,
                ),
                None => {
                    stack.pop();
                    continue;
                }
            }
        };
        let trimmed = chunk.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((raw_url, media)) = parse_import_chunk(trimmed) {
            if seen_non_import {
                eprintln!("spiral-renderer: @import after other rules ignored: {chunk:?}");
                continue;
            }
            if raw_url.is_empty() {
                eprintln!("spiral-renderer: @import with an empty URL ignored");
                continue;
            }
            if !style_media_applies(Some(&media)) {
                continue;
            }
            if depth + 1 > loader.limits().max_import_depth {
                eprintln!(
                    "spiral-renderer: @import {raw_url:?} exceeds the import depth limit; skipped"
                );
                continue;
            }
            let resolved = match Url::parse_with_base(&raw_url, &base) {
                Ok(resolved) => resolved,
                Err(err) => {
                    eprintln!("spiral-renderer: unresolvable @import {raw_url:?}: {err}");
                    continue;
                }
            };
            match loader
                .fetch_stylesheet(client, &resolved.as_str(), None)
                .await
            {
                Ok(loaded) => {
                    let text = decode_loaded_stylesheet(&loaded);
                    let child_base =
                        Url::parse(&loaded.final_url).unwrap_or_else(|_| resolved.clone());
                    stack.push(sheet_frame(&text, child_base, depth + 1));
                }
                Err(refusal) => {
                    eprintln!("spiral-renderer: @import {resolved} skipped: {refusal}");
                }
            }
            continue;
        }
        // `@font-face` blocks are descriptor blocks, not
        // rules the stylesheet parser can represent
        // (M3-69): intercept the chunk here, parse its
        // descriptors in Gyre, and hand the face (with the
        // owning sheet's base for relative `src` URLs) to
        // the font loader. Like any non-`@import` rule, a
        // font face ends the run of valid `@import`s.
        let stripped = strip_leading_css_comments(trimmed);
        let is_font_face = stripped
            .get(..10)
            .is_some_and(|head| head.eq_ignore_ascii_case("@font-face"))
            && stripped
                .get(10..)
                .is_some_and(|after| after.starts_with(|c: char| c.is_whitespace() || c == '{'));
        if is_font_face {
            match spiral_gyre::fonts::parse_font_face_block(trimmed) {
                Some(source) => font_faces.push((source, base.clone())),
                None => {
                    eprintln!("spiral-renderer: @font-face rule skipped, not parseable");
                }
            }
            if let Some(frame) = stack.last_mut() {
                frame.seen_non_import = true;
            }
            continue;
        }
        if !strip_leading_css_comments(trimmed)
            .to_ascii_lowercase()
            .starts_with("@charset")
        {
            if let Some(frame) = stack.last_mut() {
                frame.seen_non_import = true;
            }
        }
        match spiral_fmt::parse_css(trimmed) {
            Ok(mut parsed) => {
                absolutise_background_urls(&mut parsed.rules, &base);
                sheet.rules.extend(parsed.rules);
            }
            Err(err) => {
                eprintln!("spiral-renderer: style rule skipped, not parseable: {err}")
            }
        }
    }
}

/// The page's author stylesheet (M3-50, links and `@import`
/// since M3-51): every collected `<style>` block and
/// stylesheet link in document order, concatenated into one
/// sheet for layout and paint. An inline block the document
/// CSP refuses (`style-src-elem` chain, judged like inline
/// script) is skipped with a log line; a linked sheet goes
/// through the shared subresource loader (per-hop document
/// policy inside the client, limits and resource-kind
/// judgements in the loader). Each sheet is split into
/// top-level rules and parsed rule by rule, so one rule the
/// parser cannot handle is skipped alone rather than
/// discarding the block's supported rules; `@media`
/// contents never apply because Gyre has no media context
/// (its documented subset, M3-13). `@font-face` blocks
/// cannot ride the parsed sheet (M3-69), so they return
/// alongside it — parsed descriptor sources with the
/// owning sheet's base URL — for [`load_page_fonts`].
#[cfg(any(unix, windows))]
async fn page_stylesheet(
    session: &RendererSession,
    dom: &spiral_dom::Dom,
    document: &Url,
    loader: &mut spiral_browser::subresource::SubresourceLoader,
) -> (
    spiral_fmt::Stylesheet,
    Vec<(spiral_gyre::fonts::FontFaceSource, Url)>,
) {
    let context = session.client.security_context();
    let headers = context.as_ref().map(|context| &context.document_headers);
    let mut sheet = spiral_fmt::Stylesheet::default();
    let mut font_faces: Vec<(spiral_gyre::fonts::FontFaceSource, Url)> = Vec::new();
    for item in collect_stylesheet_items(dom, document) {
        let mut stack: Vec<SheetFrame> = Vec::new();
        match item {
            StylesheetItem::Inline { text, nonce } => {
                if let Some(headers) = headers {
                    let verdict = headers.csp_allows_inline(
                        CspFetchKind::StyleElem,
                        text.as_bytes(),
                        nonce.as_deref(),
                    );
                    if !verdict.is_allowed() {
                        eprintln!("spiral-renderer: style block blocked by CSP ({verdict:?})");
                        continue;
                    }
                }
                stack.push(sheet_frame(&text, document.clone(), 0));
            }
            StylesheetItem::Linked { url, integrity } => {
                match loader
                    .fetch_stylesheet(&session.client, &url, integrity.as_deref())
                    .await
                {
                    Ok(loaded) => {
                        let text = decode_loaded_stylesheet(&loaded);
                        let base =
                            Url::parse(&loaded.final_url).unwrap_or_else(|_| document.clone());
                        stack.push(sheet_frame(&text, base, 0));
                    }
                    Err(refusal) => {
                        eprintln!("spiral-renderer: stylesheet {url} skipped: {refusal}");
                        continue;
                    }
                }
            }
        }
        drain_sheet_frames(
            &mut stack,
            loader,
            &session.client,
            &mut sheet,
            &mut font_faces,
        )
        .await;
    }
    (sheet, font_faces)
}

/// One resolved `srcset` candidate (M3-65): its absolute
/// URL and parsed width/density descriptor. Candidates
/// with no descriptor default to a density of 1x.
#[cfg(any(unix, windows))]
#[derive(Debug, Clone, PartialEq)]
struct SrcsetCandidate {
    url: String,
    descriptor: SrcsetDescriptor,
}

/// The descriptor a `srcset` candidate carries.
#[cfg(any(unix, windows))]
#[derive(Debug, Clone, Copy, PartialEq)]
enum SrcsetDescriptor {
    /// A width descriptor (`400w`), in CSS pixels.
    Width(u32),
    /// A density descriptor (`2x`).
    Density(f32),
}

/// The viewport facts candidate selection evaluates against
/// (M3-65): the logical viewport size for `sizes` and the
/// device pixel ratio for density comparisons.
#[cfg(any(unix, windows))]
#[derive(Debug, Clone, Copy)]
struct SrcsetSelectionContext {
    viewport_width: f32,
    viewport_height: f32,
    device_pixel_ratio: f32,
}

#[cfg(any(unix, windows))]
impl SrcsetSelectionContext {
    fn new(viewport_width: f32, viewport_height: f32, scale: f32) -> Self {
        Self {
            viewport_width: if viewport_width.is_finite() && viewport_width > 0.0 {
                viewport_width
            } else {
                0.0
            },
            viewport_height: if viewport_height.is_finite() && viewport_height > 0.0 {
                viewport_height
            } else {
                0.0
            },
            device_pixel_ratio: if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            },
        }
    }

    fn default_source_size(self) -> f32 {
        if self.viewport_width > 0.0 {
            self.viewport_width
        } else {
            1.0
        }
    }
}

/// Parse a `srcset` attribute (M3-65) into resolved
/// candidates: comma-separated URL + optional width/density
/// descriptor entries, with the HTML tokenizer's trailing-
/// comma rule and parenthesis-aware descriptor tokens.
/// Invalid candidates are logged and skipped; a candidate
/// with no descriptor defaults to `1x`.
#[cfg(any(unix, windows))]
fn parse_srcset(value: &str, document: &Url) -> Vec<SrcsetCandidate> {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum DescriptorState {
        InDescriptor,
        InParens,
        AfterDescriptor,
    }
    let chars: Vec<char> = value.chars().collect();
    let len = chars.len();
    let mut i = 0usize;
    let mut candidates = Vec::new();
    while i < len {
        while i < len && (chars[i].is_ascii_whitespace() || chars[i] == ',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = i;
        while i < len && !chars[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut url: String = chars[start..i].iter().collect();
        let mut descriptors: Vec<String> = Vec::new();
        if url.ends_with(',') {
            while url.ends_with(',') {
                url.pop();
            }
        } else {
            while i < len && chars[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut current = String::new();
            let mut state = DescriptorState::InDescriptor;
            while i < len {
                let c = chars[i];
                match state {
                    DescriptorState::InDescriptor => {
                        if c.is_ascii_whitespace() {
                            if !current.is_empty() {
                                descriptors.push(std::mem::take(&mut current));
                            }
                            i += 1;
                            state = DescriptorState::AfterDescriptor;
                        } else if c == ',' {
                            i += 1;
                            break;
                        } else if c == '(' {
                            current.push(c);
                            i += 1;
                            state = DescriptorState::InParens;
                        } else {
                            current.push(c);
                            i += 1;
                        }
                    }
                    DescriptorState::InParens => {
                        current.push(c);
                        i += 1;
                        if c == ')' {
                            state = DescriptorState::InDescriptor;
                        }
                    }
                    DescriptorState::AfterDescriptor => {
                        if c.is_ascii_whitespace() {
                            i += 1;
                        } else if c == ',' {
                            i += 1;
                            break;
                        } else {
                            state = DescriptorState::InDescriptor;
                            current.push(c);
                            i += 1;
                        }
                    }
                }
            }
            if matches!(
                state,
                DescriptorState::InDescriptor | DescriptorState::InParens
            ) && !current.is_empty()
            {
                descriptors.push(current);
            }
        }
        if url.is_empty() {
            continue;
        }
        let descriptor = match parse_srcset_descriptors(&descriptors) {
            Ok(descriptor) => descriptor,
            Err(reason) => {
                eprintln!("spiral-renderer: srcset candidate {url:?} skipped: {reason}");
                continue;
            }
        };
        match Url::parse_with_base(&url, document) {
            Ok(resolved) => candidates.push(SrcsetCandidate {
                url: resolved.as_str().to_string(),
                descriptor,
            }),
            Err(err) => {
                eprintln!("spiral-renderer: unresolvable srcset URL {url:?}: {err}");
            }
        }
    }
    candidates
}

/// Parse a candidate's descriptor tokens into one width or
/// density descriptor, defaulting to `1x` when there are
/// none. An invalid, repeated or conflicting descriptor
/// drops the candidate (M3-65).
#[cfg(any(unix, windows))]
fn parse_srcset_descriptors(descriptors: &[String]) -> Result<SrcsetDescriptor, &'static str> {
    let mut width: Option<u32> = None;
    let mut density: Option<f32> = None;
    for raw in descriptors {
        let descriptor = raw.trim();
        if descriptor.is_empty() {
            continue;
        }
        let lower = descriptor.to_ascii_lowercase();
        if let Some(number) = lower.strip_suffix('w') {
            if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                return Err("invalid width descriptor");
            }
            let value: u32 = number
                .parse()
                .map_err(|_| "integer width descriptor out of range")?;
            if value == 0 {
                return Err("zero width descriptor");
            }
            if width.is_some() || density.is_some() {
                return Err("conflicting descriptors");
            }
            width = Some(value);
        } else if let Some(number) = lower.strip_suffix('x') {
            let first = number.chars().next();
            if !matches!(first, Some(c) if c.is_ascii_digit() || c == '.') {
                return Err("invalid density descriptor");
            }
            let value: f32 = number.parse().map_err(|_| "invalid density descriptor")?;
            if !value.is_finite() || value <= 0.0 {
                return Err("density descriptor must be finite and positive");
            }
            if width.is_some() || density.is_some() {
                return Err("conflicting descriptors");
            }
            density = Some(value);
        } else {
            return Err("unknown descriptor");
        }
    }
    if let Some(width) = width {
        Ok(SrcsetDescriptor::Width(width))
    } else {
        Ok(SrcsetDescriptor::Density(density.unwrap_or(1.0)))
    }
}

/// Select the `srcset` candidate for the given viewport
/// (M3-65): candidates with width descriptors compute their
/// density as width divided by the `sizes` source size
/// (default `100vw`); candidates with density descriptors
/// use their descriptor directly. The candidate with the
/// smallest density at or above the device pixel ratio
/// wins, or the highest density when every candidate is
/// below it, preserving source order on ties.
#[cfg(any(unix, windows))]
fn select_srcset_candidate(
    candidates: &[SrcsetCandidate],
    sizes: Option<&str>,
    context: &SrcsetSelectionContext,
) -> Option<String> {
    if candidates.is_empty() {
        return None;
    }
    let uses_width = candidates
        .iter()
        .any(|candidate| matches!(candidate.descriptor, SrcsetDescriptor::Width(_)));
    let source_size = if uses_width {
        evaluate_source_size(sizes, context)
    } else {
        1.0
    };
    let target = context.device_pixel_ratio;
    let mut best_above: Option<(f32, usize)> = None;
    let mut best_below: Option<(f32, usize)> = None;
    for (index, candidate) in candidates.iter().enumerate() {
        let density = match candidate.descriptor {
            SrcsetDescriptor::Width(width) => width as f32 / source_size,
            SrcsetDescriptor::Density(density) => density,
        };
        if !density.is_finite() || density <= 0.0 {
            continue;
        }
        if density >= target {
            if best_above.is_none_or(|(best, _)| density < best) {
                best_above = Some((density, index));
            }
        } else if best_below.is_none_or(|(best, _)| density > best) {
            best_below = Some((density, index));
        }
    }
    best_above
        .or(best_below)
        .map(|(_, index)| candidates[index].url.clone())
}

/// Evaluate a `sizes` attribute against the viewport
/// (M3-65): the first entry whose media condition matches
/// (an entry without one always matches) supplies its
/// source size length; `auto` and a missing or unmatched
/// list default to `100vw`.
#[cfg(any(unix, windows))]
fn evaluate_source_size(sizes: Option<&str>, context: &SrcsetSelectionContext) -> f32 {
    let Some(sizes) = sizes.map(str::trim).filter(|sizes| !sizes.is_empty()) else {
        return context.default_source_size();
    };
    for entry in split_top_level_commas(sizes) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((condition, length)) = split_sizes_entry(entry) else {
            continue;
        };
        let Some(length) = parse_source_size_length(length, context) else {
            continue;
        };
        if length.is_finite()
            && length > 0.0
            && condition.is_none_or(|condition| media_condition_matches(condition, context))
        {
            return length;
        }
    }
    context.default_source_size()
}

/// Split a comma-separated list without splitting inside
/// parentheses (media conditions and `calc()` values).
#[cfg(any(unix, windows))]
fn split_top_level_commas(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (index, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Split one `sizes` entry into an optional media condition
/// and its trailing source-size length token. The length is
/// the last top-level whitespace-separated token, keeping
/// `calc()` and similar parenthesised values together.
#[cfg(any(unix, windows))]
fn split_sizes_entry(entry: &str) -> Option<(Option<&str>, &str)> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut depth = 0i32;
    let mut token_start = 0usize;
    let mut index = bytes.len();
    while index > 0 {
        index -= 1;
        match bytes[index] {
            b')' => depth += 1,
            b'(' => depth -= 1,
            byte if byte.is_ascii_whitespace() && depth <= 0 => {
                token_start = index + 1;
                break;
            }
            _ => {}
        }
        if index == 0 {
            token_start = 0;
        }
    }
    let token = &trimmed[token_start..];
    if token.is_empty() {
        return None;
    }
    let condition = trimmed[..token_start].trim();
    Some((
        if condition.is_empty() {
            None
        } else {
            Some(condition)
        },
        token,
    ))
}

/// Parse one `sizes` source size value: `auto` means the
/// default source size, otherwise a CSS length.
#[cfg(any(unix, windows))]
fn parse_source_size_length(text: &str, context: &SrcsetSelectionContext) -> Option<f32> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("auto") {
        return Some(context.default_source_size());
    }
    let lower = text.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("calc(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return parse_calc_length(inner, context);
    }
    parse_css_length(text, context)
}

#[cfg(any(unix, windows))]
#[derive(Debug, Clone, Copy)]
struct CalcValue {
    px: f32,
    length: bool,
}

#[cfg(any(unix, windows))]
struct CalcParser<'a> {
    text: &'a str,
    pos: usize,
    context: SrcsetSelectionContext,
}

/// Evaluate a `sizes` `calc()` expression (M3-65): lengths
/// and unitless scalars with `+`, `-`, `*`, `/`, unary
/// signs and parentheses, rejecting mixed length/number
/// addition and division by zero.
#[cfg(any(unix, windows))]
fn parse_calc_length(expression: &str, context: &SrcsetSelectionContext) -> Option<f32> {
    let mut parser = CalcParser {
        text: expression,
        pos: 0,
        context: *context,
    };
    let value = parser.sum(0)?;
    parser.skip_whitespace();
    if parser.pos != expression.len() || !value.length || !value.px.is_finite() {
        return None;
    }
    Some(value.px)
}

#[cfg(any(unix, windows))]
const MAX_CALC_DEPTH: usize = 16;

#[cfg(any(unix, windows))]
impl<'a> CalcParser<'a> {
    fn skip_whitespace(&mut self) {
        while self.pos < self.text.len() && self.text.as_bytes()[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn sum(&mut self, depth: usize) -> Option<CalcValue> {
        let mut value = self.product(depth)?;
        loop {
            self.skip_whitespace();
            let operator = match self.peek() {
                Some(b'+') => b'+',
                Some(b'-') => b'-',
                Some(b')') | None => break,
                _ => return None,
            };
            self.pos += 1;
            let rhs = self.product(depth)?;
            if value.length != rhs.length {
                return None;
            }
            if operator == b'+' {
                value.px += rhs.px;
            } else {
                value.px -= rhs.px;
            }
        }
        Some(value)
    }

    fn product(&mut self, depth: usize) -> Option<CalcValue> {
        let mut value = self.factor(depth)?;
        loop {
            self.skip_whitespace();
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    let rhs = self.factor(depth)?;
                    match (value.length, rhs.length) {
                        (true, true) => return None,
                        (false, false) => {
                            value.length = false;
                        }
                        _ => {
                            value.length = true;
                        }
                    }
                    value.px *= rhs.px;
                }
                Some(b'/') => {
                    self.pos += 1;
                    let rhs = self.factor(depth)?;
                    if rhs.length || !rhs.px.is_finite() || rhs.px == 0.0 {
                        return None;
                    }
                    value.px /= rhs.px;
                }
                Some(b')') | Some(b'+') | Some(b'-') | None => break,
                _ => return None,
            }
        }
        Some(value)
    }

    fn factor(&mut self, depth: usize) -> Option<CalcValue> {
        if depth > MAX_CALC_DEPTH {
            return None;
        }
        self.skip_whitespace();
        match self.peek()? {
            b'(' => {
                self.pos += 1;
                let value = self.sum(depth + 1)?;
                self.skip_whitespace();
                if self.peek() != Some(b')') {
                    return None;
                }
                self.pos += 1;
                Some(value)
            }
            b'+' => {
                self.pos += 1;
                self.factor(depth + 1)
            }
            b'-' => {
                self.pos += 1;
                let mut value = self.factor(depth + 1)?;
                value.px = -value.px;
                Some(value)
            }
            _ => self.number(depth),
        }
    }

    fn number(&mut self, depth: usize) -> Option<CalcValue> {
        if self.text[self.pos..].starts_with("calc(") {
            self.pos += 5;
            let value = self.sum(depth + 1)?;
            self.skip_whitespace();
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            return Some(value);
        }
        let bytes = self.text.as_bytes();
        let start = self.pos;
        while self.pos < bytes.len() && bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos < bytes.len() && bytes[self.pos] == b'.' {
            self.pos += 1;
            while self.pos < bytes.len() && bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if self.pos == start {
            return None;
        }
        if self.pos < bytes.len() && (bytes[self.pos] == b'e' || bytes[self.pos] == b'E') {
            let mut next = self.pos + 1;
            if next < bytes.len() && (bytes[next] == b'+' || bytes[next] == b'-') {
                next += 1;
            }
            if next < bytes.len() && bytes[next].is_ascii_digit() {
                self.pos = next;
                while self.pos < bytes.len() && bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
        }
        let number_end = self.pos;
        while self.pos < bytes.len()
            && (bytes[self.pos].is_ascii_alphabetic() || bytes[self.pos] == b'%')
        {
            self.pos += 1;
        }
        let token = &self.text[start..self.pos];
        if number_end == start {
            return None;
        }
        if number_end == self.pos {
            let px: f32 = token.parse().ok()?;
            if !px.is_finite() {
                return None;
            }
            Some(CalcValue { px, length: false })
        } else {
            let px = parse_css_length(token, &self.context)?;
            Some(CalcValue { px, length: true })
        }
    }
}

/// Parse a CSS length to CSS pixels against the viewport.
/// `em`/`rem` use the initial 16px font size, viewport
/// units use the selection viewport and absolute units use
/// the CSS 96px-per-inch anchor; a unitless value is valid
/// only for zero and negative values are rejected.
#[cfg(any(unix, windows))]
fn parse_css_length(text: &str, context: &SrcsetSelectionContext) -> Option<f32> {
    let text = text.trim().to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        if bytes[i] == b'-' {
            return None;
        }
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let mut has_digit = i > digits_start;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let fraction_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        has_digit |= i > fraction_start;
    }
    if !has_digit {
        return None;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'-' || bytes[j] == b'+') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].is_ascii_digit() {
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    let (number, unit) = text.split_at(i);
    let value: f32 = number.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let pixels = match unit.trim() {
        "" => {
            if value == 0.0 {
                0.0
            } else {
                return None;
            }
        }
        "px" => value,
        "em" | "rem" => value * 16.0,
        "vw" | "vi" => value * context.viewport_width / 100.0,
        "vh" | "vb" => value * context.viewport_height / 100.0,
        "vmin" => value * context.viewport_width.min(context.viewport_height) / 100.0,
        "vmax" => value * context.viewport_width.max(context.viewport_height) / 100.0,
        "in" => value * 96.0,
        "cm" => value * 96.0 / 2.54,
        "mm" => value * 96.0 / 25.4,
        "pt" => value * 96.0 / 72.0,
        "pc" => value * 16.0,
        _ => return None,
    };
    Some(pixels)
}

/// Evaluate one `sizes` media condition against the
/// viewport: parenthesised width/height/orientation/media
/// features joined by `and`/`or`, with `not` and `only`
/// prefix handling. Unsupported or malformed conditions do
/// not match.
#[cfg(any(unix, windows))]
fn media_condition_matches(condition: &str, context: &SrcsetSelectionContext) -> bool {
    evaluate_media_condition(condition.trim(), context, 0)
}

#[cfg(any(unix, windows))]
fn evaluate_media_condition(text: &str, context: &SrcsetSelectionContext, depth: usize) -> bool {
    if depth > 16 {
        return false;
    }
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    if let Some(parts) = split_media_logical(text, "or") {
        return parts
            .iter()
            .any(|part| evaluate_media_condition(part, context, depth + 1));
    }
    if let Some(parts) = split_media_logical(text, "and") {
        return parts
            .iter()
            .all(|part| evaluate_media_condition(part, context, depth + 1));
    }
    if let Some(rest) = strip_media_keyword(text, "not") {
        return !evaluate_media_condition(rest, context, depth + 1);
    }
    if let Some(rest) = strip_media_keyword(text, "only") {
        return evaluate_media_condition(rest, context, depth + 1);
    }
    if let Some(inner) = strip_outer_parens(text) {
        if let Some(result) = evaluate_media_feature(inner, context) {
            return result;
        }
        return evaluate_media_condition(inner, context, depth + 1);
    }
    if let Some(result) = evaluate_media_feature(text, context) {
        return result;
    }
    text.eq_ignore_ascii_case("screen") || text.eq_ignore_ascii_case("all")
}

#[cfg(any(unix, windows))]
fn strip_media_keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let trimmed = text.trim_start();
    if trimmed.len() < keyword.len() {
        return None;
    }
    if !trimmed.as_bytes()[..keyword.len()].eq_ignore_ascii_case(keyword.as_bytes()) {
        return None;
    }
    let rest = trimmed[keyword.len()..].trim_start();
    if rest.is_empty() {
        return None;
    }
    if rest.starts_with('(') || rest.len() < trimmed.len() - keyword.len() {
        Some(rest)
    } else {
        None
    }
}

#[cfg(any(unix, windows))]
fn split_media_logical(text: &str, keyword: &str) -> Option<Vec<String>> {
    let tokens = top_level_media_tokens(text);
    if !tokens
        .iter()
        .any(|token| token.eq_ignore_ascii_case(keyword))
    {
        return None;
    }
    let mut parts = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for token in tokens {
        if token.eq_ignore_ascii_case(keyword) {
            parts.push(current.join(" "));
            current.clear();
        } else {
            current.push(token);
        }
    }
    parts.push(current.join(" "));
    Some(parts)
}

#[cfg(any(unix, windows))]
fn top_level_media_tokens(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (index, c) in text.char_indices() {
        if start.is_none() {
            if c.is_ascii_whitespace() {
                continue;
            }
            start = Some(index);
        }
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && c.is_ascii_whitespace() {
            if let Some(token_start) = start.take() {
                if index > token_start {
                    tokens.push(&text[token_start..index]);
                }
            }
        }
    }
    if let Some(token_start) = start {
        tokens.push(&text[token_start..]);
    }
    tokens
}

#[cfg(any(unix, windows))]
fn strip_outer_parens(text: &str) -> Option<&str> {
    let text = text.trim();
    if !text.starts_with('(') || !text.ends_with(')') {
        return None;
    }
    let mut depth = 0i32;
    for (index, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 && index + c.len_utf8() != text.len() {
                    return None;
                }
            }
            _ => {}
        }
    }
    if depth == 0 {
        Some(text[1..text.len() - 1].trim())
    } else {
        None
    }
}

/// Evaluate one parenthesised media feature. Returns
/// `None` when the text is not a feature (a grouping to
/// descend into instead).
#[cfg(any(unix, windows))]
fn evaluate_media_feature(text: &str, context: &SrcsetSelectionContext) -> Option<bool> {
    let inner = text.trim();
    if let Some(result) = evaluate_media_range(inner, context) {
        return Some(result);
    }
    let (name, value) = split_top_level_colon(inner)?;
    let name = name.trim().to_ascii_lowercase();
    let value = value.trim().to_ascii_lowercase();
    if name.is_empty() {
        return Some(false);
    }
    let result =
        match name.as_str() {
            "width" | "device-width" => parse_css_length(&value, context)
                .is_some_and(|limit| (context.viewport_width - limit).abs() < 1e-3),
            "min-width" | "min-device-width" => parse_css_length(&value, context)
                .is_some_and(|limit| context.viewport_width >= limit),
            "max-width" | "max-device-width" => parse_css_length(&value, context)
                .is_some_and(|limit| context.viewport_width <= limit),
            "height" | "device-height" => parse_css_length(&value, context)
                .is_some_and(|limit| (context.viewport_height - limit).abs() < 1e-3),
            "min-height" | "min-device-height" => parse_css_length(&value, context)
                .is_some_and(|limit| context.viewport_height >= limit),
            "max-height" | "max-device-height" => parse_css_length(&value, context)
                .is_some_and(|limit| context.viewport_height <= limit),
            "orientation" => match value.as_str() {
                "landscape" => context.viewport_width > context.viewport_height,
                "portrait" => context.viewport_height >= context.viewport_width,
                _ => false,
            },
            "prefers-color-scheme" => value == "light",
            "prefers-reduced-motion" => value == "no-preference",
            "hover" | "any-hover" => value == "hover",
            "pointer" | "any-pointer" => value == "fine",
            _ => false,
        };
    Some(result)
}

#[cfg(any(unix, windows))]
fn split_top_level_colon(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    for (index, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => return Some((&text[..index], &text[index + 1..])),
            _ => {}
        }
    }
    None
}

/// Evaluate a range media feature such as
/// `width > 600px` or `400px <= width < 800px`; returns
/// `None` when the text has no range comparator.
#[cfg(any(unix, windows))]
fn evaluate_media_range(text: &str, context: &SrcsetSelectionContext) -> Option<bool> {
    let bytes = text.as_bytes();
    let mut operands: Vec<&str> = Vec::new();
    let mut operators: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    let mut depth = 0i32;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => {
                depth += 1;
                index += 1;
                continue;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                index += 1;
                continue;
            }
            _ => {}
        }
        if depth != 0 {
            index += 1;
            continue;
        }
        let op_start = index;
        match bytes[index] {
            b'<' | b'>' => {
                index += 1;
                if index < bytes.len() && bytes[index] == b'=' {
                    index += 1;
                }
            }
            b'=' => index += 1,
            _ => {
                index += 1;
                continue;
            }
        }
        operands.push(text[start..op_start].trim());
        operators.push(&text[op_start..index]);
        start = index;
    }
    if operators.is_empty() {
        return None;
    }
    operands.push(text[start..].trim());
    if operands.len() != operators.len() + 1 {
        return Some(false);
    }
    let value_of = |operand: &str| -> Option<f32> {
        match operand.trim().to_ascii_lowercase().as_str() {
            "width" | "device-width" => Some(context.viewport_width),
            "height" | "device-height" => Some(context.viewport_height),
            _ => parse_css_length(operand, context),
        }
    };
    for ((lhs, op), rhs) in operands
        .iter()
        .zip(operators.iter())
        .zip(operands.iter().skip(1))
    {
        let (Some(left), Some(right)) = (value_of(lhs), value_of(rhs)) else {
            return Some(false);
        };
        let matched = match *op {
            "<" => left < right,
            "<=" => left <= right,
            ">" => left > right,
            ">=" => left >= right,
            "=" => (left - right).abs() < 1e-3,
            _ => false,
        };
        if !matched {
            return Some(false);
        }
    }
    Some(true)
}

/// One image reference collected for loading (M3-52,
/// M3-65): an `<img>` element's selected `srcset` candidate
/// or `src` fallback (with its node id for layout sizing
/// and its `integrity`), or a CSS `background-image` URL
/// found by resolving styles against the page sheet.
#[cfg(any(unix, windows))]
struct ImageRef {
    node: Option<spiral_dom::NodeId>,
    url: String,
    integrity: Option<String>,
    rewrite_src: bool,
}

#[cfg(any(unix, windows))]
fn collect_image_refs(
    dom: &spiral_dom::Dom,
    document: &Url,
    stylesheet: &spiral_fmt::Stylesheet,
    viewport: (f32, f32),
    scale: f32,
) -> Vec<ImageRef> {
    let selection = SrcsetSelectionContext::new(viewport.0, viewport.1, scale);
    fn walk(
        dom: &spiral_dom::Dom,
        id: spiral_dom::NodeId,
        document: &Url,
        stylesheet: &spiral_fmt::Stylesheet,
        selection: &SrcsetSelectionContext,
        hidden: bool,
        out: &mut Vec<ImageRef>,
    ) {
        for child in dom.get_children(id).unwrap_or_default() {
            let img_src = if dom
                .get_tag(child)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("img"))
            {
                let src = dom
                    .get_attribute(child, "src")
                    .map(str::trim)
                    .filter(|src| !src.is_empty());
                let srcset = dom
                    .get_attribute(child, "srcset")
                    .map(str::trim)
                    .filter(|srcset| !srcset.is_empty());
                let selected = srcset.and_then(|srcset| {
                    let candidates = parse_srcset(srcset, document);
                    let selected = select_srcset_candidate(
                        &candidates,
                        dom.get_attribute(child, "sizes"),
                        selection,
                    );
                    if selected.is_none() && src.is_some() {
                        eprintln!(
                            "spiral-renderer: srcset selection found no candidate; using src fallback"
                        );
                    }
                    selected
                });
                let resolved = match (selected, src) {
                    (Some(url), _) => Some((url, true)),
                    (None, Some(src)) => match Url::parse_with_base(src, document) {
                        Ok(resolved) => Some((resolved.as_str().to_string(), false)),
                        Err(err) => {
                            eprintln!("spiral-renderer: unresolvable img src {src:?}: {err}");
                            None
                        }
                    },
                    (None, None) => None,
                };
                resolved
            } else {
                None
            };
            if let Some((url, rewrite_src)) = img_src {
                out.push(ImageRef {
                    node: Some(child),
                    url,
                    integrity: dom.get_attribute(child, "integrity").map(str::to_string),
                    rewrite_src,
                });
            }
            // Backgrounds inside a `display: none` subtree
            // never paint, so they are not fetched — and not
            // resolving styles there also keeps this walk off
            // the deep parent chains the parser's void-stack
            // nesting creates in `<head>` (a Windows
            // main-thread stack overflow in CI, round 3).
            // `<img>` refs above still collect regardless,
            // as browsers load display:none images.
            let mut child_hidden = hidden;
            if !hidden {
                let style = spiral_gyre::ResolvedStyle::resolve(dom, child, stylesheet);
                if style.display == "none" {
                    child_hidden = true;
                }
                let raw = style
                    .background_image
                    .as_deref()
                    .map(str::trim)
                    .filter(|raw| !raw.is_empty());
                if let Some(raw) = raw {
                    match Url::parse_with_base(raw, document) {
                        Ok(resolved) => out.push(ImageRef {
                            node: None,
                            url: resolved.as_str(),
                            integrity: None,
                            rewrite_src: false,
                        }),
                        Err(err) => {
                            eprintln!(
                                "spiral-renderer: unresolvable background-image {raw:?}: {err}"
                            );
                        }
                    }
                }
            }
            walk(
                dom,
                child,
                document,
                stylesheet,
                selection,
                child_hidden,
                out,
            );
        }
    }
    let mut refs = Vec::new();
    walk(
        dom, dom.root, document, stylesheet, &selection, false, &mut refs,
    );
    refs
}

/// Load and decode the page's images (M3-52), through the
/// same loader instance the stylesheets used so the
/// per-page limits cover the whole navigation. Each
/// distinct resolved URL fetches and decodes once; failures
/// are logged and skipped (the `<img>` then sizes and
/// paints from its attributes/`alt` instead). Decoding
/// happens here, inside the sandboxed renderer — image
/// bytes never reach the browser process as pixels to
/// decode there.
#[cfg(any(unix, windows))]
async fn load_page_images(
    session: &mut RendererSession,
    document: &Url,
    stylesheet: &spiral_fmt::Stylesheet,
    loader: &mut spiral_browser::subresource::SubresourceLoader,
) -> spiral_browser::slice::RenderImages {
    let mut images = spiral_browser::slice::RenderImages::default();
    images.base_url = document.as_str();
    let references = match session.dom.as_ref() {
        Some(dom) => collect_image_refs(dom, document, stylesheet, session.viewport, session.scale),
        None => {
            eprintln!("spiral-renderer: no DOM to load images for {document} after first paint");
            return images;
        }
    };
    // Paint resolves `<img>` content from the element's `src`
    // attribute, so a `srcset` selection is written back there
    // for the chosen candidate to draw and survive later
    // scroll/resize repaints. A `src` fallback already resolves
    // to its own URL and needs no rewrite.
    if let Some(dom) = session.dom.as_mut() {
        for reference in &references {
            if !reference.rewrite_src {
                continue;
            }
            if let Some(node) = reference.node {
                if let Err(err) = dom.set_attribute(node, "src", &reference.url) {
                    eprintln!("spiral-renderer: could not record srcset selection on img: {err}");
                }
            }
        }
    }
    // One decoded buffer per distinct URL, shared (Arc)
    // between the store, the cache and every display op
    // that draws it; the store's decoded-byte cap bounds
    // retention across the page (review round 1).
    // Keyed by URL and integrity together: a later
    // element's integrity must judge its own fetch, not
    // inherit an earlier element's verdict for the same URL
    // (review round 2 note).
    let mut decoded: std::collections::HashMap<(String, String), Option<spiral_paint::PaintImage>> =
        std::collections::HashMap::new();
    let client = &session.client;
    for reference in references {
        let url = reference.url.clone();
        let cache_key = (url.clone(), reference.integrity.clone().unwrap_or_default());
        if !decoded.contains_key(&cache_key) {
            let result = match loader
                .fetch_image(client, &url, reference.integrity.as_deref())
                .await
            {
                Ok(loaded) => spiral_imagedecoder::ImageDecoder::new()
                    .decode(&loaded.body)
                    .map_err(|err| err.to_string()),
                Err(refusal) => Err(refusal.to_string()),
            };
            match result {
                Ok(image) => {
                    let paint_image = spiral_paint::PaintImage {
                        width: image.width,
                        height: image.height,
                        rgba: std::sync::Arc::from(image.data),
                    };
                    if images.insert_image(
                        url.clone(),
                        reference.integrity.clone().unwrap_or_default(),
                        paint_image.clone(),
                    ) {
                        decoded.insert(cache_key.clone(), Some(paint_image));
                    } else {
                        eprintln!("spiral-renderer: image {url} skipped: decoded byte cap reached");
                        decoded.insert(cache_key.clone(), None);
                    }
                }
                Err(detail) => {
                    eprintln!("spiral-renderer: image {url} skipped: {detail}");
                    decoded.insert(cache_key.clone(), None);
                }
            }
        }
        if let (Some(node), Some(Some(image))) = (reference.node, decoded.get(&cache_key)) {
            images.sizes.insert(node, (image.width, image.height));
        }
    }
    images
}

/// Download one page's `@font-face` faces (M3-69,
/// ADR 0054) and return them ready to register in Gyre's
/// page registry. Candidates are tried in `src` order:
/// `local(...)` is never honoured (a page supplies font
/// bytes only through this fetch path, never by naming a
/// local file), `format()` hints this engine cannot read
/// (EOT/SVG) skip to the next candidate, and a refused fetch (CSP
/// `font-src`, mixed content, limits, integrity, unparseable
/// bytes — each named in the log) likewise falls through.
/// WOFF and WOFF2 hints are accepted: M3-128 decodes both
/// containers in Gyre's font-bytes path. `data:`
/// candidates decode inline under the same shared budget
/// after the document CSP judges them. Relative URLs
/// resolve against the owning sheet's base, as CSS
/// requires. Fetches go through the caller's
/// `SubresourceLoader`, so fonts spend the same
/// whole-page count/byte/time budget as stylesheets and
/// images (ADR 0044, M3-69).
#[cfg(any(unix, windows))]
async fn load_page_fonts(
    session: &RendererSession,
    requests: &[(spiral_gyre::fonts::FontFaceSource, Url)],
    loader: &mut spiral_browser::subresource::SubresourceLoader,
) -> Vec<spiral_gyre::fonts::WebFontFace> {
    let mut faces = Vec::new();
    for (source, base) in requests {
        let mut downloaded: Option<Vec<u8>> = None;
        for candidate in &source.srcs {
            let Some(reference) = candidate.url.as_deref() else {
                continue;
            };
            if let Some(format) = candidate.format.as_deref() {
                if !matches!(
                    format,
                    "truetype" | "opentype" | "ttf" | "otf" | "woff" | "woff2"
                ) {
                    continue;
                }
            }
            if reference
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("data:")
            {
                // An inline font spends the same budget
                // as a fetched one, and the document CSP
                // judges its `data:` URL under `font-src`
                // before decoding (ADR 0054).
                let allowed = match session.client.security_context() {
                    Some(context) => Url::parse(reference.trim()).is_ok_and(|request| {
                        context
                            .document_headers
                            .csp_allows(
                                spiral_network::policy::CspFetchKind::Font,
                                &context.document_url,
                                &request,
                            )
                            .is_allowed()
                    }),
                    None => true,
                };
                if !allowed {
                    eprintln!(
                        "spiral-renderer: @font-face data: URL for {:?} refused by the document CSP (font-src)",
                        source.family
                    );
                    continue;
                }
                match spiral_browser::slice::decode_data_font(loader, reference.trim()) {
                    Ok(bytes) => {
                        downloaded = Some(bytes);
                        break;
                    }
                    Err(refusal) => {
                        eprintln!(
                            "spiral-renderer: @font-face data: URL for {:?} skipped: {refusal}",
                            source.family
                        );
                    }
                }
                continue;
            }
            let resolved = match Url::parse_with_base(reference.trim(), base) {
                Ok(resolved) => resolved,
                Err(err) => {
                    eprintln!("spiral-renderer: unresolvable @font-face src {reference:?}: {err}");
                    continue;
                }
            };
            let resolved_url = resolved.as_str();
            match spiral_browser::slice::fetch_web_font(
                &session.client,
                loader,
                &resolved_url,
                None,
            )
            .await
            {
                Ok(bytes) => {
                    downloaded = Some(bytes);
                    break;
                }
                Err(refusal) => {
                    eprintln!(
                        "spiral-renderer: @font-face {resolved} for {:?} skipped: {refusal}",
                        source.family
                    );
                }
            }
        }
        if let Some(bytes) = downloaded {
            faces.push(spiral_gyre::fonts::WebFontFace {
                family: source.family.clone(),
                weight: source.weight,
                italic: source.italic,
                bytes: std::sync::Arc::from(bytes.into_boxed_slice()),
                unicode_ranges: source.unicode_ranges.clone(),
            });
        }
    }
    faces
}

/// Whether a MIME essence is a JavaScript MIME type
/// (HTML spec list, classic-script subset). A present but
/// non-JavaScript `Content-Type` refuses the script body
/// (review round 2); an absent header is allowed.
#[cfg(any(unix, windows))]
fn is_javascript_mime(essence: &str) -> bool {
    matches!(
        essence,
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// Fire due page timers until none remain or this stage's
/// fresh `budget` passes, sleeping between pumps for at
/// most the next timer's wait (M3-24).
///
/// The budget is charged per stage (review round 2): the
/// deadline is set here, at stage entry, so time spent
/// fetching scripts or executing script/listener bodies
/// before the stage never counts against it and due
/// timers are not silently dropped. A throwing callback
/// is logged and pumping continues — later timers inside
/// the budget still run. A next timer past the remaining
/// budget returns at once instead of holding the frame.
#[cfg(any(unix, windows))]
async fn pump_page_timers(vortex: &mut Vortex, budget: std::time::Duration) {
    let deadline = std::time::Instant::now() + budget;
    vortex.set_timer_deadline(Some(deadline));
    loop {
        vortex.set_execution_deadline(Some(deadline));
        if let Err(err) = vortex.pump() {
            eprintln!("spiral-renderer: page timer callback failed: {err:?}");
        }
        vortex.set_execution_deadline(None);
        let Some(wait) = vortex.next_timer_in() else {
            return;
        };
        let now = std::time::Instant::now();
        if now >= deadline {
            return;
        }
        let remaining = deadline - now;
        if wait > remaining {
            return;
        }
        let sleep_for = wait.min(std::time::Duration::from_millis(50));
        if sleep_for.is_zero() {
            continue;
        }
        tokio::time::sleep(sleep_for).await;
    }
}

/// The last successfully painted page's render inputs,
/// retained so scroll/resize/find can repaint the same
/// page at a new viewport slice without refetching
/// (M3-53).
#[derive(Debug, Clone)]
struct RetainedPage {
    stylesheet: spiral_fmt::Stylesheet,
    images: spiral_browser::slice::RenderImages,
    layout: spiral_gyre::LayoutNode,
}

/// One tab's page state in this process: the filtered client
/// (with its security-suite state), the parsed DOM, and find
/// state over that DOM.
#[cfg(any(unix, windows))]
struct RendererSession {
    client: Client<BrokerOnlyResolver>,
    dom: Option<spiral_dom::Dom>,
    url: Option<String>,
    final_url: Option<String>,
    /// Current viewport in logical pixels (spawn args,
    /// then `Resize` messages) and display scale.
    viewport: (f32, f32),
    scale: f32,
    /// Current vertical scroll offset in logical pixels.
    scroll_y: f32,
    /// Render inputs of the last painted page.
    retained: Option<RetainedPage>,
    /// The page that started the current page's navigation, if one
    /// did (M3-49). A reload repeats it.
    initiator: Option<String>,
    /// HTTP status of the current page.
    status: u16,
    find: FindSession,
    /// Typed error of the last failed navigation (M3-27):
    /// a bare `NavigateComplete` carries no detail, so the
    /// agent worker asks for this after a failed drive.
    last_navigation_error: Option<McpSessionError>,
    /// Live window form state (M3-55): edited values,
    /// checkedness, selections, focus and caret. Reset on
    /// every adopted page; agent `type_text` also writes
    /// here so paint and window edits agree.
    forms: spiral_paint::FormState,
    /// This tab's web-font registry (M3-69 review fix): one
    /// handle per session, created in `make_session`, so a
    /// same-site tab's navigation cannot replace this tab's
    /// `@font-face` faces. The session key is activated
    /// around this tab's layout/paint/rasterisation.
    web_fonts: spiral_gyre::fonts::WebFontRegistryHandle,
    /// The adopted page's script runtime, retained across
    /// frames (M3-71): post-paint timers and listeners run on
    /// it when the browser pumps. Taken on every document
    /// adoption, so a new page retires the old loop (timers
    /// cleared with the interpreter, listeners dropped with
    /// the registry and DOM handle). `None` until a page with
    /// scripts is adopted.
    page_runtime: Option<RetainedRuntime>,
    /// This tab's browser-mediated storage backend (M3-10):
    /// attached to each page runtime so script storage calls
    /// reach the browser process over the storage channel.
    storage: std::rc::Rc<dyn spiral_vortex::builtins::storage::StorageBackend>,
}

/// The adopted page's retained JS runtime (M3-71): the
/// `Vortex` whose timers/listeners survive first paint, the
/// shared DOM handle they mutate (the same arena the session
/// paints from), the listener registry dispatch reads, and
/// the `document`/`window` JS values event dispatch binds.
/// Dropping the whole value retires the loop.
#[cfg(any(unix, windows))]
struct RetainedRuntime {
    vortex: Vortex,
    dom: std::rc::Rc<std::cell::RefCell<spiral_dom::Dom>>,
    listeners: spiral_vortex::dom_bindings::PageListeners,
    document: JsValue,
    window: JsValue,
    /// The page's fetch/WebSocket host state (M3-90): the
    /// queue the Vortex natives enqueue into, plus every
    /// dialled socket's writer and reader task. Dropped
    /// with the runtime on adoption (tasks aborted in its
    /// `Drop`).
    network: PageNetworkHost,
}

#[cfg(any(unix, windows))]
impl RetainedRuntime {
    /// The live JS wrapper for arena node `id`, built from
    /// the shared arena through Vortex's public lookup, so
    /// host dispatch resolves the same identity-cached
    /// wrapper script lookups see. `None` for unknown ids and
    /// the document root.
    fn live_node(&mut self, id: spiral_dom::NodeId) -> Option<JsValue> {
        self.vortex.live_node(id)
    }
}

/// One event forwarded from a socket's reader task
/// (M3-90): the split reader half is driven to completion
/// on its own task so receiving never cancels mid-frame
/// behind a send; the host drains these at its pump points.
#[cfg(any(unix, windows))]
enum HostWsEvent {
    Message(WebSocketMessage),
    Ended,
    Failed(String),
}

/// The renderer-side host state for one page's fetch/
/// WebSocket queue (M3-90): socket writers, reader tasks,
/// delivered-event bookkeeping. Dropping the host (page
/// retirement) aborts every reader task.
#[cfg(any(unix, windows))]
struct PageNetworkHost {
    queue: PageNetworkQueue,
    writers: HashMap<u64, WebSocketWriter>,
    tasks: HashMap<u64, tokio::task::AbortHandle>,
    sockets: HashMap<u64, JsValue>,
    closed: std::collections::HashSet<u64>,
    events_rx: tokio::sync::mpsc::Receiver<(u64, HostWsEvent)>,
    events_tx: tokio::sync::mpsc::Sender<(u64, HostWsEvent)>,
}

#[cfg(any(unix, windows))]
impl PageNetworkHost {
    fn new(queue: PageNetworkQueue) -> Self {
        let (events_tx, events_rx) = tokio::sync::mpsc::channel(64);
        Self {
            queue,
            writers: HashMap::new(),
            tasks: HashMap::new(),
            sockets: HashMap::new(),
            closed: std::collections::HashSet::new(),
            events_rx,
            events_tx,
        }
    }

    fn spawn_reader(&mut self, id: u64, mut reader: WebSocketReader) {
        let tx = self.events_tx.clone();
        let handle = tokio::spawn(async move {
            loop {
                match reader.recv().await {
                    Ok(Some(message)) => {
                        let last = matches!(message, WebSocketMessage::Close(_));
                        if tx.send((id, HostWsEvent::Message(message))).await.is_err() {
                            break;
                        }
                        if last {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send((id, HostWsEvent::Ended)).await;
                        break;
                    }
                    Err(err) => {
                        let _ = tx.send((id, HostWsEvent::Failed(err.to_string()))).await;
                        break;
                    }
                }
            }
        });
        self.tasks.insert(id, handle.abort_handle());
    }

    fn abort_task(&mut self, id: u64) {
        if let Some(handle) = self.tasks.remove(&id) {
            handle.abort();
        }
    }
}

#[cfg(any(unix, windows))]
impl Drop for PageNetworkHost {
    fn drop(&mut self) {
        for (_, handle) in self.tasks.drain() {
            handle.abort();
        }
    }
}

/// The `Connect` security context for page fetch/WebSocket
/// execution (M3-90): the installed document context with
/// its fetch kind swapped to `Connect` (the document
/// context's own URL and response-header policies carry
/// over, so CSP `connect-src`, mixed content, referrer and
/// partitioning judge exactly as for other subresources).
/// With no (non-navigation) document context installed, a
/// bare document context over `document_url` is synthesised.
#[cfg(any(unix, windows))]
fn connect_context(client: &Client<BrokerOnlyResolver>, document_url: &Url) -> SecurityContext {
    match client.security_context() {
        Some(mut context) if !context.is_navigation => {
            context.fetch_kind = CspFetchKind::Connect;
            context
        }
        _ => {
            let mut context = document_security_context(
                document_url,
                &ResponseSecurityHeaders::default(),
                &[],
                None,
            );
            context.fetch_kind = CspFetchKind::Connect;
            context
        }
    }
}

/// The script-visible response for one completed fetch
/// (M3-90, ADR 0049): `set-cookie` values are never exposed
/// to script, and cross-origin responses expose only
/// CORS-safelisted response headers plus names the response
/// lists in `Access-Control-Expose-Headers` (`*` exposes
/// all non-cookie headers in this subset).
#[cfg(any(unix, windows))]
fn exposed_fetch_response(
    document_url: &Url,
    request_url: &str,
    response: &spiral_network::HttpResponse,
) -> FetchResponseData {
    let final_url = if response.final_url.is_empty() {
        request_url.to_string()
    } else {
        response.final_url.clone()
    };
    let final_parsed = Url::parse(&final_url).unwrap_or_else(|_| document_url.clone());
    let cross_origin = !spiral_network::policy::is_same_origin(document_url, &final_parsed);
    let expose_header = response
        .headers
        .get("access-control-expose-headers")
        .cloned()
        .unwrap_or_default();
    let exposed: std::collections::HashSet<String> = expose_header
        .split(',')
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect();
    let wildcard = exposed.contains("*");
    let mut headers: Vec<(String, String)> = response
        .headers
        .iter()
        .filter_map(|(name, value)| {
            let lower = name.to_ascii_lowercase();
            if lower == "set-cookie" || lower == "set-cookie2" {
                return None;
            }
            if cross_origin
                && !wildcard
                && !spiral_network::policy::is_safelisted_response_header(&lower)
                && !exposed.contains(&lower)
            {
                return None;
            }
            Some((lower, value.clone()))
        })
        .collect();
    headers.sort();
    FetchResponseData {
        status: response.status,
        headers,
        body: response.body.clone(),
        redirected: final_url != request_url,
        url: final_url,
    }
}

/// Deliver one WebSocket event, logging handler failures
/// the way other host dispatch sites do (M3-90, deadline
/// fix round PR #207): the synchronous `on*` /
/// `addEventListener` dispatch runs under a fresh
/// `PAGE_EXEC_BUDGET` execution deadline, set immediately
/// before and cleared immediately after, exactly like
/// every other script dispatch in this renderer — a
/// runaway handler aborts instead of wedging the renderer
/// task, and no other call site in `drain_page_network`
/// is unbounded either (fetch settling and the pump set
/// their own fresh deadlines in the same way).
#[cfg(any(unix, windows))]
fn deliver_ws_event(
    vortex: &mut Vortex,
    queue: &PageNetworkQueue,
    socket: &JsValue,
    event: WebSocketEvent,
    what: &str,
) {
    vortex.set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
    let result = vortex.deliver_websocket_event(queue, socket, event);
    vortex.set_execution_deadline(None);
    if let Err(err) = result {
        eprintln!("spiral-renderer: WebSocket {what} handler failed: {err:?}");
    }
}

/// Drain one page's network queue (M3-90): execute queued
/// fetches through `client` under a `Connect` context,
/// settle their Promises, process WebSocket dial/send/close
/// operations, deliver reader-task events, and pump
/// microtasks between rounds so `.then` chains and event
/// handlers that queue further work are followed — bounded
/// to `MAX_ROUNDS` rounds so a self-chaining fetch loop
/// cannot hold the navigation forever. Every synchronous
/// script invocation in here — fetch Promise settling, the
/// WebSocket handler dispatch in `deliver_ws_event`, and
/// the microtask `pump` — runs under a fresh
/// `PAGE_EXEC_BUDGET` deadline set immediately before it
/// and cleared immediately after (fix round, PR #207), so
/// no handler runs unbounded in any round (the retained
/// pump's outer deadline covers only its first round, and
/// the pump below clears it), while network waits between
/// segments do not consume script budget. Returns whether any
/// work was processed (retained pumps repaint on it).
#[cfg(any(unix, windows))]
async fn drain_page_network(
    client: &Client<BrokerOnlyResolver>,
    vortex: &mut Vortex,
    host: &mut PageNetworkHost,
    document_url: &Url,
) -> bool {
    const MAX_ROUNDS: usize = 64;
    let mut any_progress = false;
    for _round in 0..MAX_ROUNDS {
        let mut progress = false;

        let pending: Vec<PendingFetch> = host.queue.borrow_mut().fetches.drain(..).collect();
        if !pending.is_empty() {
            progress = true;
            any_progress = true;
            let previous = client.security_context();
            client.set_security_context(Some(connect_context(client, document_url)));
            for fetch in pending {
                let request = &fetch.request;
                match client
                    .request_with_headers(
                        &request.method,
                        &request.url,
                        &request.headers,
                        &request.body,
                    )
                    .await
                {
                    Ok(response) => {
                        let data = exposed_fetch_response(document_url, &request.url, &response);
                        // Settling runs script (the resolving
                        // functions and their reactions enqueue
                        // work): bound it like every other
                        // dispatch (fix round, PR #207), set
                        // after the network wait above so the
                        // wait does not consume script budget.
                        vortex.set_execution_deadline(Some(
                            std::time::Instant::now() + PAGE_EXEC_BUDGET,
                        ));
                        let value = vortex.create_fetch_response(data);
                        let settled = vortex.call_value(
                            fetch.resolve.clone(),
                            JsValue::Undefined,
                            vec![value],
                        );
                        vortex.set_execution_deadline(None);
                        if let Err(err) = settled {
                            eprintln!(
                                "spiral-renderer: settling fetch promise for {} failed: {err:?}",
                                request.url
                            );
                        }
                    }
                    Err(err) => {
                        vortex.set_execution_deadline(Some(
                            std::time::Instant::now() + PAGE_EXEC_BUDGET,
                        ));
                        let reason = vortex.fetch_type_error(&err.to_string());
                        let settled = vortex.call_value(
                            fetch.reject.clone(),
                            JsValue::Undefined,
                            vec![reason],
                        );
                        vortex.set_execution_deadline(None);
                        if let Err(call_err) = settled {
                            eprintln!(
                                "spiral-renderer: rejecting fetch promise for {} failed: {call_err:?}",
                                request.url
                            );
                        }
                    }
                }
            }
            client.set_security_context(previous);
        }

        let ops: Vec<WsOp> = host.queue.borrow_mut().ws_ops.drain(..).collect();
        if !ops.is_empty() {
            progress = true;
            any_progress = true;
        }
        for op in ops {
            match op {
                WsOp::Dial {
                    id,
                    url,
                    protocols,
                    socket,
                } => {
                    if host.closed.contains(&id) {
                        continue;
                    }
                    if !protocols.is_empty() {
                        host.closed.insert(id);
                        deliver_ws_event(
                            vortex,
                            &host.queue,
                            &socket,
                            WebSocketEvent::Error(format!(
                                "WebSocket subprotocol negotiation is not supported \
                                 in this subset (requested {protocols:?})"
                            )),
                            "error",
                        );
                        deliver_ws_event(
                            vortex,
                            &host.queue,
                            &socket,
                            WebSocketEvent::Close {
                                code: 1006,
                                reason: String::new(),
                                was_clean: false,
                            },
                            "close",
                        );
                        continue;
                    }
                    if host.queue.borrow().aborted_ws.contains(&id) {
                        host.closed.insert(id);
                        deliver_ws_event(
                            vortex,
                            &host.queue,
                            &socket,
                            WebSocketEvent::Close {
                                code: 1006,
                                reason: String::new(),
                                was_clean: false,
                            },
                            "close",
                        );
                        continue;
                    }
                    host.sockets.insert(id, socket.clone());
                    let previous = client.security_context();
                    client.set_security_context(Some(connect_context(client, document_url)));
                    let dial = client.connect_websocket(&url).await;
                    client.set_security_context(previous);
                    match dial {
                        Ok(ws) => {
                            let (reader, writer) = ws.split();
                            host.writers.insert(id, writer);
                            host.spawn_reader(id, reader);
                            deliver_ws_event(
                                vortex,
                                &host.queue,
                                &socket,
                                WebSocketEvent::Open,
                                "open",
                            );
                        }
                        Err(err) => {
                            host.closed.insert(id);
                            host.sockets.remove(&id);
                            deliver_ws_event(
                                vortex,
                                &host.queue,
                                &socket,
                                WebSocketEvent::Error(err.to_string()),
                                "error",
                            );
                            deliver_ws_event(
                                vortex,
                                &host.queue,
                                &socket,
                                WebSocketEvent::Close {
                                    code: 1006,
                                    reason: String::new(),
                                    was_clean: false,
                                },
                                "close",
                            );
                        }
                    }
                }
                WsOp::Send { id, data } => {
                    if host.closed.contains(&id) {
                        continue;
                    }
                    let send_result = match host.writers.get_mut(&id) {
                        Some(writer) => match &data {
                            WsData::Text(text) => writer.send_text(text).await,
                            WsData::Binary(bytes) => writer.send_binary(bytes).await,
                        },
                        None => Err(spiral_core::Error::Network(
                            "socket is not open".to_string(),
                        )),
                    };
                    if let Err(err) = send_result {
                        eprintln!("spiral-renderer: WebSocket send for socket {id} failed: {err}");
                        host.writers.remove(&id);
                        host.abort_task(id);
                        host.closed.insert(id);
                        if let Some(socket) = host.sockets.get(&id).cloned() {
                            deliver_ws_event(
                                vortex,
                                &host.queue,
                                &socket,
                                WebSocketEvent::Error(err.to_string()),
                                "error",
                            );
                            deliver_ws_event(
                                vortex,
                                &host.queue,
                                &socket,
                                WebSocketEvent::Close {
                                    code: 1006,
                                    reason: String::new(),
                                    was_clean: false,
                                },
                                "close",
                            );
                        }
                    }
                }
                WsOp::Close { id, code, reason } => {
                    if host.closed.contains(&id) {
                        continue;
                    }
                    host.closed.insert(id);
                    let had_writer = host.writers.contains_key(&id);
                    if let Some(mut writer) = host.writers.remove(&id) {
                        if let Err(err) = writer.close().await {
                            eprintln!(
                                "spiral-renderer: WebSocket close frame for socket {id} failed: {err}"
                            );
                        }
                    }
                    host.abort_task(id);
                    if let Some(socket) = host.sockets.get(&id).cloned() {
                        deliver_ws_event(
                            vortex,
                            &host.queue,
                            &socket,
                            WebSocketEvent::Close {
                                code: if had_writer { code } else { 1006 },
                                reason: if had_writer { reason } else { String::new() },
                                was_clean: had_writer,
                            },
                            "close",
                        );
                    }
                }
            }
        }

        while let Ok((id, event)) = host.events_rx.try_recv() {
            progress = true;
            any_progress = true;
            let socket = host.sockets.get(&id).cloned();
            match event {
                HostWsEvent::Message(WebSocketMessage::Text(text)) => {
                    if let Some(socket) = socket {
                        deliver_ws_event(
                            vortex,
                            &host.queue,
                            &socket,
                            WebSocketEvent::Message(WsData::Text(text)),
                            "message",
                        );
                    }
                }
                HostWsEvent::Message(WebSocketMessage::Binary(bytes)) => {
                    if let Some(socket) = socket {
                        deliver_ws_event(
                            vortex,
                            &host.queue,
                            &socket,
                            WebSocketEvent::Message(WsData::Binary(bytes)),
                            "message",
                        );
                    }
                }
                HostWsEvent::Message(WebSocketMessage::Ping(payload)) => {
                    if let Some(writer) = host.writers.get_mut(&id) {
                        if let Err(err) = writer.send_pong(&payload).await {
                            eprintln!(
                                "spiral-renderer: WebSocket pong for socket {id} failed: {err}"
                            );
                        }
                    }
                }
                HostWsEvent::Message(WebSocketMessage::Pong(_)) => {}
                HostWsEvent::Message(WebSocketMessage::Close(parsed)) => {
                    if host.closed.insert(id) {
                        if let Some(mut writer) = host.writers.remove(&id) {
                            if let Err(err) = writer.close().await {
                                eprintln!(
                                    "spiral-renderer: WebSocket close echo for socket {id} failed: {err}"
                                );
                            }
                        }
                        host.abort_task(id);
                        if let Some(socket) = socket {
                            let (code, reason) = parsed.unwrap_or((1005, String::new()));
                            deliver_ws_event(
                                vortex,
                                &host.queue,
                                &socket,
                                WebSocketEvent::Close {
                                    code,
                                    reason,
                                    was_clean: true,
                                },
                                "close",
                            );
                        }
                    }
                }
                HostWsEvent::Ended => {
                    if host.closed.insert(id) {
                        host.writers.remove(&id);
                        host.abort_task(id);
                        if let Some(socket) = socket {
                            deliver_ws_event(
                                vortex,
                                &host.queue,
                                &socket,
                                WebSocketEvent::Close {
                                    code: 1006,
                                    reason: String::new(),
                                    was_clean: false,
                                },
                                "close",
                            );
                        }
                    }
                }
                HostWsEvent::Failed(message) => {
                    if host.closed.insert(id) {
                        host.writers.remove(&id);
                        host.abort_task(id);
                        if let Some(socket) = socket {
                            deliver_ws_event(
                                vortex,
                                &host.queue,
                                &socket,
                                WebSocketEvent::Error(message),
                                "error",
                            );
                            deliver_ws_event(
                                vortex,
                                &host.queue,
                                &socket,
                                WebSocketEvent::Close {
                                    code: 1006,
                                    reason: String::new(),
                                    was_clean: false,
                                },
                                "close",
                            );
                        }
                    }
                }
            }
        }

        if !progress {
            break;
        }
        // Microtasks queued by the handlers above run under
        // their own fresh budget (fix round, PR #207), never
        // an inherited or already-expired outer deadline.
        vortex.set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
        if let Err(err) = vortex.pump() {
            eprintln!("spiral-renderer: page network pump failed: {err:?}");
        }
        vortex.set_execution_deadline(None);
    }
    any_progress
}

/// Fingerprint of the rendered tree for change detection
/// (M3-71 fix round): `Vortex::pump` reports only timer
/// firings, so a pump whose only work was microtasks
/// (a promise reaction or `queueMicrotask` callback queued
/// by a click listener) looks idle while it mutated the
/// arena. Comparing this fingerprint across a pump is how
/// the renderer notices that work without a Vortex API for
/// microtask activity. `Dom` has no `PartialEq`, so the
/// fingerprint formats each rendered node's public record
/// (tag, attributes, children, text) in document order,
/// plus the root and node count; mutations outside the
/// rendered tree (detached nodes, template contents) do
/// not affect the presented frame and need no repaint.
#[cfg(any(unix, windows))]
fn dom_fingerprint(dom: &spiral_dom::Dom) -> String {
    let mut out = format!("count={};", dom.node_count());
    for (id, depth) in dom.descendants(dom.root) {
        out.push_str(&format!("{id}@{depth}={:?};", dom.get_node(id)));
    }
    out
}

/// Map a session error to its wire form (M3-27) so the
/// browser reconstructs the identical variant and message.
#[cfg(any(unix, windows))]
fn agent_error_from_session(err: McpSessionError) -> AgentError {
    let (kind, status, url, detail) = match err {
        McpSessionError::Network(detail) | McpSessionError::InvalidConfig(detail) => {
            (AgentErrorKind::Network, 0, String::new(), detail)
        }
        McpSessionError::Load {
            cause,
            host,
            detail,
        } => (AgentErrorKind::Load(cause), 0, host, detail),
        McpSessionError::Download { url, filename } => (AgentErrorKind::Download, 0, url, filename),
        McpSessionError::BadStatus(status, url) => {
            (AgentErrorKind::BadStatus, status, url, String::new())
        }
        McpSessionError::Parse(url, detail) => (AgentErrorKind::Parse, 0, url, detail),
        McpSessionError::NoPage => (AgentErrorKind::NoPage, 0, String::new(), String::new()),
        McpSessionError::NoMatch(detail) => (AgentErrorKind::NoMatch, 0, String::new(), detail),
        McpSessionError::BadSelector(detail) => {
            (AgentErrorKind::BadSelector, 0, String::new(), detail)
        }
    };
    AgentError {
        kind,
        status,
        url,
        detail,
    }
}

/// Outcome of a renderer navigation (M3-37): committed in
/// this renderer, or stopped at a cross-origin redirect for
/// the browser to swap to the destination site's renderer.
enum NavigateOutcome {
    Committed(usize),
    CrossSiteRedirect {
        target: String,
        redirecting_url: String,
        hops: u8,
    },
}

enum NavigationFetch {
    Response(spiral_network::StreamingResponse),
    CrossSiteRedirect {
        target: String,
        redirecting_url: String,
        hops: u8,
    },
}

enum WindowPostLoopStop {
    Redirect(WindowPostOutcome),
    Error(McpSessionError),
}

/// Outcome of a window POST (M3-55 round 2): adopted in
/// this renderer, or stopped at a cross-site redirect for
/// the browser to drive onward.
enum WindowPostOutcome {
    Adopted,
    Redirect {
        url: String,
        post_replay: bool,
        body: String,
    },
}

fn site_of(url: &Url) -> Option<spiral_network::Origin> {
    spiral_network::Origin::parse(&url.to_string())
        .map(|origin| spiral_network::psl::site_for_origin(&origin))
}

impl RendererSession {
    /// Activate this session's web-font registry on this
    /// thread (M3-69 review fix): style resolution (and the
    /// shaped-width/extents lookups it drives) resolves this
    /// tab's families while active. Returns the displaced
    /// activation; restore it with
    /// `spiral_gyre::fonts::end_web_font_session`.
    fn activate_web_fonts(&self) -> u64 {
        spiral_gyre::fonts::begin_web_font_session(self.web_fonts.session())
    }

    /// Render one viewport frame with this session's
    /// registry active (M3-69 review fix): layout, paint and
    /// rasterisation all resolve this tab's faces, whatever
    /// another same-site tab registered meanwhile.
    fn render_frame_view(
        &self,
        dom: &spiral_dom::Dom,
        stylesheet: &spiral_fmt::Stylesheet,
        images: &spiral_browser::slice::RenderImages,
        view: &spiral_browser::slice::PageView,
    ) -> spiral_browser::slice::SliceResult<spiral_browser::slice::RenderedFrame> {
        let previous = self.activate_web_fonts();
        let rendered = spiral_browser::slice::render_dom_frame_view(dom, stylesheet, images, view);
        spiral_gyre::fonts::end_web_font_session(previous);
        rendered
    }

    /// Fetch and parse `url` under the security-policy suite
    /// (M3-22): a navigation context first (HSTS/filter per
    /// hop), then — after a successful parse — the document
    /// context from response headers + `<meta>` policies for
    /// subsequent fetches through this client. A server's error
    /// page is a page (M3-59). Failures, and responses that are
    /// files, leave the previous page in place and report `Err`.
    async fn navigate(
        &mut self,
        url: &str,
        initiator: Option<&str>,
        max_redirects: u8,
    ) -> Result<NavigateOutcome, McpSessionError> {
        // Snapshot the previous document context: the inner
        // navigation installs a navigation context before
        // fetching, and every failure (or cross-origin swap)
        // must restore the context that belongs to the DOM it
        // leaves current (review round 2) — otherwise later
        // subresource fetches inherit the failed URL's empty
        // navigation context instead of the retained page's
        // policies.
        let previous_context = self.client.security_context();
        match self
            .navigate_inner(url, initiator, usize::from(max_redirects))
            .await
        {
            Ok(NavigateOutcome::Committed(bytes)) => {
                self.last_navigation_error = None;
                Ok(NavigateOutcome::Committed(bytes))
            }
            Ok(redirect @ NavigateOutcome::CrossSiteRedirect { .. }) => {
                self.client.set_security_context(previous_context);
                self.last_navigation_error = None;
                Ok(redirect)
            }
            Err(err) => {
                self.client.set_security_context(previous_context);
                self.last_navigation_error = Some(err.clone());
                Err(err)
            }
        }
    }

    async fn navigate_inner(
        &mut self,
        url: &str,
        initiator: Option<&str>,
        max_redirects: usize,
    ) -> Result<NavigateOutcome, McpSessionError> {
        let parsed = Url::parse(url).map_err(|err| McpSessionError::Network(err.to_string()))?;
        let mut context = navigation_security_context(&parsed);
        // An initiator that does not parse fails the navigation:
        // dropping it would read as "typed address" and send more.
        context.navigation_initiator = initiator
            .map(Url::parse)
            .transpose()
            .map_err(|err| McpSessionError::Network(err.to_string()))?;
        self.client.set_security_context(Some(context));
        let previous_redirects = self.client.max_redirects();
        self.client.set_max_redirects(0);
        let fetched = self.fetch_navigation_response(&parsed, max_redirects).await;
        // Restore the client's redirect budget before reading the
        // document and running page scripts so external <script> /
        // subresource fetches can follow bounded redirects under the
        // document policy.
        self.client.set_max_redirects(previous_redirects);
        let mut response = match fetched? {
            NavigationFetch::Response(resp) => resp,
            NavigationFetch::CrossSiteRedirect {
                target,
                redirecting_url,
                hops,
            } => {
                return Ok(NavigateOutcome::CrossSiteRedirect {
                    target,
                    redirecting_url,
                    hops,
                });
            }
        };
        let final_url = response.final_url().to_string();
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let document = read_document(&mut response)
            .await
            .map_err(|err| McpSessionError::from_document(url, err))?;
        let dom = document.dom;
        let final_parsed = Url::parse(&final_url).unwrap_or(parsed);
        let bundle = ResponseSecurityHeaders::collect(&headers);
        let meta = spiral_fmt::extract_meta_policies(&dom);
        self.client
            .set_security_context(Some(document_security_context(
                &final_parsed,
                &bundle,
                &meta.csp_policies,
                meta.referrer_policy.as_deref(),
            )));
        // Page scripts run here, in this process, against
        // the parsed DOM (M3-24): the shared handle lets the
        // Vortex live bindings mutate the arena that layout
        // (in `serve_navigation`) then renders.
        let dom_handle = Rc::new(RefCell::new(dom));
        self.run_page_scripts(&dom_handle, &final_parsed).await;
        // Clone, not drain (M3-71): when the page has scripts
        // the retained runtime keeps this same arena as its
        // live DOM across frames; draining it here would
        // leave the retained `Vortex` bound to an empty
        // document. The session snapshot and the arena are
        // re-synced around every retained pump/dispatch.
        self.dom = Some(dom_handle.borrow().clone());
        self.url = Some(url.to_string());
        self.final_url = Some(final_url);
        self.initiator = self
            .client
            .security_context()
            .and_then(|ctx| ctx.navigation_initiator)
            .map(|u| u.to_string());
        self.status = response.status();
        self.find.clear();
        self.forms = spiral_paint::FormState::default();
        Ok(NavigateOutcome::Committed(document.bytes))
    }

    async fn fetch_navigation_response(
        &mut self,
        parsed: &Url,
        max_redirects: usize,
    ) -> Result<NavigationFetch, McpSessionError> {
        let mut current = parsed.clone();
        let mut redirects = 0usize;
        loop {
            let current_str = current.to_string();
            if let Some(upgraded) = self.client.hsts_upgrade_target(&current_str) {
                if spiral_browser::site_key(&upgraded) != spiral_browser::site_key(&current_str) {
                    redirects += 1;
                    if redirects > max_redirects {
                        return Err(McpSessionError::Network(format!(
                            "too many redirects (max 5) for {current_str}"
                        )));
                    }
                    return Ok(NavigationFetch::CrossSiteRedirect {
                        target: upgraded,
                        redirecting_url: current_str,
                        hops: redirects.min(u8::MAX as usize) as u8,
                    });
                }
            }
            let mut resp = self.client.get_streaming(&current_str).await?;
            if matches!(resp.status(), 301 | 302 | 303 | 307 | 308) {
                if let Some(location) = resp.headers().get("location").cloned() {
                    let next = Url::parse_with_base(&location, &current).map_err(|e| {
                        McpSessionError::Network(format!(
                            "invalid redirect Location {location:?}: {e}"
                        ))
                    })?;
                    if !matches!(next.scheme(), "http" | "https") {
                        return Err(McpSessionError::Network(format!(
                            "redirect to unsupported scheme {:?}",
                            next.scheme()
                        )));
                    }
                    // Drain the 3xx body so the connection
                    // returns to the pool without touching the
                    // redirect destination.
                    while resp.next_chunk().await?.is_some() {}
                    redirects += 1;
                    if redirects > max_redirects {
                        return Err(McpSessionError::Network(format!(
                            "too many redirects (max 5) for {current_str}"
                        )));
                    }
                    let next_str = next.to_string();
                    if spiral_browser::site_key(&next_str) != spiral_browser::site_key(&current_str)
                    {
                        return Ok(NavigationFetch::CrossSiteRedirect {
                            target: next_str,
                            redirecting_url: current_str,
                            hops: redirects.min(u8::MAX as usize) as u8,
                        });
                    }
                    current = next;
                    continue;
                }
            }
            return Ok(NavigationFetch::Response(resp));
        }
    }

    /// Fetch one external script's text through this
    /// session's client (brokered, filtered, and under the
    /// document security context — M3-24/M3-45). `None`
    /// (logged) on any failure or oversize body: a failed
    /// script fetch never fails the navigation.
    async fn fetch_script_text(&self, url: &str, integrity: Option<&str>) -> Option<String> {
        let mut response = match self.client.get_streaming(url).await {
            Ok(response) => response,
            Err(err) => {
                eprintln!("spiral-renderer: script fetch {url} failed: {err}");
                return None;
            }
        };
        let status = response.status();
        if !(200..300).contains(&status) {
            eprintln!("spiral-renderer: script fetch {url} answered status {status}");
            return None;
        }
        // A present Content-Type must be a JavaScript MIME
        // type (review round 2): HTML or JSON served as a
        // script does not execute.
        let headers = response.headers().clone();
        if let Some(content_type) = headers.get("content-type") {
            let essence = content_type
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if !is_javascript_mime(&essence) {
                eprintln!("spiral-renderer: script {url} served as {essence:?}; skipping");
                return None;
            }
        }
        let mut body: Vec<u8> = Vec::new();
        loop {
            match response.next_chunk().await {
                Ok(Some(chunk)) => {
                    body.extend_from_slice(&chunk);
                    if body.len() > MAX_SCRIPT_BYTES {
                        eprintln!(
                            "spiral-renderer: script {url} exceeds the {MAX_SCRIPT_BYTES}-byte cap; skipping"
                        );
                        return None;
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    eprintln!("spiral-renderer: script fetch {url} failed mid-body: {err}");
                    return None;
                }
            }
        }
        // Subresource Integrity (review round 2): a
        // present integrity attribute must match the body
        // (sha256 tokens, per `sri_matches`).
        if let Some(integrity) = integrity.filter(|value| !value.trim().is_empty()) {
            if !sri_matches(integrity, &body) {
                eprintln!("spiral-renderer: script {url} failed its integrity check; skipping");
                return None;
            }
        }
        Some(String::from_utf8_lossy(&body).into_owned())
    }

    /// Fetch and evaluate an ES module graph rooted at `(entry_url, entry_source)`
    /// in post-order (dependencies before importers), checking CSP on every
    /// dependency URL.
    async fn run_module_graph(
        &self,
        vortex: &mut Vortex,
        entry_url: &str,
        entry_source: String,
        document_url: &Url,
        headers: &ResponseSecurityHeaders,
    ) {
        let mut sources: HashMap<String, String> = HashMap::new();
        let mut deps_map: HashMap<String, Vec<String>> = HashMap::new();
        let mut queue: std::collections::VecDeque<(String, Option<String>)> =
            std::collections::VecDeque::new();
        sources.insert(entry_url.to_string(), entry_source);
        queue.push_back((entry_url.to_string(), None));

        while let Some((mod_url, _)) = queue.pop_front() {
            let Some(src) = sources.get(&mod_url) else {
                continue;
            };
            let imports = match Vortex::parse_module_imports(src) {
                Ok(list) => list,
                Err(err) => {
                    eprintln!("spiral-renderer: module parse {mod_url} failed: {err:?}");
                    return;
                }
            };
            let Ok(base) = Url::parse(&mod_url) else {
                continue;
            };
            let mut resolved_deps = Vec::new();
            for spec in imports {
                let Ok(dep_url) = Url::parse_with_base(&spec, &base) else {
                    eprintln!("spiral-renderer: unresolvable module specifier {spec:?}");
                    return;
                };
                let dep_str = dep_url.as_str();
                resolved_deps.push(dep_str.clone());
                if sources.contains_key(&dep_str) {
                    continue;
                }
                let verdict = headers.csp_allows(CspFetchKind::ScriptElem, document_url, &dep_url);
                if !verdict.is_allowed() {
                    eprintln!("spiral-renderer: module {dep_str} blocked by CSP ({verdict:?})");
                    return;
                }
                let Some(dep_src) = self.fetch_script_text(&dep_str, None).await else {
                    return;
                };
                sources.insert(dep_str.clone(), dep_src);
                queue.push_back((dep_str, None));
            }
            deps_map.insert(mod_url, resolved_deps);
        }

        // Post-order traversal with cycle guard.
        let mut post_order = Vec::new();
        let mut state: HashMap<String, u8> = HashMap::new(); // 1 = visiting, 2 = done
        let mut stack: Vec<(String, bool)> = vec![(entry_url.to_string(), false)];
        while let Some((url, post)) = stack.pop() {
            if post {
                if state.get(&url).copied() != Some(2) {
                    state.insert(url.clone(), 2);
                    post_order.push(url);
                }
                continue;
            }
            if state.contains_key(&url) {
                continue;
            }
            state.insert(url.clone(), 1);
            stack.push((url.clone(), true));
            if let Some(deps) = deps_map.get(&url) {
                for dep in deps.iter().rev() {
                    if !state.contains_key(dep) {
                        stack.push((dep.clone(), false));
                    }
                }
            }
        }

        for mod_url in post_order {
            let Some(src) = sources.get(&mod_url) else {
                continue;
            };
            let Ok(base) = Url::parse(&mod_url) else {
                continue;
            };
            vortex.set_timer_deadline(Some(std::time::Instant::now() + PAGE_TIMER_BUDGET));
            vortex.set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
            let res = vortex.execute_module(&mod_url, src, &|spec| {
                Url::parse_with_base(spec, &base).ok().map(|u| u.as_str())
            });
            vortex.set_execution_deadline(None);
            if let Err(err) = res {
                eprintln!("spiral-renderer: module {mod_url} failed: {err:?}");
                break;
            }
        }
    }

    async fn run_single_script(
        &self,
        vortex: &mut Vortex,
        script: &PageScript,
        final_url: &Url,
        headers: &ResponseSecurityHeaders,
    ) {
        let (script_url, source) = match &script.kind {
            PageScriptKind::Inline { source, nonce } => {
                let verdict = headers.csp_allows_inline(
                    CspFetchKind::ScriptElem,
                    source.as_bytes(),
                    nonce.as_deref(),
                );
                if !verdict.is_allowed() {
                    eprintln!("spiral-renderer: inline script blocked by CSP ({verdict:?})");
                    return;
                }
                (
                    format!("{}#inline-{}", final_url.as_str(), script.node_id),
                    source.clone(),
                )
            }
            PageScriptKind::External {
                resolved,
                integrity,
            } => {
                let Ok(target) = Url::parse(resolved) else {
                    return;
                };
                let verdict = headers.csp_allows(CspFetchKind::ScriptElem, final_url, &target);
                if !verdict.is_allowed() {
                    eprintln!("spiral-renderer: script {resolved} blocked by CSP ({verdict:?})");
                    return;
                }
                let Some(text) = self.fetch_script_text(resolved, integrity.as_deref()).await
                else {
                    return;
                };
                (resolved.clone(), text)
            }
        };
        if script.is_module {
            self.run_module_graph(vortex, &script_url, source, final_url, headers)
                .await;
        } else {
            vortex.set_timer_deadline(Some(std::time::Instant::now() + PAGE_TIMER_BUDGET));
            vortex.set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
            if let Err(err) = vortex.execute(&source) {
                eprintln!("spiral-renderer: page script failed: {err:?}");
            }
            vortex.set_execution_deadline(None);
        }
    }

    /// Run the document's page scripts against its DOM (M3-24, M3-45):
    /// immediate/async classic scripts in document order (draining
    /// dynamically inserted scripts), then deferred classic and
    /// `type="module"` scripts in document order, then `DOMContentLoaded`,
    /// timers, `load`, `window.onload`, and `<body onload>`.
    async fn run_page_scripts(&mut self, dom: &PageDom, final_url: &Url) {
        // Adoption retires the previous page's retained loop
        // (M3-71) before anything else: a scriptless page
        // early-returns below and must not leave the old
        // runtime pumping. The fresh runtime (if any) is
        // installed at the end of a scripted load.
        self.page_runtime = None;
        let mut seen = std::collections::HashSet::new();
        let initial = {
            let arena = dom.borrow();
            collect_page_scripts(&arena, final_url, &mut seen)
        };
        if initial.is_empty()
            && !dom
                .borrow()
                .descendants_by_tag(dom.borrow().root, "body")
                .iter()
                .any(|&id| dom.borrow().has_attribute(id, "onload"))
        {
            return;
        }
        let Some(context) = self.client.security_context() else {
            return;
        };
        let headers = context.document_headers.clone();
        let mut vortex = Vortex::new();
        if let Err(err) = vortex.init() {
            eprintln!("spiral-renderer: script runtime init failed: {err:?}");
            return;
        }
        let listeners = new_listener_registry();
        let (document, window) = vortex.attach_page_dom(Rc::clone(dom), Rc::clone(&listeners));
        // Page fetch/WebSocket host queue (M3-90): the Vortex
        // natives enqueue into it; the drains below execute
        // the work through this session's client under a
        // Connect context at each script-stage boundary.
        let network_queue = new_page_network_queue();
        vortex.attach_page_network(Rc::clone(&network_queue), &final_url.as_str());
        vortex.attach_page_storage(std::rc::Rc::clone(&self.storage));
        let mut network = PageNetworkHost::new(Rc::clone(&network_queue));
        let eval_allowed = headers.csp_policies().iter().all(csp_allows_eval);
        vortex.set_eval_allowed(eval_allowed);

        let mut deferred = Vec::new();
        let mut immediate: std::collections::VecDeque<PageScript> = initial
            .into_iter()
            .filter_map(|s| {
                if s.is_defer && !s.is_async {
                    deferred.push(s);
                    None
                } else {
                    Some(s)
                }
            })
            .collect();

        while let Some(script) = immediate.pop_front() {
            self.run_single_script(&mut vortex, &script, final_url, &headers)
                .await;
            drain_page_network(&self.client, &mut vortex, &mut network, final_url).await;
            let added = {
                let arena = dom.borrow();
                collect_page_scripts(&arena, final_url, &mut seen)
            };
            for s in added {
                if s.is_defer && !s.is_async {
                    deferred.push(s);
                } else {
                    immediate.push_back(s);
                }
            }
        }

        for script in &deferred {
            self.run_single_script(&mut vortex, script, final_url, &headers)
                .await;
            drain_page_network(&self.client, &mut vortex, &mut network, final_url).await;
        }

        // Drain any scripts dynamically inserted by deferred/module scripts.
        loop {
            let added = {
                let arena = dom.borrow();
                collect_page_scripts(&arena, final_url, &mut seen)
            };
            if added.is_empty() {
                break;
            }
            for s in &added {
                self.run_single_script(&mut vortex, s, final_url, &headers)
                    .await;
                drain_page_network(&self.client, &mut vortex, &mut network, final_url).await;
            }
        }

        for (target, ty, value) in [
            ("document", "DOMContentLoaded", &document),
            ("window", "DOMContentLoaded", &window),
        ] {
            vortex.set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
            if let Err(err) = dispatch_page_event(&mut vortex, &listeners, target, ty, value) {
                eprintln!("spiral-renderer: {ty} listener failed: {err:?}");
            }
            vortex.set_execution_deadline(None);
        }
        drain_page_network(&self.client, &mut vortex, &mut network, final_url).await;
        pump_page_timers(&mut vortex, PAGE_TIMER_BUDGET).await;
        drain_page_network(&self.client, &mut vortex, &mut network, final_url).await;
        vortex.set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
        if let Err(err) = dispatch_page_event(&mut vortex, &listeners, "window", "load", &window) {
            eprintln!("spiral-renderer: load listener failed: {err:?}");
        }
        vortex.set_execution_deadline(None);
        let onload = match &window {
            JsValue::Object(obj) => obj.get("onload"),
            _ => None,
        };
        if let Some(handler @ (JsValue::Function(_) | JsValue::Object(_))) = onload {
            let event = spiral_vortex::value::object::JsObject::new("Event");
            event.set("type", JsValue::String("load".to_string()));
            event.set("target", window.clone());
            event.set("currentTarget", window.clone());
            event.set("bubbles", JsValue::Bool(false));
            vortex.set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
            if let Err(err) =
                vortex.call_value(handler, window.clone(), vec![JsValue::Object(event)])
            {
                eprintln!("spiral-renderer: window.onload handler failed: {err:?}");
            }
            vortex.set_execution_deadline(None);
        }
        // `<body onload="...">` content attribute (gated by CSP `script-src-attr`).
        let body_onload = {
            let arena = dom.borrow();
            arena
                .descendants_by_tag(arena.root, "body")
                .first()
                .and_then(|&id| arena.get_attribute(id, "onload").map(str::to_string))
        };
        if let Some(code) = body_onload {
            let verdict =
                headers.csp_allows_inline(CspFetchKind::ScriptAttr, code.as_bytes(), None);
            if verdict.is_allowed() {
                vortex.set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
                if let Err(err) = vortex.execute(&code) {
                    eprintln!("spiral-renderer: body onload failed: {err:?}");
                }
                vortex.set_execution_deadline(None);
            } else {
                eprintln!("spiral-renderer: body onload blocked by CSP ({verdict:?})");
            }
        }
        pump_page_timers(&mut vortex, PAGE_TIMER_BUDGET).await;
        drain_page_network(&self.client, &mut vortex, &mut network, final_url).await;

        // Retain the live runtime for post-first-paint pumps
        // (M3-71): the page's timers and listeners keep running
        // on this `Vortex` across frames until the next
        // adoption retires it. The initial pumps above already
        // fired everything due during load; what remains is
        // scheduled for after presentation.
        self.page_runtime = Some(RetainedRuntime {
            vortex,
            dom: Rc::clone(dom),
            listeners,
            document,
            window,
            network,
        });
    }

    fn require_dom(&self) -> Result<&spiral_dom::Dom, McpSessionError> {
        self.dom.as_ref().ok_or(McpSessionError::NoPage)
    }

    fn agent_snapshot(&self, max_chars: Option<usize>) -> Result<String, McpSessionError> {
        let dom = self.require_dom()?;
        Ok(snapshot_text_of(dom, self.url.as_deref(), max_chars))
    }

    fn agent_signals(&self) -> Result<AgentPageSignals, McpSessionError> {
        let dom = self.require_dom()?;
        let page_url = self
            .final_url
            .as_deref()
            .or(self.url.as_deref())
            .ok_or(McpSessionError::NoPage)?;
        let redirect_observed = match (&self.url, &self.final_url) {
            (Some(requested), Some(final_url)) => requested != final_url,
            _ => false,
        };
        let signals = page_signals_for(dom, page_url, redirect_observed)?;
        Ok(AgentPageSignals {
            origin_host: signals.origin_host,
            origin_https: signals.origin_https,
            forms: signals
                .forms
                .into_iter()
                .map(|form| AgentFormSignal {
                    action_host: form.action_host,
                    has_password_field: form.has_password_field,
                    has_payment_field: form.has_payment_field,
                    field_count: form.field_count,
                    method_post: form.method_post,
                })
                .collect(),
            redirect_chain_len: signals.redirect_chain_len,
        })
    }

    fn agent_attribute(
        &self,
        selector: &str,
        name: &str,
    ) -> Result<Option<String>, McpSessionError> {
        let dom = self.require_dom()?;
        let id = find_first(dom, selector)?;
        Ok(dom.get_attribute(id, name).map(str::to_string))
    }

    fn agent_click(&mut self, selector: &str) -> Result<String, McpSessionError> {
        let id = {
            let dom = self.require_dom()?;
            find_first(dom, selector)?
        };
        let dom = self.dom.as_mut().expect("dom checked above");
        apply_click(dom, id, selector)
    }

    fn agent_type_text(&mut self, selector: &str, text: &str) -> Result<String, McpSessionError> {
        let id = {
            let dom = self.require_dom()?;
            find_first(dom, selector)?
        };
        let dom = self.dom.as_mut().expect("dom checked above");
        let result = apply_type(dom, id, selector, text);
        if result.is_ok() {
            // Keep live form state in step (M3-55) so paint
            // shows the agent-typed value as an edit.
            self.forms.values.insert(id, text.to_string());
        }
        result
    }

    /// Resolve a form's submission plan without fetching
    /// (M3-27 review round 1): GET submissions are driven
    /// by the browser as real navigations (the broker
    /// grant covers the fetch); POSTs use `agent_submit_post`.
    /// Returns `(method, target_url, encoded_fields)`.
    fn agent_prepare_submit(
        &self,
        selector: &str,
    ) -> Result<(String, String, String), McpSessionError> {
        let dom = self.require_dom()?;
        let id = find_first(dom, selector)?;
        if dom.get_tag(id) != Some("form") {
            return Err(McpSessionError::BadSelector(format!(
                "{selector:?} matched a non-form element"
            )));
        }
        let action_raw = dom
            .get_attribute(id, "action")
            .map(str::to_string)
            .unwrap_or_default();
        let method = dom
            .get_attribute(id, "method")
            .unwrap_or("get")
            .to_ascii_lowercase();
        let fields = form_fields(dom, id);
        let current = self
            .final_url
            .as_deref()
            .or(self.url.as_deref())
            .ok_or(McpSessionError::NoPage)?;
        let target = resolve_url(current, &action_raw)?;
        // `form-action` verdict for BOTH methods (review
        // round 2): GET plans are driven by the browser as
        // navigations (which never check form-action), so
        // the submitting document's policies — every header
        // plus `<meta>` policy in the installed context —
        // are judged here before any fetch. POSTs re-check
        // identically through the client's Form fetch kind.
        self.check_form_action(&target)?;
        Ok((method, target, form_encode(&fields)))
    }

    /// POST a prepared form body through this session's
    /// client and adopt the response as the current page.
    /// Returns `(message, page_url, title)`; the submitted
    /// target is also the final URL (the buffered client
    /// path does not report redirect finals, as before).
    ///
    /// Policy handling (review round 1): the submission is
    /// judged by `form-action` against the submitting
    /// document's policies — not by the previous document's
    /// `script-src` subresource context it would otherwise
    /// inherit from the installed document context (the
    /// context's fetch kind is swapped to `Form` for the
    /// POST and restored on failure). On success the
    /// response's own document context (headers and
    /// `<meta>` policies) is installed and its scripts run,
    /// exactly as `navigate` does for a GET page.
    async fn agent_submit_post(
        &mut self,
        target: &str,
        encoded: &str,
    ) -> Result<(String, String, String), McpSessionError> {
        self.submit_post_core(target, encoded).await
    }

    /// Shared POST-and-adopt core for agent and window
    /// submissions (M3-55): fetch, parse, run scripts, and
    /// adopt the response as the current page (retained
    /// render inputs dropped; the caller repaints).
    async fn submit_post_core(
        &mut self,
        target: &str,
        encoded: &str,
    ) -> Result<(String, String, String), McpSessionError> {
        let target_url = Url::parse(target).map_err(|e| McpSessionError::Network(e.to_string()))?;
        // Swap the installed document context's fetch kind
        // to Form for the POST: the client then applies the
        // `form-action` chain (not `script-src`) and reports
        // a subresource purpose to the broker. The previous
        // context is restored on any failure below.
        let previous_context = self
            .client
            .security_context()
            .ok_or(McpSessionError::NoPage)?;
        let initiator_url = previous_context.document_url.to_string();
        let mut form_context = previous_context.clone();
        form_context.fetch_kind = spiral_network::policy::CspFetchKind::Form;
        self.client.set_security_context(Some(form_context));
        let response = match self.client.post(target, encoded.as_bytes()).await {
            Ok(response) => response,
            Err(err) => {
                self.client.set_security_context(Some(previous_context));
                return Err(err.into());
            }
        };
        match self
            .adopt_post_response(target, &target_url, response, initiator_url)
            .await
        {
            Ok(adopted) => Ok(adopted),
            Err(err) => {
                self.client.set_security_context(Some(previous_context));
                Err(err)
            }
        }
    }

    /// Adopt a POST response as the current page (shared by
    /// agent and window submissions): parse, install its
    /// document context, run its scripts, replace the DOM.
    /// On a document error nothing is adopted (the caller
    /// restores the previous context).
    async fn adopt_post_response(
        &mut self,
        target: &str,
        target_url: &Url,
        response: spiral_core::HttpResponse,
        initiator_url: String,
    ) -> Result<(String, String, String), McpSessionError> {
        let headers: Vec<(String, String)> = response
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let dom = document_from_response(response.status, &response.headers, &response.body)
            .map_err(|err| McpSessionError::from_document(target, err))?;
        let bundle = ResponseSecurityHeaders::collect(&headers);
        let meta = spiral_fmt::extract_meta_policies(&dom);
        self.client
            .set_security_context(Some(document_security_context(
                target_url,
                &bundle,
                &meta.csp_policies,
                meta.referrer_policy.as_deref(),
            )));
        let dom_handle = Rc::new(RefCell::new(dom));
        self.run_page_scripts(&dom_handle, target_url).await;
        // Clone, not drain (M3-71): see `navigate_inner`.
        self.dom = Some(dom_handle.borrow().clone());
        // The retained render inputs describe the previous
        // page now; drop them so a later scroll/resize
        // repaints nothing stale (M3-53 round 1).
        self.retained = None;
        self.scroll_y = 0.0;
        self.forms = spiral_paint::FormState::default();
        self.last_navigation_error = None;
        self.initiator = Some(initiator_url);
        self.url = Some(target.to_string());
        self.final_url = Some(target.to_string());
        self.status = response.status;
        self.find.clear();
        Ok((
            format!("submitted; now on {target}{}", status_note(response.status)),
            target.to_string(),
            self.document_title(),
        ))
    }

    /// Window POST submission in the destination renderer
    /// (M3-55 round 2): navigation-purpose fetch under the
    /// submitting document's policy context (carried by the
    /// plan), redirects handled manually so same-site hops
    /// stay in this renderer with truthful final URLs and
    /// cross-site hops hand back to the browser.
    async fn window_submit_post_core(
        &mut self,
        plan: &WindowSubmitPlan,
    ) -> Result<WindowPostOutcome, McpSessionError> {
        let source_doc =
            Url::parse(&plan.source_url).map_err(|e| McpSessionError::Network(e.to_string()))?;
        let previous_context = self.client.security_context();
        let previous_redirects = self.client.max_redirects();
        let mut headers: Vec<(String, String)> = plan
            .csp_policies
            .iter()
            .map(|value| ("content-security-policy".to_string(), value.clone()))
            .collect();
        if let Some(referrer) = &plan.referrer_policy {
            headers.push(("referrer-policy".to_string(), referrer.clone()));
        }
        let bundle = ResponseSecurityHeaders::collect(&headers);
        let mut context = document_security_context(&source_doc, &bundle, &[], None);
        // Navigation purpose (broker LNA/chain semantics of a
        // top-level POST, tracker recorded from the actual
        // destination dial — no seeding) with the submitting
        // page as initiator for SameSite judging. Mixed
        // content and form-action are checked per hop below
        // (a navigation context skips the client's own).
        context.is_navigation = true;
        context.fetch_kind = spiral_network::policy::CspFetchKind::Form;
        context.navigation_initiator = Some(source_doc.clone());
        self.client.set_security_context(Some(context));
        self.client.set_max_redirects(0);
        let fetched = self.window_post_loop(plan, &source_doc).await;
        self.client.set_max_redirects(previous_redirects);
        let outcome = match fetched {
            Ok((url_str, current, response)) => {
                let adopted = self
                    .adopt_post_response(&url_str, &current, response, plan.source_url.clone())
                    .await;
                adopted.map(|_| WindowPostOutcome::Adopted)
            }
            Err(WindowPostLoopStop::Redirect(redirect)) => Ok(redirect),
            Err(WindowPostLoopStop::Error(err)) => Err(err),
        };
        match &outcome {
            Ok(WindowPostOutcome::Adopted) => outcome,
            _ => {
                self.client.set_security_context(previous_context);
                outcome
            }
        }
    }

    async fn window_post_loop(
        &mut self,
        plan: &WindowSubmitPlan,
        source_doc: &Url,
    ) -> Result<(String, Url, spiral_core::HttpResponse), WindowPostLoopStop> {
        let mut current = Url::parse(&plan.url)
            .map_err(|e| WindowPostLoopStop::Error(McpSessionError::Network(e.to_string())))?;
        let mut post_body: Option<String> = Some(plan.body.clone());
        let mut redirects = 0usize;
        loop {
            if spiral_network::policy::mixed_content_decision(source_doc, &current).is_blocked() {
                return Err(WindowPostLoopStop::Error(McpSessionError::Network(
                    format!("blocked as mixed content: {current}"),
                )));
            }
            for raw in &plan.csp_policies {
                let policy = spiral_network::policy::CspPolicy::parse(raw);
                if !spiral_network::policy::csp_allows_form_action(&policy, source_doc, &current) {
                    return Err(WindowPostLoopStop::Error(McpSessionError::Network(
                        format!("blocked by Content-Security-Policy (form-action): {current}"),
                    )));
                }
            }
            let url_str = current.to_string();
            let response = match &post_body {
                Some(body) => self.client.post(&url_str, body.as_bytes()).await,
                None => self.client.get(&url_str).await,
            }
            .map_err(|e| WindowPostLoopStop::Error(McpSessionError::from(e)))?;
            if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                let location = response
                    .headers
                    .get("location")
                    .or_else(|| response.headers.get("Location"))
                    .cloned();
                if let Some(location) = location {
                    let next = Url::parse_with_base(&location, &current).map_err(|e| {
                        WindowPostLoopStop::Error(McpSessionError::Network(e.to_string()))
                    })?;
                    let same_site = site_of(&next) == site_of(&current);
                    if !same_site {
                        let replay = post_body.is_some() && matches!(response.status, 307 | 308);
                        return Err(WindowPostLoopStop::Redirect(WindowPostOutcome::Redirect {
                            url: next.to_string(),
                            post_replay: replay,
                            body: if replay {
                                post_body.unwrap_or_default()
                            } else {
                                String::new()
                            },
                        }));
                    }
                    redirects += 1;
                    if redirects > 5 {
                        return Err(WindowPostLoopStop::Error(McpSessionError::Network(
                            format!("too many redirects (max 5) for {current}"),
                        )));
                    }
                    if matches!(response.status, 303)
                        || (matches!(response.status, 301 | 302) && post_body.is_some())
                    {
                        post_body = None;
                    }
                    current = next;
                    continue;
                }
            }
            return Ok((url_str, current, response));
        }
    }

    /// Run one agent action over this session's DOM and
    /// package its outcome (M3-27). Failures become the
    /// outcome's typed error, never a dropped reply.
    async fn agent_action(&mut self, action: AgentAction) -> AgentOutcome {
        let mut outcome = AgentOutcome {
            message: String::new(),
            error: None,
            snapshot: None,
            signals: None,
            attribute: None,
            page_url: None,
            requested_url: None,
            title: None,
            submit_method: None,
            submit_url: None,
            submit_body: None,
        };
        let result: Result<(), McpSessionError> = match &action {
            AgentAction::Snapshot { max_chars } => match self.agent_snapshot(*max_chars) {
                Ok(text) => {
                    outcome.snapshot = Some(text);
                    Ok(())
                }
                Err(err) => Err(err),
            },
            AgentAction::PageSignals => match self.agent_signals() {
                Ok(signals) => {
                    outcome.signals = Some(signals);
                    Ok(())
                }
                Err(err) => Err(err),
            },
            AgentAction::Attribute { selector, name } => {
                match self.agent_attribute(selector, name) {
                    Ok(value) => {
                        outcome.attribute = Some(value);
                        Ok(())
                    }
                    Err(err) => Err(err),
                }
            }
            AgentAction::Click { selector } => self
                .agent_click(selector)
                .map(|message| outcome.message = message),
            AgentAction::TypeText { selector, text } => self
                .agent_type_text(selector, text)
                .map(|message| outcome.message = message),
            AgentAction::PrepareSubmit { selector } => match self.agent_prepare_submit(selector) {
                Ok((method, target, encoded)) => {
                    outcome.submit_method = Some(method);
                    outcome.submit_url = Some(target);
                    outcome.submit_body = Some(encoded);
                    Ok(())
                }
                Err(err) => Err(err),
            },
            AgentAction::LastNavigationError => match &self.last_navigation_error {
                Some(err) => Err(err.clone()),
                None => Err(McpSessionError::Network(
                    "renderer failed to load page".to_string(),
                )),
            },
            AgentAction::PageStatus => {
                outcome.message = self.status.to_string();
                Ok(())
            }
            AgentAction::SubmitPost { url, body } => {
                match self.agent_submit_post(url, body).await {
                    Ok((message, page_url, title)) => {
                        outcome.message = message;
                        outcome.requested_url = Some(url.clone());
                        outcome.page_url = Some(page_url);
                        outcome.title = Some(title);
                        Ok(())
                    }
                    Err(err) => Err(err),
                }
            }
        };
        if let Err(err) = result {
            outcome.error = Some(agent_error_from_session(err));
        }
        outcome
    }

    fn document_title(&self) -> String {
        let Some(dom) = &self.dom else {
            return String::new();
        };
        let Some(title_id) = dom.descendants_by_tag(dom.root, "title").into_iter().next() else {
            return String::new();
        };
        let mut parts = Vec::new();
        collect_text(dom, title_id, &mut parts);
        parts.join(" ").trim().to_string()
    }

    fn find_text(&mut self, query: &str) -> (usize, usize) {
        match &self.dom {
            Some(dom) => {
                let empty = spiral_fmt::Stylesheet::default();
                let stylesheet = self
                    .retained
                    .as_ref()
                    .map_or(&empty, |retained| &retained.stylesheet);
                self.find
                    .set_query_with_stylesheet(dom, stylesheet, query.to_string());
                self.find.status()
            }
            None => (0, 0),
        }
    }

    fn find_advance(&mut self, step: i32) -> (usize, usize) {
        if step >= 0 {
            let _ = self.find.next_match();
        } else {
            let _ = self.find.previous_match();
        }
        self.find.status()
    }

    /// Repaint the retained page at the current viewport,
    /// scale and scroll offset (M3-53), refreshing the
    /// retained layout/page height from the new render.
    /// `None` when there is no page to repaint or the
    /// render fails (the browser keeps its last frame).
    /// This tab's registry is active (M3-69 review fix):
    /// scrolling/resizing tab A after tab B navigated
    /// re-lays out tab A with tab A's faces.
    fn rerender(&mut self) -> Option<spiral_browser::slice::RenderedFrame> {
        let dom = self.dom.as_ref()?;
        let retained = self.retained.as_ref()?;
        let view = spiral_browser::slice::PageView {
            width: self.viewport.0,
            height: self.viewport.1,
            scroll_y: self.scroll_y,
            scale: self.scale,
            fragment: None,
        };
        let mut images = retained.images.clone();
        images.forms = self.forms.clone();
        let rendered = self
            .render_frame_view(dom, &retained.stylesheet, &images, &view)
            .ok()?;
        self.scroll_y = rendered.scroll_y;
        if let Some(retained) = self.retained.as_mut() {
            retained.layout = rendered.layout.clone();
        }
        Some(rendered)
    }

    /// One retained-loop pump step (M3-71, M3-90): fire due
    /// timers and drain microtasks on the adopted page's
    /// runtime, drain its fetch/WebSocket queue under a
    /// `Connect` context, then sync the session DOM from
    /// the shared arena. Returns whether anything ran (and
    /// so whether the caller should repaint and answer with
    /// a frame).
    ///
    /// The budget generalises `pump_page_timers`' stage rule:
    /// every callback fires under a fresh per-step deadline
    /// (`PAGE_EXEC_BUDGET`), so a runaway post-paint timer
    /// aborts at the deadline instead of wedging the
    /// renderer, and later pumps keep the window live. A
    /// throwing callback is logged; the rest of the step
    /// still runs. Microtask-only work counts as ran too:
    /// the arena fingerprint is compared across the pump,
    /// since the timer count alone misses it.
    async fn pump_retained(&mut self) -> bool {
        let document_url = self
            .final_url
            .as_deref()
            .and_then(|url| Url::parse(url).ok());
        let Some(runtime) = self.page_runtime.as_mut() else {
            return false;
        };
        // Fingerprint the session DOM before the pump so
        // microtask-only work is detectable afterwards (see
        // `dom_fingerprint`): `Vortex::pump` drains
        // microtasks but reports only timer firings.
        let before = self.dom.as_ref().map(dom_fingerprint);
        // Sync the session DOM into the retained arena first,
        // so host-side edits since the last pump (agent
        // actions, form fills) are visible to the callbacks;
        // the clone preserves node ids. After the pump the
        // arena flows back (below) so repaint/find/hit-test
        // see the callbacks' mutations. Syncing back whenever
        // anything ran — timers, a pump error, or a
        // fingerprint change from microtasks alone — is what
        // stops the next pump's sync-in from overwriting the
        // retained arena with a stale session copy and
        // erasing a microtask mutation permanently.
        if let Some(dom) = &self.dom {
            *runtime.dom.borrow_mut() = dom.clone();
        }
        let deadline = std::time::Instant::now() + PAGE_EXEC_BUDGET;
        runtime.vortex.set_timer_deadline(Some(deadline));
        runtime.vortex.set_execution_deadline(Some(deadline));
        let fired = runtime.vortex.pump();
        // Fetches/WebSockets queued by timers, listeners or
        // earlier pumps run now (M3-90), under the Connect
        // context; their handlers' microtasks drain inside.
        let network_ran = match &document_url {
            Some(url) => {
                drain_page_network(&self.client, &mut runtime.vortex, &mut runtime.network, url)
                    .await
            }
            None => false,
        };
        runtime.vortex.set_execution_deadline(None);
        runtime.vortex.set_timer_deadline(None);
        let timer_ran = match &fired {
            Ok(count) => *count > 0,
            Err(err) => {
                eprintln!("spiral-renderer: retained timer callback failed: {err:?}");
                true
            }
        };
        let dom_changed = match &before {
            Some(before) => dom_fingerprint(&runtime.dom.borrow()) != *before,
            None => false,
        };
        let ran = timer_ran || dom_changed || network_ran;
        if ran {
            self.dom = Some(runtime.dom.borrow().clone());
        }
        ran
    }

    /// Dispatch a window click to the adopted page's
    /// listeners (M3-71): bubble from the deepest node at
    /// page-logical `(x, y)` up the DOM ancestors to
    /// `document` and `window`, each listener under the
    /// per-callback execution deadline. Returns whether any
    /// listener ran, a queued microtask drained, or the DOM
    /// changed (so the caller repaints after the usual
    /// link/form handling).
    ///
    /// Element listeners receive the hit element's live wrapper
    /// as `event.target` and the current bubble node's wrapper
    /// as `event.currentTarget` (and `this`), matching
    /// `dispatch_page_event`; the wrappers come from Vortex's
    /// identity cache, so they are the objects script lookups
    /// return. A hit on a text run inside an element resolves to
    /// the nearest Element ancestor, as browsers never dispatch
    /// element events with a Text-node target. Document and
    /// window listeners get the same element target, falling
    /// back to their own wrapper on empty viewport space.
    fn dispatch_click_listeners(&mut self, x: f32, y: f32) -> bool {
        if self.page_runtime.is_none() {
            return false;
        }
        // Hit-test and chain against the session DOM before
        // borrowing the runtime mutably for dispatch. A
        // click in empty viewport space (below short page
        // content) hits no node: the chain is then empty,
        // but `document`/`window` listeners still run below,
        // as they would for any click on the page.
        let hit = self.deepest_at(x, y + self.scroll_y);
        let mut chain: Vec<spiral_dom::NodeId> = Vec::new();
        let mut current = hit;
        while let Some(id) = current {
            if self.dom.as_ref().and_then(|dom| dom.node_kind(id))
                == Some(spiral_dom::NodeKind::Element)
            {
                chain.push(id);
            }
            current = self.dom.as_ref().and_then(|dom| dom.get_parent(id));
        }
        let Some(runtime) = self.page_runtime.as_mut() else {
            return false;
        };
        // Sync the session DOM into the retained arena before
        // dispatch (see `pump_retained`): listeners look nodes
        // up in the arena the Vortex bindings hold.
        let before = self.dom.as_ref().map(dom_fingerprint);
        if let Some(dom) = &self.dom {
            *runtime.dom.borrow_mut() = dom.clone();
        }
        let hit_value = chain.first().copied().and_then(|id| runtime.live_node(id));
        let mut ran = false;
        for id in &chain {
            let target = format!("node:{id}");
            let value = match runtime.live_node(*id) {
                Some(value) => value,
                None => continue,
            };
            let event_target = hit_value.as_ref().unwrap_or(&value);
            runtime
                .vortex
                .set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
            let result = dispatch_page_event_with_current_target(
                &mut runtime.vortex,
                &runtime.listeners,
                &target,
                "click",
                event_target,
                &value,
            );
            runtime.vortex.set_execution_deadline(None);
            match result {
                Ok(count) => ran |= count > 0,
                Err(err) => {
                    eprintln!("spiral-renderer: click listener on {target} failed: {err:?}");
                    ran = true;
                }
            }
        }
        for (target, value) in [
            ("document", runtime.document.clone()),
            ("window", runtime.window.clone()),
        ] {
            let event_target = hit_value.as_ref().unwrap_or(&value);
            runtime
                .vortex
                .set_execution_deadline(Some(std::time::Instant::now() + PAGE_EXEC_BUDGET));
            let result = dispatch_page_event_with_current_target(
                &mut runtime.vortex,
                &runtime.listeners,
                target,
                "click",
                event_target,
                &value,
            );
            runtime.vortex.set_execution_deadline(None);
            match result {
                Ok(count) => ran |= count > 0,
                Err(err) => {
                    eprintln!("spiral-renderer: {target} click listener failed: {err:?}");
                    ran = true;
                }
            }
        }
        // Microtask checkpoint after dispatch: a listener
        // that queued work (`Promise.resolve().then(...)`,
        // `queueMicrotask(...)`) must see it run before the
        // repaint below, not survive unrun to a later pump
        // whose timer count would report it as idle. One
        // bounded pump drains the queue (and fires any timer
        // already due at this macrotask boundary).
        {
            let deadline = std::time::Instant::now() + PAGE_EXEC_BUDGET;
            runtime.vortex.set_timer_deadline(Some(deadline));
            runtime.vortex.set_execution_deadline(Some(deadline));
            let drained = runtime.vortex.pump();
            runtime.vortex.set_execution_deadline(None);
            runtime.vortex.set_timer_deadline(None);
            match drained {
                Ok(count) => ran |= count > 0,
                Err(err) => {
                    eprintln!("spiral-renderer: click microtask drain failed: {err:?}");
                    ran = true;
                }
            }
        }
        let dom_changed = match &before {
            Some(before) => dom_fingerprint(&runtime.dom.borrow()) != *before,
            None => false,
        };
        if ran || dom_changed {
            self.dom = Some(runtime.dom.borrow().clone());
        }
        ran || dom_changed
    }

    /// Scroll so the current find match is in view
    /// (M3-53); returns whether the offset changed.
    fn scroll_to_current_match(&mut self) -> bool {
        let Some(found) = self.find.current_match() else {
            return false;
        };
        let Some(retained) = self.retained.as_ref() else {
            return false;
        };
        let Some(y) = spiral_browser::slice::layout_node_y(&retained.layout, found.node) else {
            return false;
        };
        if y < self.scroll_y || y >= self.scroll_y + self.viewport.1 {
            self.scroll_y = y;
            true
        } else {
            false
        }
    }

    /// Deepest laid-out node at page-logical `(x, y)`
    /// (M3-55: shared by link and form hit-testing).
    fn deepest_at(&self, page_x: f32, page_y: f32) -> Option<spiral_dom::NodeId> {
        let retained = self.retained.as_ref()?;
        fn contains(node: &spiral_gyre::LayoutNode, x: f32, y: f32) -> bool {
            let model = &node.box_model;
            let left = model.content.x - model.padding.left - model.border.left;
            let top = model.content.y - model.padding.top - model.border.top;
            let right =
                model.content.x + model.content.width + model.padding.right + model.border.right;
            let bottom =
                model.content.y + model.content.height + model.padding.bottom + model.border.bottom;
            x >= left && x < right && y >= top && y < bottom
        }
        fn deepest(node: &spiral_gyre::LayoutNode, x: f32, y: f32) -> Option<spiral_dom::NodeId> {
            if !contains(node, x, y) {
                return None;
            }
            for child in node.children.iter().rev() {
                if let Some(hit) = deepest(child, x, y) {
                    return Some(hit);
                }
            }
            Some(node.node_id)
        }
        deepest(&retained.layout, page_x, page_y)
    }

    /// The link target at viewport-logical `(x, y)`
    /// (M3-54): deepest laid-out box under the point,
    /// walking DOM ancestors to an `<a href>`, resolved
    /// against the final URL. `javascript:` targets are
    /// no link (they do nothing); other schemes are
    /// returned for the browser to refuse or allow.
    fn hit_test_link(&self, x: f32, y: f32) -> Option<String> {
        let dom = self.dom.as_ref()?;
        let mut current = self.deepest_at(x, y + self.scroll_y);
        while let Some(id) = current {
            if dom
                .get_tag(id)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("a"))
            {
                if let Some(href) = dom.get_attribute(id, "href") {
                    let href = href.trim();
                    if !href.is_empty() {
                        let base =
                            Url::parse(self.final_url.as_deref().unwrap_or_default()).ok()?;
                        let resolved = Url::parse_with_base(href, &base).ok()?;
                        if resolved.scheme() == "javascript" {
                            return None;
                        }
                        return Some(resolved.to_string());
                    }
                }
            }
            current = dom.get_parent(id);
        }
        None
    }

    /// Layout node for `id` in the retained page, if present.
    fn layout_node_by_id(
        node: &spiral_gyre::LayoutNode,
        id: spiral_dom::NodeId,
    ) -> Option<&spiral_gyre::LayoutNode> {
        if node.node_id == id {
            return Some(node);
        }
        node.children
            .iter()
            .find_map(|child| Self::layout_node_by_id(child, id))
    }

    fn enclosing_form(
        dom: &spiral_dom::Dom,
        mut id: spiral_dom::NodeId,
    ) -> Option<spiral_dom::NodeId> {
        while let Some(current) = dom.get_parent(id) {
            id = current;
            if dom
                .get_tag(id)
                .is_some_and(|t| t.eq_ignore_ascii_case("form"))
            {
                return Some(id);
            }
        }
        None
    }

    fn focusable_controls(dom: &spiral_dom::Dom) -> Vec<spiral_dom::NodeId> {
        let mut all = Vec::new();
        spiral_browser::mcp::collect_elements(dom, dom.root, &mut all);
        all.into_iter()
            .filter(|id| {
                matches!(
                    spiral_gyre::control_kind(dom, *id),
                    Some(
                        spiral_gyre::ControlKind::Text
                            | spiral_gyre::ControlKind::Password
                            | spiral_gyre::ControlKind::Checkbox
                            | spiral_gyre::ControlKind::Radio
                            | spiral_gyre::ControlKind::Textarea
                            | spiral_gyre::ControlKind::Select
                            | spiral_gyre::ControlKind::Submit
                            | spiral_gyre::ControlKind::Button
                    )
                ) && dom.get_attribute(*id, "disabled").is_none()
            })
            .collect()
    }

    fn set_focus(&mut self, id: spiral_dom::NodeId) {
        self.forms.focused = Some(id);
        self.forms.caret = match self.dom.as_ref() {
            Some(dom) => self.forms.value(dom, id).chars().count(),
            None => 0,
        };
    }

    /// Successful-control fields of `form_id` (M3-55): named,
    /// enabled controls in document order from live field
    /// state; `activator` is the submit button used, if any.
    fn successful_fields(
        dom: &spiral_dom::Dom,
        forms: &spiral_paint::FormState,
        form_id: spiral_dom::NodeId,
        activator: Option<spiral_dom::NodeId>,
    ) -> Vec<(String, String)> {
        let mut descendants = Vec::new();
        spiral_browser::mcp::collect_elements(dom, form_id, &mut descendants);
        let mut fields = Vec::new();
        for id in descendants {
            let Some(kind) = spiral_gyre::control_kind(dom, id) else {
                continue;
            };
            if dom.get_attribute(id, "disabled").is_some() {
                continue;
            }
            let Some(name) = dom.get_attribute(id, "name").filter(|n| !n.is_empty()) else {
                continue;
            };
            let name = name.to_string();
            match kind {
                spiral_gyre::ControlKind::Text
                | spiral_gyre::ControlKind::Password
                | spiral_gyre::ControlKind::Hidden
                | spiral_gyre::ControlKind::Textarea => {
                    fields.push((name, forms.value(dom, id)));
                }
                spiral_gyre::ControlKind::Checkbox | spiral_gyre::ControlKind::Radio => {
                    if forms.is_checked(dom, id) {
                        let value = dom
                            .get_attribute(id, "value")
                            .map(str::to_string)
                            .unwrap_or_else(|| "on".to_string());
                        fields.push((name, value));
                    }
                }
                spiral_gyre::ControlKind::Select => {
                    fields.push((name, forms.selected_value(dom, id)));
                }
                spiral_gyre::ControlKind::Submit => {
                    if activator == Some(id) {
                        fields.push((name, spiral_gyre::initial_control_value(dom, id)));
                    }
                }
                spiral_gyre::ControlKind::Button => {}
            }
        }
        fields
    }

    fn default_submit_button(
        dom: &spiral_dom::Dom,
        form_id: spiral_dom::NodeId,
    ) -> Option<spiral_dom::NodeId> {
        let mut descendants = Vec::new();
        spiral_browser::mcp::collect_elements(dom, form_id, &mut descendants);
        descendants.into_iter().find(|id| {
            spiral_gyre::control_kind(dom, *id) == Some(spiral_gyre::ControlKind::Submit)
                && dom.get_attribute(*id, "disabled").is_none()
        })
    }

    /// The document's `form-action` verdicts for `target`
    /// (shared by agent and window submission plans).
    fn check_form_action(&self, target: &str) -> Result<(), McpSessionError> {
        if let Some(context) = self.client.security_context() {
            let target_url =
                Url::parse(target).map_err(|e| McpSessionError::Network(e.to_string()))?;
            for policy in context.document_headers.csp_policies() {
                if !spiral_network::policy::csp_allows_form_action(
                    &policy,
                    &context.document_url,
                    &target_url,
                ) {
                    return Err(McpSessionError::Network(format!(
                        "blocked by Content-Security-Policy (form-action): {target}"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Resolve a window submission plan for `form_id` from
    /// live field state (M3-55). `None` when there is no
    /// form or `form-action` refuses (logged, stays put).
    fn window_submit_plan(
        &self,
        form_id: spiral_dom::NodeId,
        activator: Option<spiral_dom::NodeId>,
    ) -> Option<WindowSubmitPlan> {
        let (method, target, encoded) = {
            let dom = self.dom.as_ref()?;
            let action_raw = dom
                .get_attribute(form_id, "action")
                .map(str::to_string)
                .unwrap_or_default();
            let method = dom
                .get_attribute(form_id, "method")
                .unwrap_or("get")
                .trim()
                .to_ascii_lowercase();
            let fields = Self::successful_fields(dom, &self.forms, form_id, activator);
            let current = self.final_url.as_deref().or(self.url.as_deref())?;
            let target = resolve_url(current, &action_raw).ok()?;
            (method, target, form_encode(&fields))
        };
        if self.check_form_action(&target).is_err() {
            eprintln!("spiral-renderer: window form blocked by form-action: {target}");
            return None;
        }
        let (source_url, csp_policies, referrer_policy) = match self.client.security_context() {
            Some(context) => (
                context.document_url.to_string(),
                context.document_headers.content_security_policies.clone(),
                context.document_headers.referrer_policy.clone(),
            ),
            None => (target.clone(), Vec::new(), None),
        };
        Some(WindowSubmitPlan {
            method: if method == "post" {
                "post".to_string()
            } else {
                "get".to_string()
            },
            url: target,
            body: encoded,
            source_url,
            csp_policies,
            referrer_policy,
        })
    }

    /// Activate a control (click/Enter/Space semantics,
    /// M3-55): toggles, checks, cycles, resets, or returns
    /// a submission plan. Focus is the caller's job except
    /// where activation itself moves it (radio groups).
    fn activate_control(&mut self, id: spiral_dom::NodeId) -> (bool, Option<WindowSubmitPlan>) {
        let Some(dom) = self.dom.as_ref() else {
            return (false, None);
        };
        let Some(kind) = spiral_gyre::control_kind(dom, id) else {
            return (false, None);
        };
        match kind {
            spiral_gyre::ControlKind::Checkbox => {
                let now = !self.forms.is_checked(dom, id);
                self.forms.checked.insert(id, now);
                (true, None)
            }
            spiral_gyre::ControlKind::Radio => {
                self.forms.checked.insert(id, true);
                if let Some(form_id) = Self::enclosing_form(dom, id) {
                    let name = dom
                        .get_attribute(id, "name")
                        .unwrap_or_default()
                        .to_string();
                    let mut descendants = Vec::new();
                    spiral_browser::mcp::collect_elements(dom, form_id, &mut descendants);
                    for other in descendants {
                        if other != id
                            && spiral_gyre::control_kind(dom, other)
                                == Some(spiral_gyre::ControlKind::Radio)
                            && dom.get_attribute(other, "name").unwrap_or_default() == name
                        {
                            self.forms.checked.insert(other, false);
                        }
                    }
                }
                (true, None)
            }
            spiral_gyre::ControlKind::Select => {
                let options = spiral_gyre::select_options(dom, id);
                if options.is_empty() {
                    return (true, None);
                }
                let current = self.forms.selected_value(dom, id);
                let index = options
                    .iter()
                    .position(|(value, _)| *value == current)
                    .unwrap_or(0);
                let next = &options[(index + 1) % options.len()];
                self.forms.selected.insert(id, next.0.clone());
                (true, None)
            }
            spiral_gyre::ControlKind::Submit => {
                let plan = Self::enclosing_form(dom, id)
                    .and_then(|form_id| self.window_submit_plan(form_id, Some(id)));
                (true, plan)
            }
            spiral_gyre::ControlKind::Button => {
                let type_attr = dom
                    .get_attribute(id, "type")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if type_attr == "reset" {
                    if let Some(form_id) = Self::enclosing_form(dom, id) {
                        let mut descendants = Vec::new();
                        spiral_browser::mcp::collect_elements(dom, form_id, &mut descendants);
                        for other in descendants {
                            self.forms.values.remove(&other);
                            self.forms.checked.remove(&other);
                            self.forms.selected.remove(&other);
                        }
                    }
                }
                (true, None)
            }
            _ => (true, None),
        }
    }

    /// Caret char index for a click at page-x `page_x` in a
    /// text-like control (prefix-width fit, subset). This
    /// tab's registry is active (M3-69 review fix), so the
    /// caret measures with this tab's faces.
    fn caret_at_x(&self, id: spiral_dom::NodeId, page_x: f32) -> usize {
        let (Some(dom), Some(retained)) = (self.dom.as_ref(), self.retained.as_ref()) else {
            return 0;
        };
        let Some(node) = Self::layout_node_by_id(&retained.layout, id) else {
            return 0;
        };
        let previous = self.activate_web_fonts();
        let style = spiral_gyre::ResolvedStyle::resolve(dom, id, &retained.stylesheet);
        let font = style.text_font();
        let font_size = style.font_size_px();
        let value = self.forms.value(dom, id);
        let masked = spiral_gyre::control_kind(dom, id) == Some(spiral_gyre::ControlKind::Password);
        let display: Vec<char> = if masked {
            vec!['•'; value.chars().count()]
        } else {
            value.chars().collect()
        };
        let offset = page_x - node.box_model.content.x;
        let mut caret = 0;
        let mut prefix = String::new();
        for (index, ch) in display.iter().enumerate() {
            prefix.push(*ch);
            if spiral_gyre::fonts::shaped_width_px(&prefix, font, font_size) <= offset {
                caret = index + 1;
            } else {
                break;
            }
        }
        spiral_gyre::fonts::end_web_font_session(previous);
        caret
    }

    /// The form control or link target under viewport-logical
    /// `(x, y)`: `(node, control kind, disabled, is link)`.
    fn form_control_hit(
        &self,
        x: f32,
        y: f32,
    ) -> Option<(spiral_dom::NodeId, spiral_gyre::ControlKind, bool, bool)> {
        let page_x = x;
        let page_y = y + self.scroll_y;
        self.deepest_at(page_x, page_y).and_then(|start| {
            let dom = self.dom.as_ref()?;
            let mut current = start;
            loop {
                if let Some(kind) = spiral_gyre::control_kind(dom, current) {
                    let disabled = dom.get_attribute(current, "disabled").is_some();
                    return Some((current, kind, disabled, false));
                }
                if dom
                    .get_tag(current)
                    .is_some_and(|t| t.eq_ignore_ascii_case("a"))
                    && dom.get_attribute(current, "href").is_some()
                {
                    return Some((current, spiral_gyre::ControlKind::Button, false, true));
                }
                current = dom.get_parent(current)?;
            }
        })
    }

    /// Handle a window pointer click for form purposes
    /// (M3-55): returns `(handled, focused, submit)`.
    /// A link encountered before any control is not
    /// handled, so the existing `Click` link path runs.
    fn field_click(&mut self, x: f32, y: f32) -> (bool, bool, Option<WindowSubmitPlan>) {
        let page_x = x;
        // Immutable walk first (collect the decision), then
        // mutate: the DOM borrow cannot live across calls.
        let Some((id, kind, disabled, is_link)) = self.form_control_hit(x, y) else {
            self.forms.focused = None;
            return (false, false, None);
        };
        if is_link {
            self.forms.focused = None;
            return (false, false, None);
        }
        if disabled {
            self.forms.focused = None;
            return (true, false, None);
        }
        self.set_focus(id);
        if matches!(
            kind,
            spiral_gyre::ControlKind::Text
                | spiral_gyre::ControlKind::Password
                | spiral_gyre::ControlKind::Textarea
        ) {
            self.forms.caret = self.caret_at_x(id, page_x);
            return (true, true, None);
        }
        let (handled, plan) = self.activate_control(id);
        (handled, self.forms.focused.is_some(), plan)
    }

    /// Insert committed text at the focused field's caret.
    fn field_text(&mut self, text: &str) -> (bool, bool) {
        let Some(id) = self.forms.focused else {
            return (false, false);
        };
        let Some(dom) = self.dom.as_ref() else {
            return (false, false);
        };
        let Some(kind) = spiral_gyre::control_kind(dom, id) else {
            return (false, false);
        };
        if !matches!(
            kind,
            spiral_gyre::ControlKind::Text
                | spiral_gyre::ControlKind::Password
                | spiral_gyre::ControlKind::Textarea
        ) || dom.get_attribute(id, "readonly").is_some()
        {
            return (false, true);
        }
        let insert: String = text
            .chars()
            .filter(|c| *c != '\r' && (*c != '\n' || kind == spiral_gyre::ControlKind::Textarea))
            .collect();
        if insert.is_empty() {
            return (true, true);
        }
        let mut value = self.forms.value(dom, id);
        let byte_at = |value: &str, caret: usize| -> usize {
            value
                .char_indices()
                .nth(caret)
                .map(|(index, _)| index)
                .unwrap_or(value.len())
        };
        let at = byte_at(&value, self.forms.caret.min(value.chars().count()));
        let added = insert.chars().count();
        value.insert_str(at, &insert);
        self.forms.caret += added;
        self.forms.values.insert(id, value);
        (true, true)
    }

    /// Handle a named key in the focused field (M3-55).
    fn field_key(&mut self, key: FieldKey) -> (bool, bool, Option<WindowSubmitPlan>) {
        if matches!(key, FieldKey::Tab { .. }) {
            let reverse = matches!(key, FieldKey::Tab { reverse: true });
            let Some(dom) = self.dom.as_ref() else {
                return (false, false, None);
            };
            let focusables = Self::focusable_controls(dom);
            if focusables.is_empty() {
                return (false, false, None);
            }
            let next = match self
                .forms
                .focused
                .and_then(|id| focusables.iter().position(|f| *f == id))
            {
                Some(index) => {
                    if reverse {
                        focusables[(index + focusables.len() - 1) % focusables.len()]
                    } else {
                        focusables[(index + 1) % focusables.len()]
                    }
                }
                None => {
                    if reverse {
                        *focusables.last().expect("non-empty")
                    } else {
                        focusables[0]
                    }
                }
            };
            self.set_focus(next);
            return (true, true, None);
        }
        let Some(id) = self.forms.focused else {
            return (false, false, None);
        };
        let Some(kind) = self
            .dom
            .as_ref()
            .and_then(|dom| spiral_gyre::control_kind(dom, id))
        else {
            return (false, true, None);
        };
        let editable = matches!(
            kind,
            spiral_gyre::ControlKind::Text
                | spiral_gyre::ControlKind::Password
                | spiral_gyre::ControlKind::Textarea
        ) && self
            .dom
            .as_ref()
            .and_then(|dom| dom.get_attribute(id, "readonly"))
            .is_none();
        match key {
            FieldKey::Blur => {
                self.forms.focused = None;
                (true, false, None)
            }
            FieldKey::Tab { .. } => unreachable!("handled above"),
            FieldKey::Enter => {
                if kind == spiral_gyre::ControlKind::Textarea && editable {
                    let (handled, focused) = self.field_text("\n");
                    return (handled, focused, None);
                }
                if kind == spiral_gyre::ControlKind::Submit
                    || kind == spiral_gyre::ControlKind::Button
                {
                    // Enter activates buttons (submit, push,
                    // reset) rather than implicitly submitting.
                    let (_, plan) = self.activate_control(id);
                    return (true, true, plan);
                }
                // Implicit submission: the enclosing form's
                // default (first) submit button is the activator.
                let plan = {
                    let dom = self.dom.as_ref().expect("dom checked above");
                    Self::enclosing_form(dom, id).and_then(|form_id| {
                        let activator = Self::default_submit_button(dom, form_id);
                        self.window_submit_plan(form_id, activator)
                    })
                };
                (true, true, plan)
            }
            FieldKey::Space => {
                if editable {
                    let (handled, focused) = self.field_text(" ");
                    (handled, focused, None)
                } else {
                    let (_, plan) = self.activate_control(id);
                    (true, true, plan)
                }
            }
            FieldKey::Backspace | FieldKey::Delete => {
                if !editable {
                    return (true, true, None);
                }
                let Some(dom) = self.dom.as_ref() else {
                    return (false, false, None);
                };
                let mut value = self.forms.value(dom, id);
                let count = value.chars().count();
                let caret = self.forms.caret.min(count);
                let at = if key == FieldKey::Backspace {
                    if caret == 0 {
                        return (true, true, None);
                    }
                    value
                        .char_indices()
                        .nth(caret - 1)
                        .map(|(index, _)| index)
                        .unwrap_or(value.len())
                } else if caret >= count {
                    return (true, true, None);
                } else {
                    value
                        .char_indices()
                        .nth(caret)
                        .map(|(index, _)| index)
                        .unwrap_or(value.len())
                };
                let remove_len = value[at..].chars().next().map(char::len_utf8).unwrap_or(0);
                value.replace_range(at..at + remove_len, "");
                if key == FieldKey::Backspace {
                    self.forms.caret -= 1;
                }
                self.forms.values.insert(id, value);
                (true, true, None)
            }
            FieldKey::ArrowLeft => {
                if editable {
                    self.forms.caret = self.forms.caret.saturating_sub(1);
                }
                (true, true, None)
            }
            FieldKey::ArrowRight => {
                if editable {
                    let count = self
                        .dom
                        .as_ref()
                        .map(|dom| self.forms.value(dom, id).chars().count())
                        .unwrap_or(0);
                    self.forms.caret = (self.forms.caret + 1).min(count);
                }
                (true, true, None)
            }
            FieldKey::Home => {
                if editable {
                    self.forms.caret = 0;
                }
                (true, true, None)
            }
            FieldKey::End => {
                if editable {
                    self.forms.caret = self
                        .dom
                        .as_ref()
                        .map(|dom| self.forms.value(dom, id).chars().count())
                        .unwrap_or(0);
                }
                (true, true, None)
            }
            FieldKey::ArrowUp | FieldKey::ArrowDown => {
                if kind == spiral_gyre::ControlKind::Select {
                    let Some(dom) = self.dom.as_ref() else {
                        return (false, false, None);
                    };
                    let options = spiral_gyre::select_options(dom, id);
                    if !options.is_empty() {
                        let current = self.forms.selected_value(dom, id);
                        let index = options
                            .iter()
                            .position(|(value, _)| *value == current)
                            .unwrap_or(0);
                        let next_index = if key == FieldKey::ArrowUp {
                            (index + options.len() - 1) % options.len()
                        } else {
                            (index + 1) % options.len()
                        };
                        self.forms
                            .selected
                            .insert(id, options[next_index].0.clone());
                    }
                }
                (true, true, None)
            }
        }
    }

    /// Refresh the in-memory HSTS store from the on-disk
    /// snapshot (M3-22 review): other renderer processes may
    /// have recorded entries since this process loaded its
    /// store, and the store is profile-global. Union by host
    /// (later expiry wins) and reinstall — this process never
    /// drops another process's entries. Shell navigations are
    /// single-flight (the host worker serves one navigation at
    /// a time), so the read-merge-write in `persist_hsts`
    /// cannot interleave with another renderer's write via the
    /// shell path.
    fn refresh_hsts(&self, profile_dir: &Option<std::path::PathBuf>) {
        let Some(dir) = profile_dir else { return };
        let on_disk = read_hsts_entries(dir);
        if on_disk.is_empty() {
            return;
        }
        let merged = merge_hsts_snapshots(&self.client.hsts_snapshot(unix_now_secs()), &on_disk);
        self.client.install_hsts_store(HstsStore::restore(
            &merged,
            std::time::Duration::ZERO,
            unix_now_secs(),
        ));
    }

    /// Persist the client's HSTS store beside the profile
    /// history (no-op without a profile directory), merged
    /// with whatever is currently on disk so entries recorded
    /// by other renderer processes survive. Failures are
    /// logged, never fatal to the navigation.
    fn persist_hsts(&self, profile_dir: &Option<std::path::PathBuf>) {
        let Some(dir) = profile_dir else { return };
        let local = self.client.hsts_snapshot(unix_now_secs());
        let merged = merge_hsts_snapshots(&local, &read_hsts_entries(dir));
        if let Err(err) = save_hsts_store(dir, &merged) {
            eprintln!("spiral-renderer: persisting HSTS store failed: {err}");
        }
    }
}

/// A session over a filtered client whose every dial goes through
/// the broker (as `tab_id`): the same default filter policy the
/// headless slice installs, so tracker hosts are refused before
/// any broker request leaves this process. With a profile
/// directory, the per-profile HSTS store is preloaded so
/// upgrades apply from the first hop of the first navigation
/// after a restart (M3-22).
#[cfg(any(unix, windows))]
fn make_session(
    profile_dir: &Option<std::path::PathBuf>,
    broker: &std::sync::Arc<BrokerClient>,
    storage: &std::sync::Arc<spiral_browser::storage_ipc::StorageClient>,
    tab_id: TabId,
    viewport: (f32, f32, f32),
) -> Result<RendererSession, String> {
    let (width, height, scale) = viewport;
    let mut client = Client::new(BrokerOnlyResolver);
    client.set_connector(Some(std::sync::Arc::new(BrokeredConnector::new(
        broker.clone(),
        tab_id,
    ))));
    client.set_filter(Some(Box::new(spiral_filter::Filter::with_default_policy())));
    // Cookies live in the browser process (M3-56, ADR
    // 0046): this client's jar is mediated over the broker.
    client.set_cookie_store(std::sync::Arc::new(
        spiral_browser::broker::BrokerCookieStore::new(broker.clone(), tab_id),
    ));
    if let Some(dir) = profile_dir {
        client.install_hsts_store(load_hsts_store(dir));
    }
    Ok(RendererSession {
        client,
        dom: None,
        url: None,
        final_url: None,
        viewport: (width, height),
        scale,
        scroll_y: 0.0,
        retained: None,
        initiator: None,
        status: 0,
        find: FindSession::new(),
        last_navigation_error: None,
        forms: spiral_paint::FormState::default(),
        web_fonts: spiral_gyre::fonts::WebFontRegistryHandle::new(),
        page_runtime: None,
        storage: std::rc::Rc::new(spiral_browser::storage_ipc::RendererStorageBackend::new(
            tab_id.0,
            std::sync::Arc::clone(storage),
        )),
    })
}

/// Send a bare completion with no frame (the failure answer:
/// the browser asks for the reason, M3-59).
#[cfg(any(unix, windows))]
async fn send_bare_complete(
    transport: &mut Box<dyn IpcTransport>,
    tab_id: TabId,
    url: String,
) -> Result<(), Box<dyn std::error::Error>> {
    transport
        .send(&IPCMessage::RendererToBrowser(
            RendererToBrowser::NavigateComplete {
                tab_id,
                url,
                title: String::new(),
            },
        ))
        .await?;
    Ok(())
}

/// Send the one settle completion for a navigation that
/// already presented a frame (M3-87, ADR 0050): the early
/// (and any settled) `Frame` preceded it, and the browser's
/// navigation grant completes only here.
#[cfg(any(unix, windows))]
async fn send_navigate_complete(
    transport: &mut Box<dyn IpcTransport>,
    tab_id: TabId,
    url: &str,
    title: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    transport
        .send(&IPCMessage::RendererToBrowser(
            RendererToBrowser::NavigateComplete {
                tab_id,
                url: url.to_string(),
                title: title.to_string(),
            },
        ))
        .await?;
    Ok(())
}

/// Fetch, parse, lay out, paint and rasterise `url` in this
/// process, then answer with an early `Frame`, a settled
/// `Frame` when images decoded, and `NavigateComplete`
/// (M3-87, ADR 0050). Any failure before the first frame
/// degrades to a bare completion.
#[cfg(any(unix, windows))]
#[allow(clippy::too_many_arguments)]
async fn serve_navigation(
    transport: &mut Box<dyn IpcTransport>,
    sessions: &mut HashMap<TabId, RendererSession>,
    tab_id: TabId,
    url: &str,
    initiator: Option<&str>,
    max_redirects: u8,
    profile_dir: &Option<std::path::PathBuf>,
    broker: &std::sync::Arc<BrokerClient>,
    storage: &std::sync::Arc<spiral_browser::storage_ipc::StorageClient>,
    viewport: (f32, f32, f32),
) -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::hash_map::Entry;
    let session = match sessions.entry(tab_id) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            match make_session(profile_dir, broker, storage, tab_id, viewport) {
                Ok(session) => entry.insert(session),
                Err(err) => {
                    eprintln!("spiral-renderer: {err}");
                    return send_bare_complete(transport, tab_id, url.to_string()).await;
                }
            }
        }
    };
    session.refresh_hsts(profile_dir);
    // Snapshot the committed page so a render/validation
    // failure after a successful fetch can roll the session
    // back (review round 2): the bare completion must not
    // leave the new DOM described by the old page's facts.
    let previous_dom = session.dom.clone();
    let previous_url = session.url.clone();
    let previous_final = session.final_url.clone();
    let previous_initiator = session.initiator.clone();
    let previous_retained = session.retained.clone();
    let previous_scroll_y = session.scroll_y;
    let previous_status = session.status;
    let previous_context = session.client.security_context();
    match session.navigate(url, initiator, max_redirects).await {
        Ok(NavigateOutcome::Committed(_)) => {}
        Ok(NavigateOutcome::CrossSiteRedirect {
            target,
            redirecting_url,
            hops,
        }) => {
            session.persist_hsts(profile_dir);
            transport
                .send(&IPCMessage::RendererToBrowser(
                    RendererToBrowser::NavigationRedirect {
                        tab_id,
                        url: target,
                        redirecting_url,
                        hops,
                    },
                ))
                .await?;
            return Ok(());
        }
        Err(err) => {
            eprintln!("spiral-renderer: navigate {url} failed: {err}");
            // An https error response can still carry a valid HSTS
            // header (recorded in-memory during the fetch); persist
            // it merged just like a success.
            session.persist_hsts(profile_dir);
            return send_bare_complete(transport, tab_id, url.to_string()).await;
        }
    }
    session.persist_hsts(profile_dir);
    let final_url = session.final_url.clone().unwrap_or_else(|| url.to_string());
    let title = session.document_title();
    let document_url = match Url::parse(&final_url) {
        Ok(parsed) => Some(parsed),
        Err(err) => {
            eprintln!("spiral-renderer: bad final URL {final_url:?} ({err}); no page styles");
            None
        }
    };
    // Page styles are collected here, after `navigate` has
    // run the document's scripts, so styles they added or
    // changed before this first paint count (M3-50 goal
    // 4), and each block is judged by the document CSP
    // installed for this navigation.
    let mut loader = spiral_browser::subresource::SubresourceLoader::default();
    let (stylesheet, font_requests) = match &document_url {
        Some(document_url) => {
            let Some(dom) = session.dom.as_ref() else {
                return send_bare_complete(transport, tab_id, url.to_string()).await;
            };
            page_stylesheet(session, dom, document_url, &mut loader).await
        }
        None => (spiral_fmt::Stylesheet::default(), Vec::new()),
    };
    // Web fonts join the layout/paint face set before
    // the first paint (M3-69): this tab's registry replaces
    // its previous page's wholesale, and the displaced faces
    // are kept so a rollback below can restore them. Other
    // tabs' registries are untouched (one handle per tab).
    let web_fonts = load_page_fonts(session, &font_requests, &mut loader).await;
    let previous_web_fonts = session.web_fonts.set_page_web_fonts(web_fonts);
    let fragment = Url::parse(&final_url)
        .ok()
        .and_then(|parsed| parsed.fragment().map(str::to_string));
    let view_for = |session: &RendererSession| spiral_browser::slice::PageView {
        width: session.viewport.0,
        height: session.viewport.1,
        scroll_y: 0.0,
        scale: session.scale,
        fragment: fragment.clone(),
    };
    // First paint (M3-87, ADR 0050): render and send the
    // early frame with no images yet, so a slow image cannot
    // hide content the user could already read. Stylesheets
    // above stay render-blocking, as in browsers; images
    // settle below and repaint in place. Rollback to the
    // previous page applies only until this frame is sent.
    let mut first_images = spiral_browser::slice::RenderImages::default();
    if let Some(document_url) = &document_url {
        first_images.base_url = document_url.as_str().to_string();
    }
    let first_rendered = {
        let Some(dom) = session.dom.as_ref() else {
            session
                .web_fonts
                .set_page_web_fonts(previous_web_fonts.clone());
            return send_bare_complete(transport, tab_id, url.to_string()).await;
        };
        session.render_frame_view(dom, &stylesheet, &first_images, &view_for(session))
    };
    let frame = match first_rendered {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!("spiral-renderer: render {url} failed: {err}");
            session.dom = previous_dom;
            session.url = previous_url;
            session.final_url = previous_final;
            session.initiator = previous_initiator;
            session.retained = previous_retained.clone();
            // The new page's web fonts replaced this tab's
            // registry; the rolled-back page gets its own
            // faces back (M3-69).
            session
                .web_fonts
                .set_page_web_fonts(previous_web_fonts.clone());
            // The new document's retained runtime was
            // installed while its scripts ran (the previous
            // page's was dropped then and cannot be
            // restored), so the rolled-back page keeps none:
            // a pump must never sync the restored DOM into
            // the failed document's runtime.
            session.page_runtime = None;
            session.scroll_y = previous_scroll_y;
            session.status = previous_status;
            session.client.set_security_context(previous_context);
            session.last_navigation_error = Some(McpSessionError::Network(format!(
                "render failed for {url}: {err}"
            )));
            return send_bare_complete(transport, tab_id, url.to_string()).await;
        }
    };
    session.scroll_y = frame.scroll_y;
    session.retained = Some(RetainedPage {
        stylesheet: stylesheet.clone(),
        images: first_images,
        layout: frame.layout.clone(),
    });
    let (width, height) = (frame.renderer.width(), frame.renderer.height());
    let mut rgba = Vec::with_capacity(frame.renderer.pixels().len() * 4);
    for pixel in frame.renderer.pixels() {
        rgba.extend_from_slice(pixel);
    }
    if let Err(err) = validate_frame_rgba(width, height, &rgba) {
        eprintln!("spiral-renderer: refusing to send invalid frame for {url}: {err}");
        session.dom = previous_dom;
        session.url = previous_url;
        session.final_url = previous_final;
        session.initiator = previous_initiator;
        session.retained = previous_retained.clone();
        session.web_fonts.set_page_web_fonts(previous_web_fonts);
        // As on the render-failure rollback above: no
        // retained runtime survives into the rolled-back page.
        session.page_runtime = None;
        session.scroll_y = previous_scroll_y;
        session.status = previous_status;
        session.client.set_security_context(previous_context);
        session.last_navigation_error = Some(McpSessionError::Network(format!(
            "invalid frame for {url}: {err}"
        )));
        return send_bare_complete(transport, tab_id, url.to_string()).await;
    }
    transport
        .send(&IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
            tab_id,
            url: final_url.clone(),
            title: title.clone(),
            width,
            height,
            rgba,
            page_height: frame.page_height,
            scroll_y: frame.scroll_y,
        }))
        .await?;
    // Settle (ADR 0050): load the page's images through the
    // same loader instance the stylesheets used, then repaint
    // once with them. When nothing decoded, the frame above
    // is already the settled page and only the completion
    // follows — imageless pages render exactly once.
    let Some(document_url) = document_url else {
        return send_navigate_complete(transport, tab_id, &final_url, &title).await;
    };
    let images = {
        if session.dom.is_none() {
            eprintln!(
                "spiral-renderer: no DOM to load images for {url} after first paint; completing with the first frame"
            );
            return send_navigate_complete(transport, tab_id, &final_url, &title).await;
        }
        load_page_images(session, &document_url, &stylesheet, &mut loader).await
    };
    if images.store.is_empty() && images.sizes.is_empty() {
        return send_navigate_complete(transport, tab_id, &final_url, &title).await;
    }
    let settled_rendered = {
        let Some(dom) = session.dom.as_ref() else {
            eprintln!(
                "spiral-renderer: no DOM to repaint {url} after image load; completing with the first frame"
            );
            return send_navigate_complete(transport, tab_id, &final_url, &title).await;
        };
        session.render_frame_view(dom, &stylesheet, &images, &view_for(session))
    };
    // A settled repaint that fails after the first frame was
    // presented keeps that frame (ADR 0050 point 6): the DOM
    // held here is the new page either way, so there is no
    // rollback to return to. The failure is logged, not hidden.
    let settled = match settled_rendered {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!(
                "spiral-renderer: settled repaint for {url} failed: {err}; keeping the first frame"
            );
            return send_navigate_complete(transport, tab_id, &final_url, &title).await;
        }
    };
    session.scroll_y = settled.scroll_y;
    session.retained = Some(RetainedPage {
        stylesheet,
        images,
        layout: settled.layout.clone(),
    });
    let (width, height) = (settled.renderer.width(), settled.renderer.height());
    let mut rgba = Vec::with_capacity(settled.renderer.pixels().len() * 4);
    for pixel in settled.renderer.pixels() {
        rgba.extend_from_slice(pixel);
    }
    if let Err(err) = validate_frame_rgba(width, height, &rgba) {
        eprintln!(
            "spiral-renderer: refusing settled frame for {url}: {err}; keeping the first frame"
        );
        return send_navigate_complete(transport, tab_id, &final_url, &title).await;
    }
    transport
        .send(&IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
            tab_id,
            url: final_url.clone(),
            title: title.clone(),
            width,
            height,
            rgba,
            page_height: settled.page_height,
            scroll_y: settled.scroll_y,
        }))
        .await?;
    send_navigate_complete(transport, tab_id, &final_url, &title).await
}

/// Paint the session's just-adopted page (window POST,
/// M3-55) and answer with the navigation frames +
/// `NavigateComplete`, mirroring `serve_navigation`'s tail
/// (M3-87, ADR 0050): page styles load through the shared
/// subresource loader, the early frame renders with no
/// images, then images settle and repaint. Failures before
/// the first frame degrade to a bare completion like a
/// failed navigation (the caller rolls back); a settled
/// repaint failure after the first frame is logged and the
/// navigation completes with the first frame presented.
#[cfg(any(unix, windows))]
async fn present_adopted_page(
    transport: &mut Box<dyn IpcTransport>,
    session: &mut RendererSession,
    tab_id: TabId,
    url: &str,
) -> Result<(), String> {
    let final_url = session.final_url.clone().unwrap_or_else(|| url.to_string());
    let title = session.document_title();
    let document_url = Url::parse(&final_url).ok();
    let mut loader = spiral_browser::subresource::SubresourceLoader::default();
    let (stylesheet, font_requests) = match &document_url {
        Some(document_url) => {
            let Some(dom) = session.dom.as_ref() else {
                return Err("no adopted page to present".to_string());
            };
            page_stylesheet(session, dom, document_url, &mut loader).await
        }
        None => (spiral_fmt::Stylesheet::default(), Vec::new()),
    };
    // Web fonts for the adopted page, as in
    // serve_navigation (M3-69); the displaced registry is
    // restored if presenting fails before the first frame.
    let web_fonts = load_page_fonts(session, &font_requests, &mut loader).await;
    let previous_web_fonts = session.web_fonts.set_page_web_fonts(web_fonts);
    let fragment = Url::parse(&final_url)
        .ok()
        .and_then(|parsed| parsed.fragment().map(str::to_string));
    let view_for = |session: &RendererSession| spiral_browser::slice::PageView {
        width: session.viewport.0,
        height: session.viewport.1,
        scroll_y: 0.0,
        scale: session.scale,
        fragment: fragment.clone(),
    };
    // First paint, as in serve_navigation: no images yet.
    let mut first_images = spiral_browser::slice::RenderImages::default();
    if let Some(document_url) = &document_url {
        first_images.base_url = document_url.as_str().to_string();
    }
    first_images.forms = session.forms.clone();
    let first_rendered = {
        let Some(dom) = session.dom.as_ref() else {
            session
                .web_fonts
                .set_page_web_fonts(previous_web_fonts.clone());
            return Err("no adopted page to present".to_string());
        };
        session.render_frame_view(dom, &stylesheet, &first_images, &view_for(session))
    };
    let frame = match first_rendered {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!("spiral-renderer: render adopted POST page {url} failed: {err}");
            session
                .web_fonts
                .set_page_web_fonts(previous_web_fonts.clone());
            return Err(format!("render adopted POST page {url} failed: {err}"));
        }
    };
    session.scroll_y = frame.scroll_y;
    session.retained = Some(RetainedPage {
        stylesheet: stylesheet.clone(),
        images: first_images,
        layout: frame.layout.clone(),
    });
    let (width, height) = (frame.renderer.width(), frame.renderer.height());
    let mut rgba = Vec::with_capacity(frame.renderer.pixels().len() * 4);
    for pixel in frame.renderer.pixels() {
        rgba.extend_from_slice(pixel);
    }
    if let Err(err) = validate_frame_rgba(width, height, &rgba) {
        session.web_fonts.set_page_web_fonts(previous_web_fonts);
        return Err(format!("invalid adopted POST frame for {url}: {err}"));
    }
    transport
        .send(&IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
            tab_id,
            url: final_url.clone(),
            title: title.clone(),
            width,
            height,
            rgba,
            page_height: frame.page_height,
            scroll_y: frame.scroll_y,
        }))
        .await
        .map_err(|err| err.to_string())?;
    // Settle: images through the same loader, then repaint
    // once when anything decoded (ADR 0050).
    let Some(document_url) = document_url else {
        return send_navigate_complete(transport, tab_id, &final_url, &title)
            .await
            .map_err(|err| err.to_string());
    };
    let mut images = {
        if session.dom.is_none() {
            eprintln!(
                "spiral-renderer: no DOM to load images for adopted POST page {url} after first paint; completing with the first frame"
            );
            return send_navigate_complete(transport, tab_id, &final_url, &title)
                .await
                .map_err(|err| err.to_string());
        }
        load_page_images(session, &document_url, &stylesheet, &mut loader).await
    };
    images.forms = session.forms.clone();
    if images.store.is_empty() && images.sizes.is_empty() {
        return send_navigate_complete(transport, tab_id, &final_url, &title)
            .await
            .map_err(|err| err.to_string());
    }
    let settled_rendered = {
        let Some(dom) = session.dom.as_ref() else {
            eprintln!(
                "spiral-renderer: no DOM to repaint adopted POST page {url} after image load; completing with the first frame"
            );
            return send_navigate_complete(transport, tab_id, &final_url, &title)
                .await
                .map_err(|err| err.to_string());
        };
        session.render_frame_view(dom, &stylesheet, &images, &view_for(session))
    };
    let settled = match settled_rendered {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!(
                "spiral-renderer: settled repaint for adopted POST page {url} failed: {err}; keeping the first frame"
            );
            return send_navigate_complete(transport, tab_id, &final_url, &title)
                .await
                .map_err(|err| err.to_string());
        }
    };
    session.scroll_y = settled.scroll_y;
    session.retained = Some(RetainedPage {
        stylesheet,
        images,
        layout: settled.layout.clone(),
    });
    let (width, height) = (settled.renderer.width(), settled.renderer.height());
    let mut rgba = Vec::with_capacity(settled.renderer.pixels().len() * 4);
    for pixel in settled.renderer.pixels() {
        rgba.extend_from_slice(pixel);
    }
    if let Err(err) = validate_frame_rgba(width, height, &rgba) {
        eprintln!(
            "spiral-renderer: refusing settled frame for adopted POST page {url}: {err}; keeping the first frame"
        );
        return send_navigate_complete(transport, tab_id, &final_url, &title)
            .await
            .map_err(|err| err.to_string());
    }
    transport
        .send(&IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
            tab_id,
            url: final_url.clone(),
            title: title.clone(),
            width,
            height,
            rgba,
            page_height: settled.page_height,
            scroll_y: settled.scroll_y,
        }))
        .await
        .map_err(|err| err.to_string())?;
    send_navigate_complete(transport, tab_id, &final_url, &title)
        .await
        .map_err(|err| err.to_string())
}

/// Repaint the session's retained page at its current
/// viewport/scroll and send the resulting `Frame` alone
/// (M3-53 scroll/resize/find replies carry no
/// `NavigateComplete`). Failures keep the browser's
/// last frame: logged, never fatal to the channel.
#[cfg(any(unix, windows))]
async fn send_view_frame(
    transport: &mut Box<dyn IpcTransport>,
    sessions: &mut HashMap<TabId, RendererSession>,
    tab_id: TabId,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(session) = sessions.get_mut(&tab_id) else {
        transport
            .send(&IPCMessage::RendererToBrowser(
                RendererToBrowser::NavigateComplete {
                    tab_id,
                    url: String::new(),
                    title: String::new(),
                },
            ))
            .await?;
        return Ok(());
    };
    let url = session
        .final_url
        .clone()
        .unwrap_or_else(|| session.url.clone().unwrap_or_default());
    let title = session.document_title();
    let Some(rendered) = session.rerender() else {
        // Explicit no-frame reply: the view exchange in
        // the browser must not wait out its timeout.
        transport
            .send(&IPCMessage::RendererToBrowser(
                RendererToBrowser::NavigateComplete { tab_id, url, title },
            ))
            .await?;
        return Ok(());
    };
    let (width, height) = (rendered.renderer.width(), rendered.renderer.height());
    let mut rgba = Vec::with_capacity(rendered.renderer.pixels().len() * 4);
    for pixel in rendered.renderer.pixels() {
        rgba.extend_from_slice(pixel);
    }
    if let Err(err) = validate_frame_rgba(width, height, &rgba) {
        eprintln!("spiral-renderer: refusing view frame for tab {tab_id}: {err}");
        transport
            .send(&IPCMessage::RendererToBrowser(
                RendererToBrowser::NavigateComplete { tab_id, url, title },
            ))
            .await?;
        return Ok(());
    }
    transport
        .send(&IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
            tab_id,
            url,
            title,
            width,
            height,
            rgba,
            page_height: rendered.page_height,
            scroll_y: rendered.scroll_y,
        }))
        .await?;
    Ok(())
}

/// Connect, handshake, and serve until the browser closes the
/// channel.
#[cfg(any(unix, windows))]
async fn run(args: RendererArgs) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(unix)]
    let mut transport: Box<dyn IpcTransport> =
        Box::new(UnixTransport::connect(&args.socket).await?);
    #[cfg(windows)]
    let mut transport: Box<dyn IpcTransport> = {
        // The host creates the pipe instance inside its accept
        // call, which races this connect: retry briefly (the
        // mirror of the named-pipe echo test in spiral-ipc).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(9);
        loop {
            match PipeTransport::connect(&args.socket).await {
                Ok(transport) => break Box::new(transport),
                Err(err) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(Box::new(err));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
    };
    transport
        .send(&IPCMessage::Hello(HelloMessage {
            tab_id: args.tab_id,
            protocol_version: HelloMessage::PROTOCOL_VERSION,
            viewport_width: args.width,
            viewport_height: args.height,
        }))
        .await?;
    transport
        .send(&IPCMessage::RendererToBrowser(
            RendererToBrowser::RendererReady {
                tab_id: args.tab_id,
            },
        ))
        .await?;
    let broker = connect_broker(&args.broker, &args.broker_token).await?;
    let storage =
        spiral_browser::storage_ipc::StorageClient::connect(&args.storage, &args.storage_token)
            .await
            .map_err(|err| -> Box<dyn std::error::Error> {
                Box::new(std::io::Error::other(format!("storage channel: {err}")))
            })?;

    // One page session per tab served by this process (a site
    // process may serve several tabs of the same site).
    let mut sessions: HashMap<TabId, RendererSession> = HashMap::new();
    // Viewports announced before their session exists
    // (the spawn-time Resize precedes the first Navigate):
    // applied when the session is created (M3-53 round 1).
    let mut pending_viewports: HashMap<TabId, (f32, f32, f32)> = HashMap::new();
    loop {
        let msg = match transport.recv().await {
            Ok(msg) => msg,
            Err(_) => break, // browser closed the channel: clean exit
        };
        match msg {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
                tab_id,
                url,
                initiator,
            }) => {
                let viewport = pending_viewports.remove(&tab_id).unwrap_or((
                    args.width,
                    args.height,
                    args.scale,
                ));
                serve_navigation(
                    &mut transport,
                    &mut sessions,
                    tab_id,
                    &url,
                    initiator.as_deref(),
                    5,
                    &args.profile_dir,
                    &broker,
                    &storage,
                    viewport,
                )
                .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::NavigateWithRedirects {
                tab_id,
                url,
                initiator,
                max_redirects,
            }) => {
                let viewport = pending_viewports.remove(&tab_id).unwrap_or((
                    args.width,
                    args.height,
                    args.scale,
                ));
                serve_navigation(
                    &mut transport,
                    &mut sessions,
                    tab_id,
                    &url,
                    initiator.as_deref(),
                    max_redirects,
                    &args.profile_dir,
                    &broker,
                    &storage,
                    viewport,
                )
                .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id }) => {
                let page = sessions
                    .get(&tab_id)
                    .and_then(|session| Some((session.url.clone()?, session.initiator.clone())));
                match page {
                    Some((url, initiator)) => {
                        let viewport = pending_viewports.remove(&tab_id).unwrap_or((
                            args.width,
                            args.height,
                            args.scale,
                        ));
                        serve_navigation(
                            &mut transport,
                            &mut sessions,
                            tab_id,
                            &url,
                            initiator.as_deref(),
                            5,
                            &args.profile_dir,
                            &broker,
                            &storage,
                            viewport,
                        )
                        .await?;
                    }
                    None => {
                        send_bare_complete(&mut transport, tab_id, String::new()).await?;
                    }
                }
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::AgentRequest {
                tab_id,
                request_id,
                action,
            }) => {
                let outcome = match sessions.get_mut(&tab_id) {
                    Some(session) => session.agent_action(action).await,
                    None => AgentOutcome {
                        message: String::new(),
                        error: Some(agent_error_from_session(McpSessionError::NoPage)),
                        snapshot: None,
                        signals: None,
                        attribute: None,
                        page_url: None,
                        requested_url: None,
                        title: None,
                        submit_method: None,
                        submit_url: None,
                        submit_body: None,
                    },
                };
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::AgentResult {
                            tab_id,
                            request_id,
                            outcome: Box::new(outcome),
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Scroll { tab_id, scroll_y }) => {
                if let Some(session) = sessions.get_mut(&tab_id) {
                    session.scroll_y = scroll_y;
                }
                send_view_frame(&mut transport, &mut sessions, tab_id).await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Pump { tab_id }) => {
                // One retained-loop step (M3-71): due timers and
                // microtasks under the per-callback deadline.
                // A changed page repaints as a view frame; an
                // unchanged page answers with the bare
                // completion so the browser's pump exchange
                // resolves at once instead of timing out.
                let ran = match sessions.get_mut(&tab_id) {
                    Some(session) => session.pump_retained().await,
                    None => false,
                };
                if ran {
                    send_view_frame(&mut transport, &mut sessions, tab_id).await?;
                } else {
                    let url = sessions
                        .get(&tab_id)
                        .and_then(|session| session.final_url.clone())
                        .unwrap_or_default();
                    transport
                        .send(&IPCMessage::RendererToBrowser(
                            RendererToBrowser::NavigateComplete {
                                tab_id,
                                url,
                                title: String::new(),
                            },
                        ))
                        .await?;
                }
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize {
                tab_id,
                width,
                height,
                scale,
                respond,
            }) => {
                let scale = if scale.is_finite() && scale > 0.0 {
                    scale
                } else {
                    1.0
                };
                match sessions.get_mut(&tab_id) {
                    Some(session) => {
                        session.viewport = (width, height);
                        session.scale = scale;
                    }
                    None => {
                        pending_viewports.insert(tab_id, (width, height, scale));
                    }
                }
                if respond {
                    send_view_frame(&mut transport, &mut sessions, tab_id).await?;
                }
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Click { tab_id, x, y }) => {
                // Retained-loop click listeners first (M3-71):
                // a page listener that ran may have mutated the
                // page, so repaint before the link answer below
                // replaces the frame anyway. The repaint the
                // browser drives for a handled field click
                // covers the form path; here the link path's
                // miss ack is the only reply, so a listener
                // mutation needs its own frame — sent as a view
                // frame ahead of the ack.
                let list_ran = sessions
                    .get_mut(&tab_id)
                    .is_some_and(|session| session.dispatch_click_listeners(x, y));
                if list_ran {
                    send_view_frame(&mut transport, &mut sessions, tab_id).await?;
                }
                let hit = sessions
                    .get(&tab_id)
                    .and_then(|session| session.hit_test_link(x, y));
                match hit {
                    // The browser checks the address and
                    // records the initiator; never us.
                    Some(url) => {
                        transport
                            .send(&IPCMessage::RendererToBrowser(
                                RendererToBrowser::RequestNavigate { tab_id, url },
                            ))
                            .await?;
                    }
                    None => {
                        transport
                            .send(&IPCMessage::RendererToBrowser(
                                RendererToBrowser::LinkHover { tab_id, url: None },
                            ))
                            .await?;
                    }
                }
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Hover { tab_id, x, y }) => {
                let hit = sessions
                    .get(&tab_id)
                    .and_then(|session| session.hit_test_link(x, y));
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::LinkHover { tab_id, url: hit },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::FindText {
                tab_id,
                request_id,
                query,
            }) => {
                let (current, total) = match sessions.get_mut(&tab_id) {
                    Some(session) => session.find_text(&query),
                    None => (0, 0),
                };
                // Scroll the match into view first (M3-53):
                // the frame goes out before the result so
                // the browser's find exchange can forward
                // it instead of dropping it.
                let scrolled = sessions
                    .get_mut(&tab_id)
                    .is_some_and(|session| session.scroll_to_current_match());
                if scrolled {
                    send_view_frame(&mut transport, &mut sessions, tab_id).await?;
                }
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::FindResult {
                            tab_id,
                            request_id,
                            current,
                            total,
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::FindAdvance {
                tab_id,
                request_id,
                step,
            }) => {
                let (current, total) = match sessions.get_mut(&tab_id) {
                    Some(session) => session.find_advance(step),
                    None => (0, 0),
                };
                let scrolled = sessions
                    .get_mut(&tab_id)
                    .is_some_and(|session| session.scroll_to_current_match());
                if scrolled {
                    send_view_frame(&mut transport, &mut sessions, tab_id).await?;
                }
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::FindResult {
                            tab_id,
                            request_id,
                            current,
                            total,
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::FindClear { tab_id }) => {
                if let Some(session) = sessions.get_mut(&tab_id) {
                    session.find.clear();
                }
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::FieldClick { tab_id, x, y }) => {
                let (handled, focused, submit) = match sessions.get_mut(&tab_id) {
                    Some(session) => {
                        let control_click = session
                            .form_control_hit(x, y)
                            .is_some_and(|(_, _, disabled, is_link)| !disabled && !is_link);
                        if control_click {
                            session.dispatch_click_listeners(x, y);
                        }
                        session.field_click(x, y)
                    }
                    None => (false, false, None),
                };
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::FieldAck {
                            tab_id,
                            handled,
                            focused,
                            submit,
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::FieldText { tab_id, text }) => {
                let (handled, focused) = match sessions.get_mut(&tab_id) {
                    Some(session) => session.field_text(&text),
                    None => (false, false),
                };
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::FieldAck {
                            tab_id,
                            handled,
                            focused,
                            submit: None,
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::FieldKey { tab_id, key }) => {
                let (handled, focused, submit) = match sessions.get_mut(&tab_id) {
                    Some(session) => session.field_key(key),
                    None => (false, false, None),
                };
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::FieldAck {
                            tab_id,
                            handled,
                            focused,
                            submit,
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::WindowSubmitPost {
                tab_id,
                url,
                body,
                source_url,
                csp_policies,
                referrer_policy,
            }) => {
                // Snapshot for rollback (round 2): a failed
                // present after adoption must not leave the new
                // DOM described by the old page's facts (or the
                // reverse) -- mirror serve_navigation.
                let snapshot = sessions.get(&tab_id).map(|session| {
                    (
                        session.dom.clone(),
                        session.url.clone(),
                        session.final_url.clone(),
                        session.initiator.clone(),
                        session.retained.clone(),
                        session.scroll_y,
                        session.status,
                        session.client.security_context(),
                        session.forms.clone(),
                    )
                });
                let plan = WindowSubmitPlan {
                    method: "post".to_string(),
                    url: url.clone(),
                    body: body.clone(),
                    source_url,
                    csp_policies,
                    referrer_policy,
                };
                // A freshly spawned destination renderer has
                // no session until its first Navigate (round
                // 2): create it here like serve_navigation.
                let viewport = pending_viewports.remove(&tab_id).unwrap_or((
                    args.width,
                    args.height,
                    args.scale,
                ));
                let session = match sessions.entry(tab_id) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        match make_session(&args.profile_dir, &broker, &storage, tab_id, viewport) {
                            Ok(session) => entry.insert(session),
                            Err(_) => {
                                send_bare_complete(&mut transport, tab_id, url).await?;
                                continue;
                            }
                        }
                    }
                };
                session.refresh_hsts(&args.profile_dir);
                let submitted = session.window_submit_post_core(&plan).await;
                session.persist_hsts(&args.profile_dir);
                match submitted {
                    Ok(WindowPostOutcome::Redirect {
                        url: next_url,
                        post_replay,
                        body: next_body,
                    }) => {
                        transport
                            .send(&IPCMessage::RendererToBrowser(
                                RendererToBrowser::FormRedirect {
                                    tab_id,
                                    url: next_url,
                                    post_replay,
                                    body: next_body,
                                },
                            ))
                            .await?;
                    }
                    Ok(WindowPostOutcome::Adopted) => {
                        // The adopted page's web fonts replace
                        // this tab's registry inside
                        // present_adopted_page (M3-69, one
                        // handle per tab); snapshot the current
                        // faces so a presented-then-rolled-back
                        // adoption (any error after the first
                        // frame) can restore the previous page's
                        // registry, as the DOM rollback below
                        // restores its page.
                        let previous_fonts = sessions
                            .get(&tab_id)
                            .map(|session| session.web_fonts.page_web_fonts())
                            .unwrap_or_default();
                        let presented = match sessions.get_mut(&tab_id) {
                            Some(session) => {
                                present_adopted_page(&mut transport, session, tab_id, &url).await
                            }
                            None => Err("no session to present".to_string()),
                        };
                        if let Err(err) = presented {
                            if let Some(session) = sessions.get_mut(&tab_id) {
                                match snapshot.clone() {
                                    Some(snap) => {
                                        let (
                                            dom,
                                            page_url,
                                            final_url,
                                            initiator,
                                            retained,
                                            scroll_y,
                                            status,
                                            context,
                                            forms,
                                        ) = snap;
                                        session.dom = dom;
                                        session.url = page_url;
                                        session.final_url = final_url;
                                        session.initiator = initiator;
                                        session.retained = retained;
                                        // Mirror serve_navigation's
                                        // rollback: the failed
                                        // document's retained
                                        // runtime (the previous
                                        // page's was dropped when
                                        // its scripts ran) must not
                                        // survive into this page.
                                        session.page_runtime = None;
                                        session.scroll_y = scroll_y;
                                        session.status = status;
                                        session.client.set_security_context(context);
                                        session.forms = forms;
                                        session
                                            .web_fonts
                                            .set_page_web_fonts(previous_fonts.clone());
                                    }
                                    None => {
                                        // Fresh destination session (round 2):
                                        // drop the unpresented adoption
                                        // entirely rather than leaving a
                                        // DOM/context nobody presented.
                                        session.dom = None;
                                        session.url = None;
                                        session.final_url = None;
                                        session.initiator = None;
                                        session.retained = None;
                                        session.page_runtime = None;
                                        session.scroll_y = 0.0;
                                        session.status = 0;
                                        session.client.set_security_context(None);
                                        session.forms = spiral_paint::FormState::default();
                                        session.web_fonts.set_page_web_fonts(previous_fonts);
                                    }
                                }
                                session.last_navigation_error =
                                    Some(McpSessionError::Network(err.clone()));
                            }
                            send_bare_complete(&mut transport, tab_id, url).await?;
                        }
                    }
                    Err(err) => {
                        if let Some(session) = sessions.get_mut(&tab_id) {
                            session.last_navigation_error = Some(err);
                        }
                        send_bare_complete(&mut transport, tab_id, url).await?;
                    }
                }
            }
            IPCMessage::BrowserToRenderer(_) => {
                // Resize/Log/InputEvent/UpdateDOM/Stop/ScreenshotAck:
                // consumed; input handling lands with the shell
                // routing slice (M3-19 slice 2) and beyond.
            }
            IPCMessage::RendererToBrowser(_) | IPCMessage::Hello(_) => {
                // The browser never sends these envelopes to a
                // renderer; consume and continue rather than die
                // on a peer bug mid-session.
            }
        }
    }
    // The channel closed: drop every tab's registry so the
    // session map does not outlive the process (M3-69).
    for (_, session) in sessions.drain() {
        spiral_gyre::fonts::remove_web_font_session(session.web_fonts.session());
    }
    Ok(())
}
