//! Spiral Browser — HTTP client
//!
//! HTTP client and networking for Spiral Browser.
//!
//! # Surfaces
//!
//! - [`Client`] — the HTTP client surface. Generic over a DNS
//!   resolver (`R: spiral_core::Resolver`, ADR 0010) and exposes
//!   `get`/`post` (buffered) plus streaming and WebSocket dials.
//!   This is the surface the renderer pipeline calls from M1-03.
//!
//! ADR 0010 (M2-01) retired the legacy `HttpClient` duplicate
//! surface and moved the `HttpResponse` value contract to
//! `spiral_core`, re-exported below as
//! `spiral_network::HttpResponse`.
//!
//! # M2-10 completion
//!
//! - **Redirects**: 301/302/303/307/308 followed up to
//!   [`Client::set_max_redirects`] (default 5) with RFC 9110
//!   method rewriting (303 drops to GET; 301/302 drop POST to
//!   GET; 307/308 replay method and body). Every hop re-runs the
//!   egress policy, the filter hook, and the cookie jar, so a
//!   redirect can never smuggle a request past confinement.
//! - **Pooling**: HTTP/1.1 senders are pooled per origin
//!   (see [`pool::ConnectionPool`]); a stale pooled sender is
//!   retried once on a fresh connection for idempotent methods.
//! - **TLS**: `https://` dials through `spiral_net::TlsConnector`
//!   (rustls + webpki-roots, no plaintext fallback). ALPN
//!   advertises `h2` then `http/1.1` (M3-07); the negotiated
//!   protocol selects the hyper HTTP/2 or HTTP/1.1 sender per
//!   connection, pooled alike. WebSocket dials advertise
//!   `http/1.1` only. HTTP/3 is deferred.
//! - **Cookies**: a partitioned jar (see [`cookies`]) keyed by
//!   `spiral-context`'s `StorageKey`; the embedding top-level
//!   site is installed with [`Client::set_top_level_site`] or
//!   derived per hop from the security context's document URL,
//!   PSL-reduced either way (M3-07, [`psl`]).
//! - **Streaming**: [`Client::get_streaming`] returns a
//!   [`StreamingResponse`] whose body can be consumed chunk by
//!   chunk; [`Client::post_chunks`] streams a multi-chunk request
//!   body (held owned so redirects/retries can replay it).
//! - **WebSockets**: [`Client::connect_websocket`] dials
//!   `ws://`/`wss://` with the RFC 6455 handshake (see
//!   [`websocket`]).
//! - **Egress confinement**: an optional
//!   [`spiral_net::EgressPolicy`] (Miton lift, ADR-0009) checked
//!   on the canonical URL and on every resolved address, per hop.
//! - **Compression and cache (M3-62, ADR 0052)**: requests
//!   advertise `Accept-Encoding` and gzip/deflate/brotli/zstd
//!   bodies decode transparently on both the buffered and
//!   streaming paths, under a decompressed-size limit
//!   ([`Client::set_max_decompressed_bytes`]). A bounded
//!   in-memory RFC 9111 cache ([`http_cache::HttpCache`],
//!   partitioned by `StorageKey`, `Vary`-aware, revalidating
//!   with `ETag`/`Last-Modified`) sits in front of the network
//!   for GETs; [`Client::set_http_cache`] can replace or
//!   disable it.

use std::collections::HashMap;
use std::io::Read as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use http_body_util::BodyExt;
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1;
use hyper::header::{HeaderName, HeaderValue};
use hyper::{Method, Request, Uri, Version};
use hyper_util::rt::TokioIo;
pub use spiral_context::{Origin, StorageKey};
use spiral_core::{Decision, Error, FilterHook, Host, LoadFailure, Party, Resolver, Result, Url};
use spiral_net::egress_policy::EgressPolicy;
use spiral_net::TlsConnector;
use tokio::net::TcpStream;
use tokio::time::timeout;

pub mod compression;
pub mod connector;
pub mod cookies;
pub mod document_type;
pub mod http_cache;
pub mod policy;
pub mod pool;
pub mod psl;
pub mod websocket;

pub use connector::{
    ConnectError, ConnectErrorKind, ConnectFuture, ConnectPurpose, ConnectRequest, Connector,
    DirectConnector,
};
pub use cookies::{CookieJar, CookieStore, LocalCookieStore, SendContext};
pub use http_cache::HttpCache;
pub use policy::{
    merge_hsts_snapshots, CoepDecision, CoopValue, CorpDecision, CrossOriginIsolation,
    CspDirective, CspFetchKind, CspPolicy, CspSourceExpression, CspVerdict, HstsPolicy,
    HstsSnapshotEntry, HstsStore, MixedContentDecision, PermissionsPolicy, ReferrerPolicy,
    ResponseSecurityHeaders,
};
pub use pool::{ConnectionPool, PoolKey, RequestBody, Sender};
pub use spiral_core::HttpResponse;
pub use websocket::{WebSocket, WebSocketMessage, WebSocketReader, WebSocketWriter};

/// Per-request deadline for connect + exchange. A buffered
/// request that does not complete within this window fails with
/// [`Error::Network`]; streamed bodies get the same budget per
/// chunk read. Time a broker connect spends waiting on an
/// unanswered permission prompt does not count (M3-36, see
/// [`PermissionWait`]).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a request at its timeout boundary re-checks for an
/// unanswered permission prompt (M3-36).
const PERMISSION_WAIT_POLL: Duration = Duration::from_millis(50);

/// Nanoseconds broker connects have spent waiting on an
/// unanswered Local Network Access prompt, process-wide (M3-36).
static PERMISSION_WAIT_NANOS: AtomicU64 = AtomicU64::new(0);
/// Broker connects currently waiting on a prompt (M3-36).
static PERMISSION_WAITS_ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// A broker connect's wait on an unanswered permission prompt
/// (M3-36). Create it when a connect first waits on the user and
/// drop it when the connect resolves: the wait's full duration is
/// recorded process-wide, and the request timeout ([`Client::get`],
/// [`Client::request`] and friends) excludes it, so the time the
/// user spends deciding does not cut a fetch off. WebSocket dials
/// already wait outside the timeout; fetches now do too.
///
/// The record is process-wide because the [`Connector`] trait
/// carries no per-request state. Overlapping waits in one process
/// each record their full duration, so while several prompts are
/// unanswered at once a request may exclude more than the
/// wall-clock wait time; that only ever extends a request's life,
/// never shortens it.
#[derive(Debug)]
pub struct PermissionWait {
    started: Instant,
}

impl PermissionWait {
    /// Begin recording a permission-prompt wait.
    #[must_use]
    pub fn new() -> Self {
        PERMISSION_WAITS_ACTIVE.fetch_add(1, Ordering::Relaxed);
        Self {
            started: Instant::now(),
        }
    }
}

impl Default for PermissionWait {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PermissionWait {
    fn drop(&mut self) {
        PERMISSION_WAITS_ACTIVE.fetch_sub(1, Ordering::Relaxed);
        let nanos = self.started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
        PERMISSION_WAIT_NANOS.fetch_add(nanos, Ordering::Relaxed);
    }
}

/// The total time broker connects have spent waiting on
/// unanswered permission prompts so far (M3-36). Request
/// timeouts read the same record internally; it is exposed so
/// tests can prove a wait was recorded.
#[must_use]
pub fn permission_wait_recorded() -> Duration {
    Duration::from_nanos(PERMISSION_WAIT_NANOS.load(Ordering::Relaxed))
}

/// Run `fut` under a `budget` that pauses while a permission
/// prompt is unanswered (M3-36): time recorded by
/// [`PermissionWait`] does not count, and a request that reaches
/// its boundary while a wait is active keeps waiting for it (or
/// for the request to finish) instead of cutting the fetch off.
/// `None` is the timeout.
async fn with_budget<F, T>(budget: Duration, fut: F) -> Option<T>
where
    F: std::future::Future<Output = T>,
{
    let mut excluded = Duration::ZERO;
    let mut seen = permission_wait_recorded();
    let started = tokio::time::Instant::now();
    tokio::pin!(fut);
    loop {
        // Re-account any permission wait recorded since the last
        // pass: it does not count against the budget.
        let recorded = permission_wait_recorded();
        excluded += recorded.saturating_sub(seen);
        seen = recorded;
        let counted = started.elapsed().saturating_sub(excluded);
        match budget.checked_sub(counted).filter(|left| !left.is_zero()) {
            Some(left) => {
                if let Ok(output) = timeout(left, &mut fut).await {
                    return Some(output);
                }
            }
            None => {
                if PERMISSION_WAITS_ACTIVE.load(Ordering::Relaxed) == 0 {
                    return None;
                }
                // A prompt is still unanswered: its time does not
                // count, so wait for it rather than cut the fetch off.
                tokio::select! {
                    output = &mut fut => return Some(output),
                    () = tokio::time::sleep(PERMISSION_WAIT_POLL) => {}
                }
            }
        }
    }
}

/// Default redirect budget (RFC 9110 §15.4 guidance; browsers
/// commonly allow 20, M2-10 pins 5).
pub const DEFAULT_MAX_REDIRECTS: usize = 5;

/// Parsed URL parts for the dialling path, taken from the
/// single-owner `spiral_core::Url` parser (ADR 0012).
#[derive(Debug, Clone)]
struct ParsedUrl {
    url: Url,
    scheme: String,
    secure: bool,
    host: String,
    port: u16,
    path: String,
    canonical: String,
}

/// Parse a dialling-parts view of an already-parsed `Url`.
/// Supports the four dialable schemes; the HTTP client entry
/// points additionally restrict to `http`/`https` (WebSocket
/// dials use `ws`/`wss`).
fn parsed_url_from_url(parsed: &Url, original: &str) -> Result<ParsedUrl> {
    let secure = match parsed.scheme() {
        "http" | "ws" => false,
        "https" | "wss" => true,
        other => {
            return Err(Error::Network(format!(
                "unsupported scheme {other:?} in {original:?} (want http/https/ws/wss)"
            )));
        }
    };
    let host = match parsed.host() {
        Some(Host::Domain(domain)) => domain.clone(),
        Some(Host::Ipv4(addr)) => addr.to_string(),
        Some(Host::Ipv6(addr)) => addr.to_string(),
        Some(Host::Opaque(text)) => text.clone(),
        _ => return Err(Error::Network(format!("URL has empty host: {original:?}"))),
    };
    if host.is_empty() {
        return Err(Error::Network(format!("URL has empty host: {original:?}")));
    }
    let default_port = if secure { 443 } else { 80 };
    let port = parsed.port_or_known_default().unwrap_or(default_port);
    let mut path = parsed.path();
    if path.is_empty() {
        path = "/".to_string();
    }
    if let Some(query) = parsed.query() {
        path.push('?');
        path.push_str(query);
    }
    Ok(ParsedUrl {
        url: parsed.clone(),
        scheme: parsed.scheme().to_string(),
        secure,
        host,
        port,
        path,
        canonical: parsed.to_string(),
    })
}

/// Parse an `http://`/`https://` URL for the HTTP client.
fn parse_url(input: &str) -> Result<ParsedUrl> {
    let parsed =
        Url::parse(input).map_err(|e| Error::Network(format!("invalid URL {input:?}: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::Network(format!(
            "URL must be http:// or https:// (got scheme {:?} in {input:?})",
            parsed.scheme()
        )));
    }
    parsed_url_from_url(&parsed, input)
}

/// Parse a `ws://`/`wss://` URL for WebSocket dials.
fn parse_ws_url(input: &str) -> Result<ParsedUrl> {
    let parsed =
        Url::parse(input).map_err(|e| Error::Network(format!("invalid URL {input:?}: {e}")))?;
    if !matches!(parsed.scheme(), "ws" | "wss") {
        return Err(Error::Network(format!(
            "URL must be ws:// or wss:// (got scheme {:?} in {input:?})",
            parsed.scheme()
        )));
    }
    parsed_url_from_url(&parsed, input)
}

/// The string handed to the filter hook for a dial.
///
/// This is the parsed URL's canonical serialisation with one
/// adjustment: every `@` after the authority is percent-encoded.
/// Since M3-07 `spiral-filter`'s `extract_host` parses with the
/// same WHATWG parser, so the encoding is now belt-and-braces:
/// it keeps the authority the only host a plain splitter could
/// find in the string, without changing the dialled URL.
fn filter_consultation_url(canonical: &str) -> String {
    let Some(authority_start) = canonical.find("://") else {
        return canonical.to_string();
    };
    let authority_start = authority_start + 3;
    let tail_start = canonical[authority_start..]
        .find('/')
        .map(|offset| authority_start + offset)
        .unwrap_or(canonical.len());
    let mut out = String::with_capacity(canonical.len());
    out.push_str(&canonical[..tail_start]);
    for c in canonical[tail_start..].chars() {
        if c == '@' {
            out.push_str("%40");
        } else {
            out.push(c);
        }
    }
    out
}

/// Build the `Host` header value for a dial.
///
/// Includes the port only when it is not the scheme's default,
/// per RFC 9110 §7.2. IPv6 literals (given unbracketed, as the
/// resolver wants them) are bracketed here.
fn host_header(host: &str, port: u16, secure: bool) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let default_port = if secure { 443 } else { 80 };
    if port == default_port {
        host
    } else {
        format!("{host}:{port}")
    }
}

/// Format a [`HeaderValue`] for the response header map. Non-UTF-8
/// values are rendered lossily — header values on the wire are
/// opaque bytes, but the `HttpResponse` shape is stringly-typed.
fn header_value_to_string(value: &HeaderValue) -> String {
    value.to_str().unwrap_or("").to_string()
}

/// Collapse raw `(name, value)` response headers into the
/// `HttpResponse` map shape (later values win, matching the
/// pre-M2-10 behaviour for duplicate singleton headers).
fn headers_to_map(headers: &[(String, String)]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (name, value) in headers {
        map.insert(name.clone(), value.clone());
    }
    map
}

/// Extract every `set-cookie` value (duplicates preserved — the
/// cookie jar needs all of them, the map shape cannot hold them).
fn set_cookie_values(headers: &[(String, String)]) -> Vec<String> {
    headers
        .iter()
        .filter(|(name, _)| name == "set-cookie")
        .map(|(_, value)| value.clone())
        .collect()
}

/// Whether a header list carries `name` (case-insensitive).
fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
}

/// Decode a completed wire body when the response calls for
/// it (M3-62): the stage list comes from `Content-Encoding`,
/// HEAD answers and bodiless statuses stay wire-faithful, an
/// empty wire body stays empty, and `skip_decode` (a caller
/// `Range`, or a redirect response whose body nobody renders)
/// leaves the bytes untouched. Returns the body and whether a
/// transform actually ran (so the caller can strip the now
/// false `Content-Encoding`/`Content-Length`).
fn decode_wire_body(
    status: u16,
    is_head: bool,
    headers: &[(String, String)],
    wire: Vec<u8>,
    max_decompressed: usize,
    skip_decode: bool,
) -> Result<(Vec<u8>, bool)> {
    if skip_decode || is_head || wire.is_empty() || matches!(status, 204 | 205 | 304) {
        return Ok((wire, false));
    }
    let stages = compression::parse_content_encoding_headers(headers)?;
    if !compression::encodings_transform(&stages) {
        return Ok((wire, false));
    }
    let decoded = compression::decode_all(&stages, &wire, max_decompressed)?;
    Ok((decoded, true))
}

/// The caller-visible header map for a response: after a
/// decode, `content-encoding` and `content-length` describe
/// bytes the caller no longer has, so both are removed.
fn response_headers_map(headers: &[(String, String)], decoded: bool) -> HashMap<String, String> {
    let mut map = headers_to_map(headers);
    if decoded {
        map.remove("content-encoding");
        map.remove("content-length");
    }
    map
}

/// Headers for a response served from the cache: the stored
/// headers with `Age` refreshed to the entry's current age
/// (RFC 9111 §5.1) and `Set-Cookie` removed — the cookie was
/// applied when the entry was stored, and replaying it in
/// the served headers would let a consumer apply it twice.
fn cached_response_headers(
    entry: &http_cache::CacheEntry,
    now: SystemTime,
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = entry
        .headers
        .iter()
        .filter(|(name, _)| {
            !name.eq_ignore_ascii_case("age") && !name.eq_ignore_ascii_case("set-cookie")
        })
        .cloned()
        .collect();
    headers.push(("age".to_string(), entry.age_at(now).as_secs().to_string()));
    headers
}

/// A failure to load from `host`, for a known reason.
fn load_error(cause: LoadFailure, host: &str, detail: String) -> Error {
    Error::Load {
        cause,
        host: host.to_string(),
        detail,
    }
}

/// Whether `status` is a redirect the client follows when a
/// `Location` header is present.
fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Method/body rewriting for a redirect (RFC 9110 §15.4):
/// 303 always drops to GET (HEAD stays HEAD); 301/302 drop POST
/// to GET; 307/308 replay method and body verbatim.
fn redirect_rewrite(status: u16, method: &Method, chunks: &[Bytes]) -> (Method, Vec<Bytes>) {
    match status {
        303 => {
            if *method == Method::HEAD {
                (Method::HEAD, chunks.to_vec())
            } else {
                (Method::GET, Vec::new())
            }
        }
        301 | 302 if *method == Method::POST => (Method::GET, Vec::new()),
        _ => (method.clone(), chunks.to_vec()),
    }
}

/// Parse a method name for [`Client::request`]. Names are
/// uppercased first (wire methods are case-sensitive tokens and
/// the standard constants are uppercase; `Method::from_bytes`
/// would otherwise read `post` as a distinct extension method).
fn parse_method(method: &str) -> Result<Method> {
    method
        .to_ascii_uppercase()
        .parse::<Method>()
        .map_err(|e| Error::Network(format!("invalid HTTP method {method:?}: {e}")))
}

/// TLS connector state: ready, or the build failure to surface
/// verbatim on the first https dial (construction is infallible
/// for API compatibility; the failure is never swallowed, it is
/// reported at dial time).
enum TlsState {
    Ready(TlsConnector),
    Failed(String),
}

/// Where a hop's new connections come from.
enum Route {
    /// Resolved (and egress-checked) here; dial each in turn.
    Direct(Vec<IpAddr>),
    /// Requested from the installed connector.
    Connector(Arc<dyn Connector>),
}

/// One wire exchange's response, before the redirect/streaming
/// decision: raw headers (duplicates intact) plus the live body.
struct RawHop {
    status: u16,
    headers: Vec<(String, String)>,
    body: Incoming,
    sender: pool::Sender,
    key: PoolKey,
    /// When the response headers arrived (cache freshness
    /// is judged from receipt, not body completion).
    received_at: SystemTime,
}

/// Everything a hop needs, computed once per URL (initial or
/// redirect target): egress + filter verdicts plus the cookie
/// context for this exact origin/partition. Security-suite
/// field (M2-11): `referer` is the value to send on the wire
/// (already policy-filtered).
struct Prepared {
    parsed: ParsedUrl,
    storage_key: StorageKey,
    request_info: cookies::RequestInfo,
    same_site: bool,
    top_level: bool,
    /// Connector-facing top-level flag (M3-24 review round
    /// 3): true only for real navigations (no context, or a
    /// navigation context). Subresource fetches under a
    /// document context are `false` even when first-party
    /// for cookies (`top_level` above is unchanged), so the
    /// broker applies Local Network Access to them and
    /// their redirect hops instead of treating them as
    /// navigations.
    purpose_top_level: bool,
    referer: Option<String>,
}

/// Per-exchange knobs for one hop beyond method/body/target:
/// the `Content-Type` to send, extra exchange headers (CORS
/// preflight, M3-07), and whether jar cookies ride along
/// (preflights never carry cookies).
#[derive(Debug, Clone, Copy)]
struct HopOptions<'a> {
    content_type: Option<&'a str>,
    extra_headers: &'a [(String, String)],
    send_cookies: bool,
    /// Advertise `Accept-Encoding` on this hop (M3-62):
    /// every actual request unless it carries a caller
    /// `Range`; never a CORS preflight.
    advertise_encoding: bool,
}

/// The per-hop CORS snapshot (M3-47): the effective origin
/// serialisation (the document's, or the literal `null` once
/// a redirect tainted it per Fetch's redirect-taint rule),
/// the `Origin` header value for the actual request (Fetch
/// §3.2, referrer-policy mediated for non-CORS requests),
/// whether the hop is cross-origin with the document,
/// whether it is CORS-mode (`fetch_kind == Connect` — the
/// `fetch()`/XHR model; every other kind is a no-cors embed
/// or navigation), and whether it is a form submission.
/// Computed once per hop by [`Client::cors_hop_context`];
/// `None` (no context, or a navigation context) means no CORS
/// surface fires at all.
#[derive(Debug, Clone)]
struct CorsHopContext {
    origin: String,
    actual_origin: Option<String>,
    cross_origin: bool,
    cors_mode: bool,
    is_form: bool,
}

/// A streamed response: headers are final (redirects already
/// followed), the body arrives chunk by chunk via
/// [`StreamingResponse::next_chunk`]. Dropping the response
/// mid-body abandons the connection (it is not pooled); reading
/// to the end returns it to the pool when reusable.
pub struct StreamingResponse {
    status: u16,
    headers: HashMap<String, String>,
    final_url: String,
    body: Option<Incoming>,
    sender: Option<pool::Sender>,
    pool: Arc<ConnectionPool>,
    /// Boxed for size (see `memory`): the pool key's two
    /// strings otherwise dominate this response's footprint
    /// inside caller enums.
    key: Box<PoolKey>,
    /// A cache-served body: already-decoded bytes and the
    /// cursor into them (`body`/`sender` are `None`). Boxed
    /// to keep this response small enough to sit in caller
    /// enums without a large-variant penalty.
    memory: Option<Box<(Vec<u8>, usize)>>,
    /// Live decode state for a `Content-Encoding` body
    /// (M3-62): the pull decoder and the feed it drains. Raw
    /// chunks are pulled from `body` into the feed on demand.
    decoder: Option<Box<dyn std::io::Read + Send>>,
    feed: Option<compression::SharedFeed>,
    saw_wire: bool,
    decoded_total: usize,
    max_decompressed: usize,
    /// Wire-body tee for the HTTP cache (M3-62), stored on
    /// clean completion only. Boxed for size (see `memory`).
    pending_store: Option<Box<http_cache::PendingStore>>,
}

impl StreamingResponse {
    /// HTTP status of the final response.
    #[must_use]
    pub fn status(&self) -> u16 {
        self.status
    }

    /// Response headers (lowercased name → value, last wins).
    #[must_use]
    pub fn headers(&self) -> &HashMap<String, String> {
        &self.headers
    }

    /// The final URL after redirects.
    #[must_use]
    pub fn final_url(&self) -> &str {
        &self.final_url
    }

    /// Read the next body chunk, or `None` at end of body.
    /// Each chunk read gets its own [`REQUEST_TIMEOUT`] budget.
    /// A `Content-Encoding` body arrives already decoded (and
    /// bounded by the client's decompressed-size limit); a
    /// cache-served body arrives from memory.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure or
    /// timeout; the response is then dead (further calls return
    /// `Ok(None)` only after a clean end).
    pub async fn next_chunk(&mut self) -> Result<Option<Bytes>> {
        if let Some(mem) = &mut self.memory {
            let (data, pos) = &mut **mem;
            if *pos >= data.len() {
                return Ok(None);
            }
            let end = (*pos + 16 * 1024).min(data.len());
            let chunk = Bytes::copy_from_slice(&data[*pos..end]);
            *pos = end;
            return Ok(Some(chunk));
        }
        if self.decoder.is_some() {
            return self.next_decoded_chunk().await;
        }
        match self.read_raw_chunk().await? {
            Some(data) => {
                if let Some(pending) = &mut self.pending_store {
                    pending.push(&data);
                }
                Ok(Some(data))
            }
            None => {
                self.finish_live();
                Ok(None)
            }
        }
    }

    /// One raw wire chunk from the live body (trailers
    /// skipped), without pool/store finalisation: `None` at
    /// wire end, connection still held in `sender` for the
    /// caller to pool on clean completion.
    async fn read_raw_chunk(&mut self) -> Result<Option<Bytes>> {
        loop {
            let Some(body) = self.body.as_mut() else {
                return Ok(None);
            };
            let frame = match timeout(REQUEST_TIMEOUT, body.frame()).await {
                Ok(frame) => frame,
                Err(_) => {
                    self.discard_live();
                    return Err(Error::Network("streamed body chunk timed out".to_string()));
                }
            };
            match frame {
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        return Ok(Some(data));
                    }
                    // Trailers frame: loop for the following
                    // data/end rather than ending early.
                }
                None => {
                    self.body = None;
                    return Ok(None);
                }
                Some(Err(e)) => {
                    self.discard_live();
                    return Err(Error::Network(format!("reading streamed body failed: {e}")));
                }
            }
        }
    }

    /// One decoded chunk (M3-62): pull decoder output, feeding
    /// it raw wire chunks whenever it asks (`WouldBlock` from
    /// the feed). Decoder end before wire end drains the wire
    /// so trailing garbage is caught rather than pooled.
    async fn next_decoded_chunk(&mut self) -> Result<Option<Bytes>> {
        loop {
            let mut outbuf = [0u8; 8192];
            let read = match self.decoder.as_mut() {
                Some(decoder) => decoder.read(&mut outbuf),
                None => return Ok(None),
            };
            match read {
                Ok(0) => {
                    while let Some(chunk) = match self.read_raw_chunk().await {
                        Ok(chunk) => chunk,
                        Err(e) => {
                            self.discard_live();
                            return Err(e);
                        }
                    } {
                        self.tee_and_feed(&chunk);
                    }
                    self.feed_set_eof();
                    if self.feed_pending() > 0 {
                        self.discard_live();
                        return Err(Error::Network(
                            "trailing bytes after compressed stream end".to_string(),
                        ));
                    }
                    self.decoder = None;
                    self.feed = None;
                    self.finish_live();
                    return Ok(None);
                }
                Ok(n) => {
                    self.decoded_total = self.decoded_total.saturating_add(n);
                    if self.max_decompressed > 0 && self.decoded_total > self.max_decompressed {
                        let limit = self.max_decompressed;
                        self.discard_live();
                        return Err(Error::Network(format!(
                            "decompressed response body exceeds the {limit}-byte limit"
                        )));
                    }
                    return Ok(Some(Bytes::copy_from_slice(&outbuf[..n])));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    match self.read_raw_chunk().await {
                        Ok(Some(chunk)) => self.tee_and_feed(&chunk),
                        Ok(None) => {
                            if !self.saw_wire {
                                // An encoded claim on an empty
                                // wire body decodes to empty.
                                self.decoder = None;
                                self.feed = None;
                                self.finish_live();
                                return Ok(None);
                            }
                            self.feed_set_eof();
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(e) => {
                    self.discard_live();
                    return Err(Error::Network(format!(
                        "decoding streamed response body failed: {e}"
                    )));
                }
            }
        }
    }

    fn tee_and_feed(&mut self, chunk: &[u8]) {
        self.saw_wire = true;
        if let Some(pending) = &mut self.pending_store {
            pending.push(chunk);
        }
        if let Some(feed) = &self.feed {
            let mut feed = feed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            feed.push(chunk);
        }
    }

    fn feed_set_eof(&self) {
        if let Some(feed) = &self.feed {
            let mut feed = feed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            feed.set_eof();
        }
    }

    fn feed_pending(&self) -> usize {
        match &self.feed {
            Some(feed) => feed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pending_len(),
            None => 0,
        }
    }

    /// Clean end of the live body: store any pending cache
    /// candidate and return the connection to the pool.
    fn finish_live(&mut self) {
        if let Some(pending) = self.pending_store.take() {
            pending.finish();
        }
        if let Some(sender) = self.sender.take() {
            if !self.pool.checkin((*self.key).clone(), sender) {
                log::debug!("streamed connection not pooled (closed or at cap)");
            }
        }
    }

    /// Dead live body: no pooling, no cache store.
    fn discard_live(&mut self) {
        self.body = None;
        self.sender = None;
        self.pending_store = None;
        self.decoder = None;
        self.feed = None;
    }

    /// Consume the whole body into an [`HttpResponse`].
    ///
    /// # Errors
    ///
    /// Propagates [`StreamingResponse::next_chunk`] failures.
    pub async fn collect(mut self) -> Result<HttpResponse> {
        let mut body = Vec::new();
        while let Some(chunk) = self.next_chunk().await? {
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse {
            status: self.status,
            headers: std::mem::take(&mut self.headers),
            body,
            final_url: self.final_url.clone(),
        })
    }
}

/// Generic-bound HTTP client.
///
/// `Client<R: Resolver>` takes a DNS resolver by **generic
/// bound**, not `Box<dyn Resolver>` (ADR 0004: the `Resolver`
/// trait's native `async fn` is not dyn-compatible).
///
/// Every request path — buffered, streamed, WebSocket — runs:
/// parse → HSTS rewrite → mixed-content check → egress policy
/// (URL) → filter hook → DNS → egress policy (addresses) →
/// cookie send → pooled exchange → cookie store → HSTS record
/// → redirect decision (buffered/streaming entry points).
///
/// # Security suite (M2-11)
///
/// [`Client::set_security_context`] installs the embedding
/// document's context (document URL, its parsed security
/// headers, and whether the fetch is a navigation). With a
/// context the client enforces, per hop:
///
/// - **Mixed content**: an `https`/`wss` document fetching a
///   plain scheme is refused before dialling.
/// - **CSP**: the document bundle's policies decide URL
///   fetches (scripts, styles, images, connects, …) — the
///   browser binary's slice passes the document bundle here.
/// - **COEP/CORP**: a `require-corp` document's cross-origin
///   fetches need a CORP grant from the response (checked on
///   the live hop before the body is trusted).
/// - **Referrer-Policy**: the wire `Referer` is the
///   policy-filtered value computed per hop.
/// - **HSTS**: responses record their
///   `Strict-Transport-Security` policy; later `http://`
///   fetches to covered hosts are rewritten to `https://`
///   before dialling (including across redirect hops).
///
/// With no context (the pre-M2-11 default, used by the
/// loopback slice and the M2-10 suites) none of these checks
/// fire and no `Referer` is sent — behaviour is unchanged.
///
/// # Filter hook
///
/// `Client` holds an `Option<Box<dyn FilterHook>>`, default
/// `None` (no-op), matching the pre-M2-10 contract. A `Block`
/// decision surfaces as `Err(Error::Network(...))`.
pub struct Client<R: Resolver> {
    resolver: R,
    user_agent: String,
    filter: Option<Box<dyn FilterHook>>,
    egress_policy: Option<EgressPolicy>,
    /// When set, every new connection comes from this connector
    /// instead of local resolve + dial (M3-34, ADR 0039).
    connector: Option<Arc<dyn Connector>>,
    pool: Arc<ConnectionPool>,
    /// Cookie backend (M3-56, ADR 0046): a local jar by
    /// default; the browser process installs its shared,
    /// persisted store (directly, or mediated over the
    /// broker in renderers).
    cookies: Arc<dyn CookieStore>,
    tls: TlsState,
    max_redirects: usize,
    top_site: Option<Origin>,
    /// Security-suite state (M2-11): the embedding document's
    /// context plus the HSTS host store. `None` context means
    /// first-party navigation semantics (no mixed-content or
    /// CSP surface).
    security: Arc<Mutex<SecurityState>>,
    /// HTTP cache (M3-62, ADR 0052): a private memory cache,
    /// enabled by default; `None` disables lookup and store.
    http_cache: Option<Arc<HttpCache>>,
    /// Decompressed-size cap in bytes (M3-62); `0` unlimited.
    max_decompressed_bytes: usize,
}

/// The embedding-document context installed for one fetch
/// chain (M2-11). Installed with
/// [`Client::set_security_context`]; cleared with `None`.
#[derive(Debug, Clone)]
pub struct SecurityContext {
    /// The embedding document URL (the authority for CSP
    /// `'self'`, mixed content, and referrer computation).
    pub document_url: Url,
    /// The document response's security headers (CSP bundle,
    /// COEP, referrer policy, …). Empty for documents fetched
    /// without headers (e.g. synthetic embedding).
    pub document_headers: ResponseSecurityHeaders,
    /// Whether this fetch is a top-level navigation. Mixed
    /// content and CSP fetch checks apply to subresource
    /// fetches; a navigation is the fetch *of* the document
    /// itself, so it is never CSP- or mixed-content-blocked by
    /// its own (not-yet-known) policies. Navigations also send
    /// no `Referer`: this context models the embedding
    /// document, not a navigation source document, and the
    /// source document's referrer policy is applied by the
    /// navigation layer when it wires navigations (recorded
    /// left open in M2-11). Until then, no header is the
    /// privacy-safe reading.
    pub is_navigation: bool,
    /// The CSP fetch kind for subresource fetches (the
    /// document parser knows whether a request is a script,
    /// image, connect, …; the wire client does not). Ignored
    /// for navigations.
    pub fetch_kind: policy::CspFetchKind,
    /// The page that started a top-level navigation, or `None`
    /// when no page did (a typed address). Its site is compared
    /// with each hop's to decide whether `SameSite=Strict`
    /// cookies may be sent (M3-49). Ignored for subresources.
    pub navigation_initiator: Option<Url>,
}

/// The context installed *before* fetching a top-level
/// navigation (M3-22): no document policies are known yet, so
/// the fetch itself is never CSP- or mixed-content-blocked,
/// while HSTS upgrades and the filter still apply per hop.
#[must_use]
pub fn navigation_security_context(url: &Url) -> SecurityContext {
    SecurityContext {
        document_url: url.clone(),
        document_headers: ResponseSecurityHeaders::default(),
        is_navigation: true,
        fetch_kind: policy::CspFetchKind::ScriptElem,
        navigation_initiator: None,
    }
}

/// The context installed *after* a document arrives (M3-22):
/// response-header policies merged with `<meta>`-delivered
/// policies from the parsed document. Meta CSP policies are
/// appended (every policy must pass — intersection semantics
/// in [`ResponseSecurityHeaders::csp_allows`]); the header
/// `Referrer-Policy` wins over the meta value when both are
/// present. Subresource fetches through the same client are
/// then governed by this context.
#[must_use]
pub fn document_security_context(
    document_url: &Url,
    headers: &ResponseSecurityHeaders,
    meta_csp: &[String],
    meta_referrer_policy: Option<&str>,
) -> SecurityContext {
    let mut merged = headers.clone();
    merged
        .content_security_policies
        .extend(meta_csp.iter().cloned());
    if merged.referrer_policy.is_none() {
        merged.referrer_policy = meta_referrer_policy.map(str::to_string);
    }
    SecurityContext {
        document_url: document_url.clone(),
        document_headers: merged,
        is_navigation: false,
        fetch_kind: policy::CspFetchKind::ScriptElem,
        navigation_initiator: None,
    }
}

/// Mutable security-suite state: the installed document
/// context and the HSTS host store (shared across fetches on
/// this client).
#[derive(Clone)]
struct SecurityState {
    context: Option<SecurityContext>,
    hsts: policy::HstsStore,
    /// Successful CORS preflights awaiting reuse (M3-47:
    /// `Access-Control-Max-Age` caching, Fetch §3.2.5), keyed
    /// by the full request identity and expiring at the stored
    /// instants on this state's monotonic clock. Like the HSTS
    /// store it is long-lived client memory across documents —
    /// the key carries the origin, so sharing across documents
    /// on one origin is exactly the spec's cache.
    preflight_cache: HashMap<PreflightCacheKey, Duration>,
    /// Monotonic-clock origin for HSTS ages: `std::time::Instant`
    /// readings converted to elapsed `Duration`s against this
    /// base at install time.
    clock_base: std::time::Instant,
}

/// One cached-preflight identity (M3-47): a cached grant covers
/// exactly the request it was fetched for — same origin, URL,
/// credentials mode, method and caller headers — and nothing
/// broader. The header set stays a sorted vector of pairs, never
/// a joined string: caller values may legally contain `,` and
/// `:`, so serialising pairs into one string would let distinct
/// header sets collide onto one key (fix round, PR #207).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PreflightCacheKey {
    origin: String,
    url: String,
    credentials: bool,
    method: String,
    headers: Vec<(String, String)>,
}

/// Upper bound on cached preflights (M3-47): the earliest
/// expiring entry is evicted past it, so a hostile server
/// cannot grow the cache without bound by minting URLs.
const MAX_CACHED_PREFLIGHTS: usize = 256;

impl SecurityState {
    fn new() -> Self {
        Self {
            context: None,
            hsts: policy::HstsStore::new(),
            preflight_cache: HashMap::new(),
            clock_base: std::time::Instant::now(),
        }
    }

    /// Elapsed duration for the HSTS store's clock.
    fn now(&self) -> Duration {
        self.clock_base.elapsed()
    }

    /// Whether `key` holds a live cached preflight grant.
    /// Expired entries are pruned on the way past, so the map
    /// cannot accumulate dead grants.
    fn preflight_cache_hit(&mut self, key: &PreflightCacheKey) -> bool {
        let now = self.now();
        self.preflight_cache.retain(|_, expiry| *expiry > now);
        self.preflight_cache.contains_key(key)
    }

    /// Record a successful preflight grant for `key`, expiring
    /// `max_age` from now (already defaulted and capped by
    /// [`policy::cors_preflight_cache_duration`]). A zero
    /// duration inserts nothing: it must neither evict a live
    /// grant for the same key nor store an already-expired
    /// entry (a server advertising `Access-Control-Max-Age: 0`
    /// must not shorten a still-live grant).
    fn store_preflight_cache(&mut self, key: PreflightCacheKey, max_age: Duration) {
        if max_age.is_zero() {
            return;
        }
        let now = self.now();
        self.preflight_cache.retain(|_, expiry| *expiry > now);
        while self.preflight_cache.len() >= MAX_CACHED_PREFLIGHTS {
            let earliest = self
                .preflight_cache
                .iter()
                .min_by_key(|(_, expiry)| **expiry)
                .map(|(k, _)| k.clone());
            match earliest {
                Some(victim) => {
                    self.preflight_cache.remove(&victim);
                }
                None => break,
            }
        }
        self.preflight_cache.insert(key, now + max_age);
    }
}

impl<R: Resolver> Client<R> {
    /// Shared construction: production TLS connector (webpki
    /// roots), empty cookie jar, empty pool, 5 redirects.
    fn with_defaults(resolver: R, user_agent: String) -> Self {
        Self {
            resolver,
            user_agent,
            filter: None,
            egress_policy: None,
            connector: None,
            pool: Arc::new(ConnectionPool::new()),
            cookies: Arc::new(LocalCookieStore::new(CookieJar::new())),
            tls: match TlsConnector::new() {
                Ok(connector) => TlsState::Ready(connector),
                Err(e) => TlsState::Failed(e.to_string()),
            },
            max_redirects: DEFAULT_MAX_REDIRECTS,
            top_site: None,
            security: Arc::new(Mutex::new(SecurityState::new())),
            http_cache: Some(Arc::new(HttpCache::new())),
            max_decompressed_bytes: compression::DEFAULT_MAX_DECOMPRESSED_BYTES,
        }
    }

    /// Construct a `Client` that uses the given resolver.
    /// `https://` dials use the production webpki-roots connector.
    pub fn new(resolver: R) -> Self {
        Self::with_defaults(
            resolver,
            format!("SpiralBrowser/{}", env!("CARGO_PKG_VERSION")),
        )
    }

    /// Construct a `Client` with a custom `User-Agent` string.
    pub fn with_user_agent(resolver: R, user_agent: impl Into<String>) -> Self {
        Self::with_defaults(resolver, user_agent.into())
    }

    /// Construct a `Client` dialling `https://`/`wss://` through
    /// `connector` instead of the production roots (used by tests
    /// with a private CA, and by embedders with their own store).
    pub fn with_tls_connector(resolver: R, connector: TlsConnector) -> Self {
        let mut client = Self::new(resolver);
        client.tls = TlsState::Ready(connector);
        client
    }

    /// The `User-Agent` string this client will send.
    #[must_use]
    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    /// Borrow the underlying resolver.
    #[must_use]
    pub fn resolver(&self) -> &R {
        &self.resolver
    }

    /// Install (or replace) the filter hook.
    pub fn set_filter(&mut self, filter: Option<Box<dyn FilterHook>>) {
        self.filter = filter;
    }

    /// Borrow the installed filter hook, if any.
    #[must_use]
    pub fn filter(&self) -> Option<&dyn FilterHook> {
        self.filter.as_deref()
    }

    /// The policy name advertised by the installed filter, or
    /// `"none"` if no filter is installed.
    #[must_use]
    pub fn filter_policy_name(&self) -> &str {
        self.filter
            .as_deref()
            .map(|f| f.policy_name())
            .unwrap_or("none")
    }

    /// Install (or remove) the egress-confinement policy. Default
    /// is none installed (pre-M2-10 behaviour); embedders serving
    /// untrusted/agent-driven requests should install
    /// [`EgressPolicy::confined`].
    pub fn set_egress_policy(&mut self, policy: Option<EgressPolicy>) {
        self.egress_policy = policy;
    }

    /// Install the confined egress policy
    /// ([`EgressPolicy::confined`]): loopback/private/link-local
    /// destinations refused, per hop, on the canonical URL and
    /// every resolved address. This is the posture for
    /// agent-driven or otherwise untrusted requests (M2-18
    /// installs it on the agent path from the browser process).
    pub fn confine_egress(&mut self) {
        self.egress_policy = Some(EgressPolicy::confined());
    }

    /// Install (or remove) a [`Connector`]. With one installed the
    /// client neither resolves nor dials: each new connection is
    /// requested from the connector (the sandboxed renderer's
    /// socket broker, ADR 0039), and TLS, HTTP, pooling and
    /// WebSockets run over the stream it returns. URL-level
    /// checks (security context, egress URL check, filter) still
    /// run here; address-level egress is the connector's job.
    pub fn set_connector(&mut self, connector: Option<Arc<dyn Connector>>) {
        self.connector = connector;
    }

    /// Borrow the installed egress policy, if any.
    #[must_use]
    pub fn egress_policy(&self) -> Option<&EgressPolicy> {
        self.egress_policy.as_ref()
    }

    /// Set how many redirects a request may follow (default
    /// [`DEFAULT_MAX_REDIRECTS`]). `0` disables following.
    pub fn set_max_redirects(&mut self, max_redirects: usize) {
        self.max_redirects = max_redirects;
    }

    /// The current redirect budget.
    #[must_use]
    pub fn max_redirects(&self) -> usize {
        self.max_redirects
    }

    /// Set the embedding top-level site for cookie partitioning
    /// (`Some`) or first-party operation (`None`, the default).
    ///
    /// M3-07: the supplied origin is reduced here to its site
    /// (scheme + registrable domain under the public suffix
    /// list, port dropped — [`psl::site_for_origin`]), so
    /// callers may pass any origin on the embedding site
    /// instead of pre-reducing it. When no site is set, the
    /// site is derived per hop from the installed
    /// [`SecurityContext`]'s document URL (see `prepare`).
    pub fn set_top_level_site(&mut self, site: Option<Origin>) {
        self.top_site = site.map(|origin| psl::site_for_origin(&origin));
    }

    /// The shared connection pool (inspection and cap changes
    /// happen through the returned `Arc`).
    #[must_use]
    pub fn connection_pool(&self) -> Arc<ConnectionPool> {
        Arc::clone(&self.pool)
    }

    /// Replace the connection pool (e.g. a disabled pool via
    /// `ConnectionPool::with_max_idle(0)` for dial-per-request
    /// behaviour). Pooled senders in the old pool are dropped.
    pub fn set_connection_pool(&mut self, pool: Arc<ConnectionPool>) {
        self.pool = pool;
    }

    /// The HTTP cache in use (M3-62), or `None` when disabled.
    /// The returned `Arc` is the live cache: embedders may
    /// inspect or clear it, but entries populate through
    /// fetches.
    #[must_use]
    pub fn http_cache(&self) -> Option<Arc<HttpCache>> {
        self.http_cache.clone()
    }

    /// Replace the HTTP cache (M3-62), or disable caching
    /// entirely with `None`. A fresh
    /// [`HttpCache::with_max_bytes`] gives a smaller budget;
    /// install before first use (entries in the previous
    /// cache stay there).
    pub fn set_http_cache(&mut self, cache: Option<Arc<HttpCache>>) {
        self.http_cache = cache;
    }

    /// The decompressed-size cap in bytes (M3-62); `0` means
    /// unlimited.
    #[must_use]
    pub fn max_decompressed_bytes(&self) -> usize {
        self.max_decompressed_bytes
    }

    /// Set the decompressed-size cap (M3-62): a response
    /// whose decoded body would exceed it fails instead of
    /// being handed over (buffered and streaming alike).
    /// `0` disables the cap — only for embedders whose
    /// consumers bound memory themselves. The default is
    /// [`compression::DEFAULT_MAX_DECOMPRESSED_BYTES`].
    pub fn set_max_decompressed_bytes(&mut self, max: usize) {
        self.max_decompressed_bytes = max;
    }

    /// Number of cookies currently in the jar (as far as
    /// the installed [`CookieStore`] can report locally).
    #[must_use]
    pub fn cookie_count(&self) -> usize {
        self.cookies.len()
    }

    /// Empty the cookie jar (where the installed
    /// [`CookieStore`] supports it locally).
    pub fn clear_cookies(&self) {
        self.cookies.clear();
    }

    /// Replace the cookie backend (M3-56, ADR 0046): the
    /// browser process installs its shared, persisted
    /// store here (directly for its own clients, or
    /// broker-mediated in renderers). Cookies already in
    /// the previous backend stay there; install before
    /// first use.
    pub fn set_cookie_store(&mut self, store: Arc<dyn CookieStore>) {
        self.cookies = store;
    }

    /// Install (or clear, with `None`) the embedding document's
    /// security context for subsequent fetches (M2-11). The
    /// context decides mixed-content blocking, CSP fetch
    /// authorisation, COEP/CORP, and the wire `Referer` for
    /// every hop (including redirect hops, which recompute the
    /// referrer against their target URL). The HSTS store is
    /// **not** cleared: it is the client's long-lived host
    /// memory across documents.
    pub fn set_security_context(&self, context: Option<SecurityContext>) {
        let mut state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.context = context;
    }

    /// Install a restored HSTS host store (M3-22), replacing
    /// the client's current one. The navigation layer preloads
    /// the per-profile persisted store at client construction
    /// so HSTS upgrades apply from the first hop (including
    /// across renderer restarts); recording from `https`
    /// responses continues into the installed store.
    pub fn install_hsts_store(&self, store: HstsStore) {
        let mut state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.hsts = store;
    }

    /// Snapshot the client's HSTS store for persistence
    /// (M3-22), with entries expiring at `now_unix_secs` plus
    /// their remaining lifetime. Pair with
    /// [`HstsStore::restore`] on a later client.
    #[must_use]
    pub fn hsts_snapshot(&self, now_unix_secs: u64) -> Vec<HstsSnapshotEntry> {
        let state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.hsts.snapshot(state.now(), now_unix_secs)
    }

    /// Whether `key` holds a live cached preflight grant
    /// (M3-47; see [`SecurityState::preflight_cache`]).
    fn preflight_cache_hit(&self, key: &PreflightCacheKey) -> bool {
        let mut state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.preflight_cache_hit(key)
    }

    /// Record a successful preflight grant (M3-47).
    fn store_preflight_cache(&self, key: PreflightCacheKey, max_age: Duration) {
        let mut state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.store_preflight_cache(key, max_age);
    }

    /// The installed security context, if any (cloned snapshot
    /// for inspection; mutation goes through
    /// [`Client::set_security_context`]).
    #[must_use]
    pub fn security_context(&self) -> Option<SecurityContext> {
        self.security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .context
            .clone()
    }

    /// Rewrite `url` under HSTS when a stored policy covers its
    /// host (M2-11). Called on the initial URL and on every
    /// redirect target before preparation; a stored policy only
    /// ever upgrades `http://` → `https://`.
    fn hsts_rewrite_url(&self, url: &Url) -> Url {
        let state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        policy::hsts_rewrite(url, &state.hsts, state.now())
    }

    /// Return the HSTS-upgraded URL when a stored HSTS policy
    /// upgrades `url` (e.g. `http://` → `https://`), or `None`
    /// when `url` is unchanged or unparseable (M3-37).
    #[must_use]
    pub fn hsts_upgrade_target(&self, url: &str) -> Option<String> {
        let parsed = Url::parse(url).ok()?;
        let rewritten = self.hsts_rewrite_url(&parsed);
        (rewritten != parsed).then(|| rewritten.to_string())
    }

    /// Record a response's `Strict-Transport-Security` header
    /// in the HSTS store (M2-11). Only secure responses record
    /// (RFC 6797 §6.1: the header over plain http is ignored) —
    /// `https` fetches and `wss` handshakes alike (M3-47: the
    /// WebSocket handshake surfaces its response headers to
    /// this call). A malformed header records nothing (the
    /// parser's `None` reading) — the failure is observable via
    /// [`parse_hsts`] at the call site that parses it; here it
    /// is a no-op logged at debug, never a swallowed transport
    /// error.
    fn record_hsts(&self, response_url: &Url, headers: &[(String, String)]) {
        if !matches!(response_url.scheme(), "https" | "wss") {
            return;
        }
        let Some(host) = response_url.host_str() else {
            return;
        };
        let value = headers
            .iter()
            .rev()
            .find(|(n, _)| n.eq_ignore_ascii_case("strict-transport-security"))
            .map(|(_, v)| v.clone());
        let Some(value) = value else {
            return;
        };
        let mut state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match policy::parse_hsts(&value) {
            Some(parsed) => {
                let now = state.now();
                state.hsts.store(&host, parsed, now);
            }
            None => {
                log::debug!(
                    "ignoring malformed Strict-Transport-Security header for {}: {:?}",
                    response_url.host_str().unwrap_or_default(),
                    value
                );
            }
        }
    }

    /// The COEP/CORP verdict for one live hop (M2-11): under a
    /// `require-corp` document, a cross-origin response without
    /// a covering CORP grant is refused before its body is
    /// consumed. Same-origin responses and documents without
    /// COEP are never refused here.
    fn check_coep(&self, prepared: &Prepared, response_headers: &[(String, String)]) -> Result<()> {
        let state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(context) = &state.context else {
            return Ok(());
        };
        if context.is_navigation {
            return Ok(());
        }
        let coep = context.document_headers.coep.as_deref().unwrap_or("");
        if coep.trim().is_empty() {
            return Ok(());
        }
        let document = &context.document_url;
        let request = &prepared.parsed.url;
        let same_origin = policy::is_same_origin(document, request);
        // Same-site reduces both hosts to registrable domains
        // under the public suffix list (M3-07): `a.github.io` /
        // `b.github.io` are cross-site, so a `same-site` CORP
        // grant no longer covers a sibling tenant of a suffix.
        let same_site = policy::is_same_site(document, request);
        let corp = response_headers
            .iter()
            .rev()
            .find(|(n, _)| n.eq_ignore_ascii_case("cross-origin-resource-policy"))
            .map(|(_, v)| v.as_str());
        match policy::coep_decision(coep, same_origin, same_site, corp) {
            policy::CoepDecision::Allowed => Ok(()),
            policy::CoepDecision::Blocked => Err(Error::Network(format!(
                "blocked by Cross-Origin-Embedder-Policy (require-corp): {}",
                prepared.parsed.canonical
            ))),
        }
    }

    /// Consult the filter (if installed) on the canonical URL.
    fn check_filter(&self, canonical: &str) -> Result<()> {
        const PARTY: Party = Party::Third;
        let url = filter_consultation_url(canonical);
        if let Some(f) = self.filter.as_deref() {
            match f.should_block(&url, PARTY) {
                Decision::Allow => Ok(()),
                Decision::Block { rule_id, reason } => {
                    log::info!(
                        "Filter blocked: url={} party={:?} rule_id={} reason={}",
                        url,
                        PARTY,
                        rule_id,
                        reason
                    );
                    Err(Error::Network(format!(
                        "blocked by filter (rule_id={rule_id}, policy={}): {reason}",
                        f.policy_name()
                    )))
                }
            }
        } else {
            Ok(())
        }
    }

    /// Parse + HSTS rewrite + security-suite checks (mixed
    /// content, CSP) + egress(URL) + filter + cookie-context
    /// for one hop.
    fn prepare(&self, parsed: &ParsedUrl) -> Result<Prepared> {
        self.prepare_inner(parsed, None)
    }

    /// [`Self::prepare`] with a per-fetch CSP kind override
    /// (M3-51): subresource loads whose kind is not the
    /// installed document context's declared kind (a
    /// stylesheet fetch against a context installed for
    /// scripts) are judged under the override instead, per
    /// hop, exactly as the context kind would be.
    fn prepare_inner(
        &self,
        parsed: &ParsedUrl,
        csp_kind_override: Option<policy::CspFetchKind>,
    ) -> Result<Prepared> {
        // HSTS rewrite happens before every other check so the
        // egress/filter/cookie surfaces all see the final URL.
        let rewritten = self.hsts_rewrite_url(&parsed.url);
        let effective = if rewritten == parsed.url {
            parsed.clone()
        } else {
            parsed_url_from_url(&rewritten, &rewritten.to_string())?
        };
        let (mixed_content_blocked, referer, derived_top_site, sending_page, is_form) = {
            let state = self
                .security
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match &state.context {
                Some(context) if !context.is_navigation => {
                    let blocked =
                        policy::mixed_content_decision(&context.document_url, &effective.url)
                            .is_blocked();
                    let referer = policy::referrer_header(
                        &context.document_url,
                        &effective.url,
                        context.document_headers.referrer_policy(),
                    );
                    // M3-07: the embedding document is the
                    // requester context. Its site (scheme +
                    // registrable domain, PSL-reduced) is the
                    // top-level site for partitioning, so
                    // partitioned cookies/storage no longer
                    // depend on a caller pre-reducing (or even
                    // supplying) the embedding origin.
                    //
                    // Form submissions are exempt from derived
                    // partitioning: in this client model a form
                    // POST adopts the response as the new
                    // top-level document (the renderer's
                    // `agent_submit_post` swaps fetch_kind to
                    // Form for exactly this), so the target's
                    // storage key is first-party — its cookies
                    // are navigation cookies, not third-party
                    // ones to partition away (critical-review
                    // round 1). The SameSite *sending* context
                    // is still computed against the submitting
                    // document below (round 2): first-party
                    // storage does not make a cross-site form
                    // POST same-site for Strict/Lax sending.
                    let is_form = context.fetch_kind == policy::CspFetchKind::Form;
                    let derived_top_site = if is_form {
                        None
                    } else {
                        Origin::parse(&context.document_url.to_string())
                            .map(|document_origin| psl::site_for_origin(&document_origin))
                    };
                    let sending_page = is_form.then(|| context.document_url.clone());
                    (blocked, referer, derived_top_site, sending_page, is_form)
                }
                Some(context) => (
                    false,
                    None,
                    None,
                    context.navigation_initiator.clone(),
                    false,
                ),
                None => (false, None, None, None, false),
            }
        };
        if mixed_content_blocked {
            return Err(Error::Network(format!(
                "blocked as mixed content: {}",
                effective.canonical
            )));
        }
        self.check_csp(&effective, csp_kind_override)?;
        if let Some(policy) = &self.egress_policy {
            policy
                .check_url(&effective.url)
                .map_err(|deny| Error::Network(format!("egress denied: {deny}")))?;
        }
        self.check_filter(&effective.canonical)?;
        let origin = Origin::parse(&effective.canonical).ok_or_else(|| {
            Error::Network(format!(
                "URL has no tuple origin: {:?}",
                effective.canonical
            ))
        })?;
        // The explicit top site wins over the site derived
        // from the embedding document's security context
        // (above), except for a form submission (next). Both
        // are already PSL-reduced to scheme + registrable
        // domain, so the comparison is against the request
        // origin's own site: a same-site request (including a
        // sub-domain of the embedding registrable domain) is
        // first-party, anything else partitions by the top site.
        // A form submission is judged against the submitting
        // page only (M3-47): it adopts its response as the new
        // top-level document, so it is first-party storage with
        // the SameSite sending context computed against the
        // submitting document below — never against a
        // caller-supplied top site. The browser never sets one;
        // an embedder that does must not turn every form POST
        // into a cross-site partitioned submission.
        let effective_top_site = if is_form {
            None
        } else {
            self.top_site.clone().or(derived_top_site)
        };
        let origin_site = psl::site_for_origin(&origin);
        let (storage_key, same_site, top_level) = match &effective_top_site {
            Some(top) if *top != origin_site => (
                StorageKey::partitioned(origin, top.clone()),
                cookies::is_same_site(&effective.url, top),
                false,
            ),
            _ => {
                // First-party storage. For a form submission
                // the SameSite sending context is still judged
                // against the submitting document (a cross-site
                // form POST is cross-site for Strict/Lax
                // sending even though its response cookies are
                // first-party navigation cookies), with
                // top_level true so the Lax-by-default POST
                // allowance applies as for any top-level POST
                // (critical-review round 2). A navigation a page
                // started, such as its GET form, is judged the
                // same way (M3-49); one no page started is
                // same-site.
                let same_site = sending_page
                    .as_ref()
                    .is_none_or(|document| policy::is_same_site(document, &effective.url));
                (StorageKey::first_party(origin), same_site, true)
            }
        };
        let purpose_top_level = {
            let state = self
                .security
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            top_level
                && state
                    .context
                    .as_ref()
                    .is_none_or(|context| context.is_navigation)
        };
        Ok(Prepared {
            request_info: cookies::RequestInfo::from_url(&effective.url),
            parsed: effective,
            storage_key,
            same_site,
            top_level,
            purpose_top_level,
            referer,
        })
    }

    /// The CSP fetch verdict for one hop (M2-11). Subresource
    /// fetches are authorised against the document bundle's
    /// policies (intersection across headers) for the fetch
    /// kind the document context declares; navigations are
    /// never CSP-blocked by their own not-yet-known policies.
    fn check_csp(
        &self,
        parsed: &ParsedUrl,
        kind_override: Option<policy::CspFetchKind>,
    ) -> Result<()> {
        let state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(context) = &state.context else {
            return Ok(());
        };
        if context.is_navigation {
            return Ok(());
        }
        let verdict = context.document_headers.csp_allows(
            kind_override.unwrap_or(context.fetch_kind),
            &context.document_url,
            &parsed.url,
        );
        match verdict {
            policy::CspVerdict::Allowed => Ok(()),
            policy::CspVerdict::Blocked { directive } => Err(Error::Network(format!(
                "blocked by Content-Security-Policy ({directive}): {}",
                parsed.canonical
            ))),
        }
    }

    /// The security-context verdicts for a WebSocket dial
    /// (M2-11 fix round): mixed content, then the CSP
    /// `connect-src` verdict, against the installed document
    /// context. The fetch kind is inherently `Connect` here,
    /// so the context's declared HTTP fetch kind does not
    /// apply. No context (or a navigation context) preserves
    /// the pre-M2-11 dial behaviour, exactly as in `prepare`.
    fn check_ws_security_context(&self, parsed: &ParsedUrl) -> Result<()> {
        let state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(context) = &state.context else {
            return Ok(());
        };
        if context.is_navigation {
            return Ok(());
        }
        if policy::mixed_content_decision(&context.document_url, &parsed.url).is_blocked() {
            return Err(Error::Network(format!(
                "blocked as mixed content: {}",
                parsed.canonical
            )));
        }
        let verdict = context.document_headers.csp_allows(
            policy::CspFetchKind::Connect,
            &context.document_url,
            &parsed.url,
        );
        match verdict {
            policy::CspVerdict::Allowed => Ok(()),
            policy::CspVerdict::Blocked { directive } => Err(Error::Network(format!(
                "blocked by Content-Security-Policy ({directive}): {}",
                parsed.canonical
            ))),
        }
    }

    /// Resolve `host` to every address, egress-checked as a set.
    async fn resolve_addresses(&self, prepared: &Prepared, original: &str) -> Result<Vec<IpAddr>> {
        let host = &prepared.parsed.host;
        let addresses = self.resolver.resolve(host).await.map_err(|e| {
            load_error(
                LoadFailure::NameNotFound,
                host,
                format!("resolving {host} for {original} failed: {e}"),
            )
        })?;
        if addresses.is_empty() {
            return Err(load_error(
                LoadFailure::NameNotFound,
                host,
                format!("Resolver returned no addresses for {host}"),
            ));
        }
        if let Some(policy) = &self.egress_policy {
            policy
                .check_addresses(host, &addresses)
                .map_err(|deny| Error::Network(format!("egress denied: {deny}")))?;
        }
        Ok(addresses)
    }

    /// Over a connected stream: TLS upgrade when secure, hyper
    /// handshake, connection driver spawned.
    async fn finish_dial(&self, parsed: &ParsedUrl, stream: TcpStream) -> Result<pool::Sender> {
        let addr = stream
            .peer_addr()
            .map_err(|e| Error::Network(format!("connected stream has no peer address: {e}")))?;
        if parsed.secure {
            let connector = match &self.tls {
                TlsState::Ready(connector) => connector,
                TlsState::Failed(reason) => {
                    return Err(Error::Network(format!(
                        "https unavailable (TLS connector build failed): {reason}"
                    )));
                }
            };
            let tls_stream = connector.connect(stream, &parsed.host).await?;
            // M3-07: the HTTP version is the server's ALPN
            // choice. `h2` drives an HTTP/2 handshake; anything
            // else (including no selection) is HTTP/1.1, which
            // is also the pre-HTTP/2 behaviour for servers that
            // do not speak ALPN at all.
            if spiral_net::tls::negotiated_alpn(&tls_stream) == Some(b"h2".as_slice()) {
                handshake_sender_http2(TokioIo::new(tls_stream), addr).await
            } else {
                handshake_sender_http1(TokioIo::new(tls_stream), addr).await
            }
        } else {
            handshake_sender_http1(TokioIo::new(stream), addr).await
        }
    }

    /// Dial with address-family racing (M3-07): TCP connects
    /// to `addresses` race (see
    /// [`connector::race_tcp_connect`]); TLS upgrade and the
    /// hyper handshake run on the winning stream. An
    /// unreachable first address (dead IPv6) no longer consumes
    /// the whole request timeout before the next family is
    /// tried — the M3-06 measurement this item exists for.
    ///
    /// M3-47: when the TLS upgrade (or the handshake over it)
    /// fails on the race winner, the remaining addresses are
    /// tried in turn — one broken node or IPv6 middlebox must
    /// not fail a request another address would have served.
    /// Each remaining address gets one TCP connect and one
    /// TLS/handshake attempt; any success wins, and when every
    /// address fails the race winner's error (the first TLS
    /// failure) is the one surfaced.
    async fn dial_any(&self, prepared: &Prepared, addresses: &[IpAddr]) -> Result<pool::Sender> {
        let parsed = &prepared.parsed;
        if addresses.is_empty() {
            return Err(Error::Network(format!(
                "no addresses to dial for {}",
                parsed.host
            )));
        }
        let stream = connector::race_tcp_connect(
            addresses,
            parsed.port,
            REQUEST_TIMEOUT,
            connector::ADDRESS_RACE_STAGGER,
        )
        .await
        .map_err(|failure| ConnectError::from(failure).into_load_error(&parsed.host))?;
        let winner_ip = stream.peer_addr().map(|addr| addr.ip()).ok();
        match self.finish_dial(parsed, stream).await {
            Ok(sender) => Ok(sender),
            Err(first_failure) => {
                for addr in addresses.iter().filter(|ip| Some(**ip) != winner_ip) {
                    let socket = SocketAddr::new(*addr, parsed.port);
                    let stream = match timeout(REQUEST_TIMEOUT, TcpStream::connect(socket)).await {
                        Ok(Ok(stream)) => stream,
                        Ok(Err(e)) => {
                            log::debug!("fallback connect to {socket} failed: {e}");
                            continue;
                        }
                        Err(_) => {
                            log::debug!("fallback connect to {socket} timed out");
                            continue;
                        }
                    };
                    match self.finish_dial(parsed, stream).await {
                        Ok(sender) => return Ok(sender),
                        Err(e) => {
                            log::debug!("fallback TLS/handshake via {socket} failed: {e}");
                        }
                    }
                }
                Err(first_failure)
            }
        }
    }

    /// The `Cookie` header value for one hop (jar lookup under
    /// the hop's partition and SameSite context).
    async fn cookie_header_for(&self, prepared: &Prepared, method: &Method) -> String {
        let context = SendContext {
            same_site: prepared.same_site,
            top_level: prepared.top_level,
            method_is_get: *method == Method::GET,
        };
        let url = prepared.parsed.url.as_str();
        self.cookies
            .cookie_header(
                &url,
                &prepared.request_info,
                &prepared.storage_key,
                context,
                SystemTime::now(),
            )
            .await
    }

    /// The installed document URL (the request origin for
    /// redirect-taint purposes), read once at the start of a
    /// fetch chain.
    fn installed_document_url(&self) -> Option<Url> {
        let state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .context
            .as_ref()
            .map(|context| context.document_url.clone())
    }

    /// Fetch's redirect-taint for one hop: the request's
    /// origin goes opaque (`Origin: null` from the next hop
    /// on) only when the hop crosses origin *and* the URL
    /// being redirected from is already cross-origin with the
    /// request's (document) origin. A first redirect from the
    /// document's own origin to another origin keeps the real
    /// origin: that server is the document's own, so sharing
    /// the origin with the target leaks nothing it did not
    /// already know. With no document context there is no
    /// request origin to taint.
    fn redirect_taints_origin(document: Option<&Url>, current: &Url, next: &Url) -> bool {
        let Some(document) = document else {
            return false;
        };
        !policy::is_same_origin(current, next) && !policy::is_same_origin(document, current)
    }

    /// The CORS snapshot for one hop (M3-47): everything the
    /// preflight gate, the actual-request `Origin` header and
    /// the actual-response check need, read once from the
    /// installed security context so the three surfaces cannot
    /// disagree within a hop.
    fn cors_hop_context(
        &self,
        prepared: &Prepared,
        method: &Method,
        kind_override: Option<policy::CspFetchKind>,
        redirected_cross_origin: bool,
    ) -> Option<CorsHopContext> {
        let state = self
            .security
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let context = state.context.as_ref()?;
        // Navigations are untouched by every CORS surface
        // (task item 2): no preflight, no `Origin`, no
        // actual-response check.
        if context.is_navigation {
            return None;
        }
        let effective_kind = kind_override.unwrap_or(context.fetch_kind);
        // Once a redirect tainted the request's origin (Fetch
        // redirect-taint, computed by the engines), it is
        // opaque: the literal `null`, whatever the document's
        // origin was. Opaque document origins serialise as
        // `null` too, and preflight like any other origin
        // (`Origin: null`, ACAO must echo it): skipping them
        // would send the actual request ungated (M3-07 review
        // round 1).
        let origin = if redirected_cross_origin {
            "null".to_string()
        } else {
            context.document_url.serialised_origin()
        };
        let cross_origin = redirected_cross_origin
            || !policy::is_same_origin(&context.document_url, &prepared.parsed.url);
        let cors_mode = effective_kind == policy::CspFetchKind::Connect;
        // Fetch §3.2: the actual request's `Origin` value. A
        // CORS-mode request appends the (possibly tainted)
        // origin unchanged; a non-CORS non-GET/HEAD request
        // (a form POST above all) goes through the referrer
        // policy switch, so `no-referrer` and its kin send
        // `null` instead of identifying the page.
        let actual_origin = policy::origin_header_value(
            &context.document_url,
            &prepared.parsed.url,
            &origin,
            context.document_headers.referrer_policy(),
            cors_mode,
            matches!(*method, Method::GET | Method::HEAD),
        );
        Some(CorsHopContext {
            origin,
            actual_origin,
            cross_origin,
            cors_mode,
            is_form: effective_kind == policy::CspFetchKind::Form,
        })
    }

    /// The `Origin` header value for an actual request,
    /// precomputed per hop by [`Self::cors_hop_context`] under
    /// Fetch §3.2 ("append an `Origin` header"): CORS-mode
    /// requests and non-GET/HEAD requests under a document
    /// context carry one (form POSTs included, with the
    /// referrer policy able to reduce a non-CORS value to
    /// `null`); plain no-cors subresource GETs carry none, and
    /// neither do navigations or fetches with no installed
    /// context (`cors_context` is `None` for both).
    fn cors_actual_origin_header(cors_context: Option<&CorsHopContext>) -> Option<String> {
        cors_context.and_then(|context| context.actual_origin.clone())
    }

    /// Add the wire `User-Agent`/`Referer` this hop will
    /// actually send to an HTTP-cache request snapshot
    /// (M3-62 review round): `build_request` always sends
    /// the client's `User-Agent` and the policy-filtered
    /// `prepared.referer`, neither of which caller/planned
    /// headers contain, so `Vary: User-Agent`/`Vary: Referer`
    /// selection without them compared every variant
    /// against empty values and served the wrong one. A
    /// caller-supplied value already in the snapshot wins
    /// (it rides `extra_headers` after the builder's, so it
    /// is the last value on the wire); an absent referer
    /// stays absent, which `Vary` matching reads as empty on
    /// both sides.
    fn cache_snapshot_wire_headers(
        &self,
        snapshot: &mut Vec<(String, String)>,
        prepared: &Prepared,
    ) {
        if !has_header(snapshot, "user-agent") {
            snapshot.push(("user-agent".to_string(), self.user_agent.clone()));
        }
        if !has_header(snapshot, "referer") {
            if let Some(referer) = &prepared.referer {
                snapshot.push(("referer".to_string(), referer.clone()));
            }
        }
    }

    /// The actual-response CORS check for one hop (M3-47,
    /// Fetch §3.2.5 CORS check, run by "HTTP fetch" before
    /// redirect handling): a preflighted request's actual
    /// response — and any CORS-mode request's response, simple
    /// or not — must authorise the effective origin before its
    /// body is consumed or followed. `preflighted` carries the
    /// chain state: once any hop of a redirect chain was gated
    /// by a preflight, later hops of that chain are checked too
    /// (their effective origin may have gone opaque). Form
    /// submissions are no-cors navigations and are exempt, as
    /// are plain no-cors subresource fetches (an `Img`-kind
    /// GET is a no-cors embed: its response is used, never
    /// CORS-checked — redirects included). A response that
    /// will be followed as a redirect is checked here too, at
    /// the hop that produced it and against that hop's
    /// effective origin, ahead of cookie storage: a redirect
    /// without the grant refuses the fetch instead of being
    /// followed ungated. Credentials are recomputed from the
    /// jar *before* this hop's `Set-Cookie` storage (the caller
    /// runs this check ahead of `store_cookies`), matching the
    /// signal the preflight gate judged.
    async fn check_cors_actual_response(
        &self,
        prepared: &Prepared,
        method: &Method,
        headers: &[(String, String)],
        cors_context: Option<&CorsHopContext>,
        preflighted: bool,
    ) -> Result<()> {
        let Some(context) = cors_context else {
            return Ok(());
        };
        if context.is_form || !context.cross_origin {
            return Ok(());
        }
        if !(preflighted || context.cors_mode) {
            return Ok(());
        }
        let credentials = !self.cookie_header_for(prepared, method).await.is_empty();
        match policy::check_cors_actual_response(headers, &context.origin, credentials) {
            policy::CorsActualResponseVerdict::Allowed => Ok(()),
            policy::CorsActualResponseVerdict::Refused(reason) => Err(Error::Network(format!(
                "CORS actual response refused for {}: {reason}",
                prepared.parsed.canonical
            ))),
        }
    }

    /// Automatic CORS preflight for one hop (M3-07, Fetch
    /// §3.2.5; cache M3-47), now that a requester context
    /// exists: when a non-navigation [`SecurityContext`] is
    /// installed and the hop is cross-origin with the embedding
    /// document and non-simple (non-safelisted method, a
    /// non-safelisted `Content-Type`, or any non-safelisted
    /// caller header — M3-90), an `OPTIONS` preflight
    /// goes through the normal hop machinery first (egress,
    /// filter, TLS as usual; no cookies, per spec) and
    /// [`policy::check_preflight`] decides whether the actual
    /// request may proceed. A live cached grant for the exact
    /// (origin, URL, credentials, method, headers) identity
    /// skips the wire preflight entirely (M3-47). Simple and
    /// same-origin requests, navigations, form submissions
    /// (`fetch_kind == Form`: navigations in this client model,
    /// never preflighted), and fetches with no context installed
    /// (`cors_context` is `None`) are untouched. Credentials are
    /// modelled as "the jar would send at least one cookie on
    /// this hop", the only credentialed signal this layer has.
    ///
    /// Returns `true` when the hop was gated — by a wire
    /// preflight or a cache hit — so the caller applies the
    /// actual-response check to its response.
    async fn maybe_cors_preflight(
        &self,
        prepared: &Prepared,
        method: &Method,
        planned_headers: &[(String, String)],
        original: &str,
        cors_context: Option<&CorsHopContext>,
    ) -> Result<bool> {
        let Some(context) = cors_context else {
            return Ok(false);
        };
        // Form submissions are navigations (no-cors): they are
        // never preflighted, whatever the underlying
        // method/content-type this client sends (the renderer's
        // `agent_submit_post` marks them via fetch_kind;
        // critical-review round 1).
        if context.is_form || !context.cross_origin {
            return Ok(false);
        }
        let origin = context.origin.clone();
        // The headers the actual request would carry that count
        // for CORS simplicity (M3-90: the caller's fetch headers,
        // content type included). Forbidden headers (Host,
        // Cookie, Referer, User-Agent) never do; the page-fetch
        // caller filters them before this layer.
        let planned_headers: Vec<(String, String)> = planned_headers
            .iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
            .collect();
        let method_str = method.as_str();
        if policy::is_simple_request(method_str, &planned_headers) {
            return Ok(false);
        }
        // Every non-safelisted planned header must be named in
        // `Access-Control-Request-Headers`: safelisted names
        // (`Accept`, `Accept-Language`, `Content-Language`) are
        // exempt, and `Content-Type` is named only when its
        // value is not safelisted (the `check_preflight` rule).
        let mut request_header_names: Vec<String> = Vec::new();
        for (name, value) in &planned_headers {
            let safelisted = matches!(
                name.as_str(),
                "accept" | "accept-language" | "content-language"
            ) || (name == "content-type"
                && policy::is_safelisted_content_type(value));
            if !safelisted && !request_header_names.contains(name) {
                request_header_names.push(name.clone());
            }
        }
        request_header_names.sort();
        let credentials = !self.cookie_header_for(prepared, method).await.is_empty();

        // M3-47: a live cached grant for this exact identity
        // authorises the actual request with no wire preflight.
        // The sorted pair vector is the key itself (fix round,
        // PR #207): joining serialised pairs into one string
        // would collide distinct header sets whose values
        // contain commas/colons (`a: 1,b:2` vs `a: 1` + `b: 2`).
        let mut cache_headers = planned_headers.clone();
        cache_headers.sort();
        let cache_key = PreflightCacheKey {
            origin: origin.clone(),
            url: prepared.parsed.canonical.clone(),
            credentials,
            method: method_str.to_string(),
            headers: cache_headers,
        };
        if self.preflight_cache_hit(&cache_key) {
            log::debug!("CORS preflight cache hit for {}", prepared.parsed.canonical);
            return Ok(true);
        }

        let mut extra_headers = vec![
            ("origin".to_string(), origin.clone()),
            (
                "access-control-request-method".to_string(),
                method_str.to_string(),
            ),
        ];
        if !request_header_names.is_empty() {
            extra_headers.push((
                "access-control-request-headers".to_string(),
                request_header_names.join(", "),
            ));
        }
        let hop = self
            .hop(
                prepared,
                &Method::OPTIONS,
                &[],
                original,
                HopOptions {
                    content_type: None,
                    extra_headers: &extra_headers,
                    send_cookies: false,
                    advertise_encoding: false,
                },
            )
            .await?;
        let headers = hop.headers.clone();
        let status = hop.status;
        hop.body.collect().await.map_err(|e| {
            Error::Network(format!(
                "reading CORS preflight body from {} failed: {e}",
                hop.key.host()
            ))
        })?;
        if !self.pool.checkin(hop.key.clone(), hop.sender) {
            log::debug!("preflight connection not pooled for {}", hop.key.host());
        }
        // Fetch §3.2.5: a non-2xx preflight response refuses
        // outright, whatever allow headers it happens to carry
        // (M3-07 review round 1).
        if !(200..300).contains(&status) {
            return Err(Error::Network(format!(
                "CORS preflight refused for {}: preflight status {status}",
                prepared.parsed.canonical
            )));
        }
        match policy::check_preflight(
            &headers,
            &origin,
            method_str,
            &request_header_names,
            credentials,
        ) {
            policy::CorsPreflightVerdict::Allowed => {
                let max_age = policy::cors_preflight_cache_duration(&headers);
                self.store_preflight_cache(cache_key, max_age);
                Ok(true)
            }
            policy::CorsPreflightVerdict::Refused(reason) => Err(Error::Network(format!(
                "CORS preflight refused for {}: {reason}",
                prepared.parsed.canonical
            ))),
        }
    }

    /// One HTTP exchange (no redirect handling): pooled reuse
    /// with a fresh-dial retry for idempotent methods on a stale
    /// pooled connection.
    async fn hop(
        &self,
        prepared: &Prepared,
        method: &Method,
        chunks: &[Bytes],
        original: &str,
        options: HopOptions<'_>,
    ) -> Result<RawHop> {
        let parsed = &prepared.parsed;
        let route = match &self.connector {
            Some(connector) => Route::Connector(Arc::clone(connector)),
            None => Route::Direct(self.resolve_addresses(prepared, original).await?),
        };
        let key = PoolKey::new(&parsed.scheme, &parsed.host, parsed.port);

        let pooled = self.pool.checkout(&key);
        let reused = pooled.is_some();
        let mut sender = pooled;
        let mut last_err: Option<Error> = None;
        // CORS preflights (`send_cookies == false`) carry no
        // cookies, per Fetch §3.2.5. The header is looked up
        // after the connection is acquired (below): a
        // brokered store decides from the dials the browser
        // has recorded for this tab, and a fresh dial must
        // precede the lookup or a redirect hop's cookies
        // would be judged against the previous hop
        // (M3-56 round 2). Pooled reuse needs no new dial —
        // the browser's record of the original dial stands.
        let mut cookie_header: Option<String> = None;
        for attempt in 0..2 {
            let mut active = match sender.take() {
                Some(s) => s,
                None => match &route {
                    Route::Direct(addresses) => self.dial_any(prepared, addresses).await?,
                    Route::Connector(connector) => {
                        let request = ConnectRequest {
                            host: parsed.host.clone(),
                            port: parsed.port,
                            scheme: parsed.scheme.clone(),
                            purpose: ConnectPurpose::Fetch {
                                top_level: prepared.purpose_top_level,
                            },
                        };
                        let stream = connector
                            .connect(&request)
                            .await
                            .map_err(|e| e.into_load_error(&parsed.host))?;
                        self.finish_dial(parsed, stream).await?
                    }
                },
            };
            if cookie_header.is_none() {
                cookie_header = Some(if options.send_cookies {
                    self.cookie_header_for(prepared, method).await
                } else {
                    String::new()
                });
            }
            let cookie_header = cookie_header.as_deref().unwrap_or_default();
            let version = if active.is_http2() {
                Version::HTTP_2
            } else {
                Version::HTTP_11
            };
            let request = build_request(
                parsed,
                method,
                chunks,
                &self.user_agent,
                cookie_header,
                prepared.referer.as_deref(),
                RequestSpec {
                    content_type: options.content_type,
                    extra_headers: options.extra_headers,
                    version,
                    advertise_encoding: options.advertise_encoding,
                },
            )?;
            match active.send_request(request).await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let mut headers = Vec::new();
                    for (name, value) in response.headers() {
                        let key_name: &HeaderName = name;
                        headers.push((
                            key_name.as_str().to_ascii_lowercase(),
                            header_value_to_string(value),
                        ));
                    }
                    return Ok(RawHop {
                        status,
                        headers,
                        body: response.into_body(),
                        sender: active,
                        key,
                        received_at: SystemTime::now(),
                    });
                }
                Err(e) => {
                    let err = load_error(
                        LoadFailure::Interrupted,
                        &parsed.host,
                        format!("HTTP exchange with {} failed: {e}", parsed.host),
                    );
                    if reused && attempt == 0 && method.is_idempotent() {
                        log::debug!(
                            "stale pooled connection for {}: retrying fresh: {e}",
                            parsed.host
                        );
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            Error::Network(format!("HTTP exchange with {} failed", parsed.host))
        }))
    }

    /// Store a hop's `Set-Cookie` headers via the cookie
    /// backend.
    async fn store_cookies(&self, prepared: &Prepared, headers: &[(String, String)]) {
        let values = set_cookie_values(headers);
        if values.is_empty() {
            return;
        }
        let url = prepared.parsed.url.as_str();
        let rejected = self
            .cookies
            .store_response_cookies(
                &url,
                &values,
                &prepared.request_info,
                &prepared.storage_key,
                SystemTime::now(),
            )
            .await;
        for reason in rejected {
            log::debug!("cookie rejected for {}: {reason}", prepared.parsed.host);
        }
    }

    /// Record a hop's `Strict-Transport-Security` header (M2-11).
    fn record_hsts_for_hop(&self, prepared: &Prepared, headers: &[(String, String)]) {
        self.record_hsts(&prepared.parsed.url, headers);
    }

    /// The buffered request engine shared by `get`/`post`/
    /// `request`/`post_chunks`: redirect loop with per-hop
    /// preparation, cookie storage, and a fully-read final body.
    async fn request_inner(
        &self,
        method: &Method,
        url: &str,
        chunks: Vec<Bytes>,
        content_type: Option<&str>,
        caller_headers: Vec<(String, String)>,
    ) -> Result<HttpResponse> {
        let mut method = method.clone();
        let mut chunks = chunks;
        let mut content_type = content_type;
        // Caller headers for `request_with_headers` (M3-90):
        // sent on every hop's actual request (the first
        // `content-type` entry, if any, was lifted into
        // `content_type` by that entry point), replayed across
        // redirects subject to the body-drop and
        // cross-origin `Authorization` rules below.
        let mut caller_headers: Vec<(String, String)> = caller_headers
            .into_iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), value))
            .collect();
        let mut current = parse_url(url)?;
        let mut redirects_done = 0usize;
        // M3-47: the request origin (the installed document's)
        // for the redirect-taint rule, and whether a redirect
        // has already tainted it (`Origin: null` from then on).
        let document_url = self.installed_document_url();
        let mut redirected_cross_origin = false;
        // M3-47: once any hop of the chain was preflight-gated,
        // every later hop's actual response is checked too.
        let mut chain_preflighted = false;
        loop {
            let prepared = self.prepare(&current)?;
            let original = current.canonical.clone();
            let cors_context =
                self.cors_hop_context(&prepared, &method, None, redirected_cross_origin);
            // The headers this hop's actual request will carry
            // for CORS purposes: caller headers plus the hop
            // `Content-Type` when the body keeps one.
            let mut planned_headers = caller_headers.clone();
            if let Some(content_type) = content_type {
                planned_headers.push(("content-type".to_string(), content_type.to_string()));
            }
            // M3-62: the HTTP-cache consultation for this hop.
            // The snapshot is the request as it will ride the
            // wire (caller headers, content type, CORS-origin
            // value, effective Accept-Encoding, and the
            // builder's User-Agent / policy Referer added
            // below) — the values `Vary` matching compares
            // against. Ranges bypass the cache and the
            // encoding advertisement (a range applies to the
            // encoded representation); authorized requests
            // bypass lookup.
            let range_request = has_header(&caller_headers, "range");
            let authorization_present = has_header(&caller_headers, "authorization");
            let advertise_encoding = !range_request;
            let mut cache_request_headers = planned_headers.clone();
            if let Some(origin) = Self::cors_actual_origin_header(cors_context.as_ref()) {
                cache_request_headers.push(("origin".to_string(), origin));
            }
            if !has_header(&cache_request_headers, "accept-encoding") && advertise_encoding {
                cache_request_headers.push((
                    "accept-encoding".to_string(),
                    compression::ACCEPT_ENCODING_HEADER_VALUE.to_string(),
                ));
            }
            // The builder's User-Agent and the policy
            // `Referer` ride every actual request too;
            // `Vary` selection must see the values sent.
            self.cache_snapshot_wire_headers(&mut cache_request_headers, &prepared);
            let request_cc = http_cache::parse_request_cache_control(&cache_request_headers);
            let cache_active = self.http_cache.is_some()
                && method == Method::GET
                && chunks.iter().all(|chunk| chunk.is_empty())
                && !range_request;
            let cache_now = SystemTime::now();
            let (mut fresh_entry, stale_entry) =
                match if cache_active && !authorization_present && !request_cc.no_store {
                    self.http_cache
                        .as_ref()
                        .expect("cache_active checked")
                        .lookup(
                            &prepared.storage_key,
                            &prepared.parsed.canonical,
                            &cache_request_headers,
                            &request_cc,
                            cache_now,
                        )
                } else {
                    http_cache::CacheLookup::Miss
                } {
                    http_cache::CacheLookup::Fresh(key, entry) => (Some((key, entry)), None),
                    http_cache::CacheLookup::Stale(key, entry) => (None, Some((key, entry))),
                    http_cache::CacheLookup::Miss => (None, None),
                };
            if request_cc.only_if_cached && fresh_entry.is_none() {
                return Ok(HttpResponse {
                    status: 504,
                    headers: HashMap::new(),
                    body: Vec::new(),
                    final_url: current.canonical.clone(),
                });
            }
            // A fresh cache serve still runs the preflight
            // gate (review round): the preflight issues only
            // the OPTIONS exchange (or hits the preflight
            // cache), never the actual request the cache
            // answer replaces, and the actual-response CORS
            // check below judges the cached headers under the
            // current context. Skipping it let a non-simple
            // cross-origin fetch ride a fresh entry a simple
            // fetch had stored, with no server grant for its
            // method/headers.
            let preflighted = self
                .maybe_cors_preflight(
                    &prepared,
                    &method,
                    &planned_headers,
                    &original,
                    cors_context.as_ref(),
                )
                .await?;
            // M3-47: the actual request carries `Origin` for
            // CORS-mode and non-GET/HEAD requests under a
            // document context (navigations and no-context
            // fetches carry none — `cors_context` is `None`).
            // M3-90: caller headers ride along after it.
            let mut extra_headers: Vec<(String, String)> = Vec::new();
            if let Some(origin) = Self::cors_actual_origin_header(cors_context.as_ref()) {
                extra_headers.push(("origin".to_string(), origin));
            }
            extra_headers.extend(caller_headers.iter().cloned());
            // M3-62: revalidating a stale entry rides this hop
            // as a conditional request (both validators when
            // both are stored, per RFC 9111 §5.3).
            if fresh_entry.is_none() {
                if let Some((_, stale)) = &stale_entry {
                    if let Some(etag) = &stale.etag {
                        extra_headers.push(("if-none-match".to_string(), etag.clone()));
                    }
                    if let Some(last_modified) = &stale.last_modified {
                        extra_headers
                            .push(("if-modified-since".to_string(), last_modified.clone()));
                    }
                }
            }
            let mut hop_opt = if fresh_entry.is_some() {
                None
            } else {
                Some(
                    self.hop(
                        &prepared,
                        &method,
                        &chunks,
                        &original,
                        HopOptions {
                            content_type,
                            extra_headers: &extra_headers,
                            send_cookies: true,
                            advertise_encoding,
                        },
                    )
                    .await?,
                )
            };
            // M3-62: a 304 to our conditional request folds
            // into the stale entry (RFC 9111 §4.3.4) and the
            // refreshed entry serves this hop from cache. The
            // merge is computed here but committed only after
            // the CORS/COEP checks below accept the hop
            // (review round), and the 304's own
            // `Set-Cookie`/`Strict-Transport-Security` apply
            // as a live answer's would (below) instead of
            // being lost with the consumed hop.
            let mut revalidation_headers: Option<Vec<(String, String)>> = None;
            let mut pending_304_merge: Option<(
                http_cache::CacheKey,
                http_cache::CacheKey,
                http_cache::CacheEntry,
            )> = None;
            let revalidated =
                matches!(&hop_opt, Some(raw) if raw.status == 304) && stale_entry.is_some();
            if revalidated {
                let (skey, sentry) = stale_entry.clone().expect("stale checked");
                let raw = hop_opt.take().expect("304 hop checked");
                let RawHop {
                    headers: headers_304,
                    body,
                    sender,
                    key,
                    received_at,
                    ..
                } = raw;
                body.collect().await.map_err(|e| {
                    Error::Network(format!(
                        "reading revalidation body from {} failed: {e}",
                        key.host()
                    ))
                })?;
                if !self.pool.checkin(key.clone(), sender) {
                    log::debug!("revalidation connection not pooled for {}", key.host());
                }
                let (new_key, refreshed) = http_cache::HttpCache::merge_after_304(
                    &skey,
                    &sentry,
                    &headers_304,
                    &cache_request_headers,
                    received_at,
                );
                revalidation_headers = Some(headers_304);
                pending_304_merge = Some((skey, new_key.clone(), refreshed.clone()));
                fresh_entry = Some((new_key, refreshed));
            }
            // The hop's response, live or cache-served: headers
            // and status converge from here, `live` carries the
            // connection/body when the network answered.
            let (outcome_status, outcome_headers, mut outcome_live, outcome_cached) =
                match (fresh_entry, hop_opt) {
                    (Some((_, entry)), _) => (
                        entry.status,
                        cached_response_headers(&entry, cache_now),
                        None,
                        Some(entry.body),
                    ),
                    (None, Some(raw)) => (raw.status, raw.headers.clone(), Some(raw), None),
                    (None, None) => {
                        return Err(Error::Network(
                            "internal: hop produced no response".to_string(),
                        ));
                    }
                };

            let location = outcome_headers
                .iter()
                .find(|(name, _)| name == "location")
                .map(|(_, value)| value.clone());
            // A zero redirect budget means "return redirect
            // responses faithfully" (manual mode); a positive
            // budget exceeded mid-chain is an error.
            let follow =
                is_redirect_status(outcome_status) && location.is_some() && self.max_redirects > 0;
            // M3-47: the actual-response CORS check runs on
            // every gated/CORS-mode response — a redirect that
            // will be followed included, checked at the hop
            // that produced it (Fetch "HTTP fetch" runs the
            // CORS check before redirect handling) — ahead of
            // cookie storage so a refused response's cookies
            // are not stored either.
            let gated = preflighted || chain_preflighted;
            chain_preflighted = gated;
            self.check_cors_actual_response(
                &prepared,
                &method,
                &outcome_headers,
                cors_context.as_ref(),
                gated,
            )
            .await?;
            // Cookies and HSTS are recorded from live answers
            // only: a cache serve already recorded them when
            // the entry was stored, and replaying `Set-Cookie`
            // would double-apply it. A 304 revalidation is a
            // live answer too: its own headers (not the merged
            // entry's, whose `Set-Cookie` already applied at
            // store time) refresh the jar/HSTS exactly as a
            // 200's would — a session cookie refreshed only
            // on the 304 must not be lost with the hop.
            if let Some(headers_304) = &revalidation_headers {
                self.store_cookies(&prepared, headers_304).await;
                self.record_hsts_for_hop(&prepared, headers_304);
            } else if outcome_live.is_some() {
                self.store_cookies(&prepared, &outcome_headers).await;
                self.record_hsts_for_hop(&prepared, &outcome_headers);
            }
            self.check_coep(&prepared, &outcome_headers)?;
            // Commit the 304 merge only now that the CORS and
            // COEP checks have accepted the hop: a refused
            // revalidation leaves the stored entry untouched.
            if let Some((old_key, new_key, refreshed)) = &pending_304_merge {
                self.http_cache
                    .as_ref()
                    .expect("revalidation implies an active cache")
                    .commit_after_304(old_key, new_key, refreshed);
            }
            if follow {
                if redirects_done >= self.max_redirects {
                    return Err(Error::Network(format!(
                        "too many redirects (max {}) for {url}",
                        self.max_redirects
                    )));
                }
                // Drain the redirect body so the connection can
                // be pooled honestly, then rewrite and continue.
                // (Redirect hops are not cached: ADR 0052 owns
                // the leftover, and `response_storable` refuses
                // `Location` redirects outright, so a
                // manual-mode redirect is fetched live too.)
                let status = match outcome_live.take() {
                    Some(raw) => {
                        let RawHop {
                            status,
                            body,
                            sender,
                            key,
                            ..
                        } = raw;
                        body.collect().await.map_err(|e| {
                            Error::Network(format!(
                                "reading redirect body from {} failed: {e}",
                                key.host()
                            ))
                        })?;
                        if !self.pool.checkin(key.clone(), sender) {
                            log::debug!("redirect connection not pooled for {}", key.host());
                        }
                        status
                    }
                    None => outcome_status,
                };
                let next_url = Url::parse_with_base(
                    location.as_deref().expect("location checked"),
                    &current.url,
                )
                .map_err(|e| {
                    Error::Network(format!(
                        "invalid redirect Location {:?}: {e}",
                        location.expect("location checked")
                    ))
                })?;
                if !matches!(next_url.scheme(), "http" | "https") {
                    return Err(Error::Network(format!(
                        "redirect to unsupported scheme {:?}",
                        next_url.scheme()
                    )));
                }
                // M3-47: a redirect taints the request's
                // origin only per Fetch's rule (see
                // `redirect_taints_origin`): later hops then
                // carry `Origin: null` on their preflights
                // and actual requests.
                if Self::redirect_taints_origin(document_url.as_ref(), &current.url, &next_url) {
                    redirected_cross_origin = true;
                }
                // M3-90 (Fetch §3.2.5/§4.5): a cross-origin
                // redirect does not forward the caller's
                // `Authorization` header to the new origin.
                if !policy::is_same_origin(&current.url, &next_url) {
                    caller_headers.retain(|(name, _)| name != "authorization");
                }
                let (next_method, next_chunks) = redirect_rewrite(status, &method, &chunks);
                method = next_method;
                // A redirect that drops the body (303, or
                // 301/302 POST→GET) drops its Content-Type too:
                // a bodyless GET/HEAD must not carry the old
                // request's non-safelisted type into the next
                // hop, where it would (wrongly) read as a
                // non-simple CORS request and draw a preflight
                // (critical-review round 1).
                if next_chunks.is_empty() {
                    content_type = None;
                }
                chunks = next_chunks;
                redirects_done += 1;
                current = parsed_url_from_url(&next_url, &next_url.to_string())?;
                continue;
            }

            let status = outcome_status;
            let headers = outcome_headers.clone();
            let (wire_body, was_live, received_at) = match outcome_live.take() {
                Some(raw) => {
                    let received_at = raw.received_at;
                    let collected = raw.body.collect().await.map_err(|e| {
                        Error::Network(format!(
                            "reading response body from {} failed: {e}",
                            raw.key.host()
                        ))
                    })?;
                    let wire = collected.to_bytes().to_vec();
                    if !self.pool.checkin(raw.key.clone(), raw.sender) {
                        log::debug!(
                            "connection not pooled for {} (closed or at cap)",
                            raw.key.host()
                        );
                    }
                    (wire, true, received_at)
                }
                None => (
                    outcome_cached.expect("cached outcome checked"),
                    false,
                    cache_now,
                ),
            };
            let skip_decode = range_request || (is_redirect_status(status) && location.is_some());
            // Decode before storing (review round): a wire
            // body that fails to decode (unknown/corrupt
            // `Content-Encoding`, over the limit) must not
            // leave a poisoned entry behind — every later
            // serve would replay the same failure from cache
            // until expiry, long after the origin fixed its
            // answer. The streaming path already discards on
            // decode error; both paths now agree. The wire
            // copy is kept only for a live, cacheable hop;
            // the store still records the (still encoded)
            // representation, and decode runs on every serve.
            let cache_wire = if was_live && cache_active {
                Some(wire_body.clone())
            } else {
                None
            };
            let (body, decoded) = decode_wire_body(
                status,
                method == Method::HEAD,
                &headers,
                wire_body,
                self.max_decompressed_bytes,
                skip_decode,
            )?;
            if let Some(wire) = &cache_wire {
                if let Some(cache) = &self.http_cache {
                    cache.store(
                        &prepared.storage_key,
                        &prepared.parsed.canonical,
                        &cache_request_headers,
                        status,
                        &headers,
                        wire,
                        authorization_present,
                        request_cc.no_store,
                        received_at,
                    );
                }
            }
            return Ok(HttpResponse {
                status,
                headers: response_headers_map(&headers, decoded),
                body,
                final_url: current.canonical.clone(),
            });
        }
    }

    /// Perform a request with `method` and `body`, following
    /// redirects. Non-redirect statuses (including 4xx/5xx) are
    /// returned faithfully; connect/DNS/TLS/egress/timeout
    /// failures are errors.
    pub async fn request(&self, method: &str, url: &str, body: &[u8]) -> Result<HttpResponse> {
        let parsed_method = parse_method(method)?;
        let content_type = if body.is_empty() {
            None
        } else {
            Some("application/octet-stream")
        };
        with_budget(
            REQUEST_TIMEOUT,
            self.request_inner(
                &parsed_method,
                url,
                vec![Bytes::copy_from_slice(body)],
                content_type,
                Vec::new(),
            ),
        )
        .await
        .ok_or_else(|| Error::Network(format!("request to {url} timed out")))?
    }

    /// Perform a request with caller-supplied headers (M3-90,
    /// the page `fetch()` model): `headers` ride on the actual
    /// request of every hop (subject to the redirect rules in
    /// `request_inner`), participate in CORS preflight
    /// planning (non-safelisted names are named in
    /// `Access-Control-Request-Headers` and covered by the
    /// preflight verdict, and join the preflight-cache key),
    /// and the first `content-type` entry (name matched
    /// case-insensitively) becomes the hop `Content-Type`
    /// instead of the `application/octet-stream` default
    /// [`Self::request`] sends for a body. Header names are
    /// lowercased here; invalid names/values surface as
    /// [`Error::Network`] from request building, never
    /// truncated. Forbidden-header filtering is the page
    /// layer's job (the Fetch guard in Vortex); internal
    /// callers using this entry point send what they pass.
    pub async fn request_with_headers(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<HttpResponse> {
        let parsed_method = parse_method(method)?;
        let mut content_type: Option<String> = None;
        let mut caller_headers: Vec<(String, String)> = Vec::new();
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("content-type") {
                if content_type.is_none() {
                    content_type = Some(value.clone());
                }
            } else {
                caller_headers.push((name.clone(), value.clone()));
            }
        }
        with_budget(
            REQUEST_TIMEOUT,
            self.request_inner(
                &parsed_method,
                url,
                vec![Bytes::copy_from_slice(body)],
                content_type.as_deref(),
                caller_headers,
            ),
        )
        .await
        .ok_or_else(|| Error::Network(format!("request to {url} timed out")))?
    }

    /// Perform a buffered `POST` (see [`Client::request`]).
    pub async fn post(&self, url: &str, body: &[u8]) -> Result<HttpResponse> {
        with_budget(
            REQUEST_TIMEOUT,
            self.request_inner(
                &Method::POST,
                url,
                vec![Bytes::copy_from_slice(body)],
                Some("application/octet-stream"),
                Vec::new(),
            ),
        )
        .await
        .ok_or_else(|| Error::Network(format!("request to {url} timed out")))?
    }

    /// Perform a buffered `POST` whose body is streamed as the
    /// given chunks. Chunks are held owned, so 307/308 redirects
    /// and stale-connection retries replay them identically.
    pub async fn post_chunks(&self, url: &str, chunks: &[&[u8]]) -> Result<HttpResponse> {
        let owned: Vec<Bytes> = chunks.iter().map(|c| Bytes::copy_from_slice(c)).collect();
        with_budget(
            REQUEST_TIMEOUT,
            self.request_inner(
                &Method::POST,
                url,
                owned,
                Some("application/octet-stream"),
                Vec::new(),
            ),
        )
        .await
        .ok_or_else(|| Error::Network(format!("request to {url} timed out")))?
    }

    /// Perform a `GET` request.
    ///
    /// Consults the egress policy and filter hook, resolves the
    /// host, reuses a pooled connection when one is idle, follows
    /// redirects (default max 5), stores response cookies, and
    /// returns the final response faithfully.
    pub async fn get(&self, url: &str) -> Result<HttpResponse> {
        with_budget(
            REQUEST_TIMEOUT,
            self.request_inner(&Method::GET, url, Vec::new(), None, Vec::new()),
        )
        .await
        .ok_or_else(|| Error::Network(format!("request to {url} timed out")))?
    }

    /// Perform a `GET` and return the response with a streaming
    /// body. Redirects are followed before the response is
    /// returned (their bodies are drained); the final body is
    /// consumed chunk by chunk via
    /// [`StreamingResponse::next_chunk`].
    pub async fn get_streaming(&self, url: &str) -> Result<StreamingResponse> {
        self.get_streaming_timed(url, None).await
    }

    /// Perform a `GET` with an explicit CSP fetch kind for the
    /// per-hop document-policy verdict (M3-51), instead of the
    /// installed document context's declared kind. Everything
    /// else — HSTS, mixed content, filter, cookies, referrer,
    /// broker purpose — follows the installed context exactly
    /// as [`Self::get_streaming`].
    pub async fn get_streaming_for_kind(
        &self,
        url: &str,
        kind: policy::CspFetchKind,
    ) -> Result<StreamingResponse> {
        self.get_streaming_timed(url, Some(kind)).await
    }

    async fn get_streaming_timed(
        &self,
        url: &str,
        kind_override: Option<policy::CspFetchKind>,
    ) -> Result<StreamingResponse> {
        with_budget(
            REQUEST_TIMEOUT,
            self.get_streaming_inner_kind(url, kind_override),
        )
        .await
        .ok_or_else(|| {
            let host = parse_url(url).map(|parsed| parsed.host).unwrap_or_default();
            load_error(
                LoadFailure::TimedOut,
                &host,
                format!("request to {url} timed out"),
            )
        })?
    }

    async fn get_streaming_inner_kind(
        &self,
        url: &str,
        kind_override: Option<policy::CspFetchKind>,
    ) -> Result<StreamingResponse> {
        let mut current = parse_url(url)?;
        let mut redirects_done = 0usize;
        // M3-47: see `request_inner` — the request origin for
        // the redirect-taint rule, read once for the chain.
        let document_url = self.installed_document_url();
        let mut redirected_cross_origin = false;
        let mut chain_preflighted = false;
        loop {
            let prepared = self.prepare_inner(&current, kind_override)?;
            let original = current.canonical.clone();
            let cors_context = self.cors_hop_context(
                &prepared,
                &Method::GET,
                kind_override,
                redirected_cross_origin,
            );
            // M3-62: the HTTP-cache consultation mirrors the
            // buffered path (see `request_inner`): snapshot for
            // `Vary`, lookup under this hop's `StorageKey`, a
            // fresh serve still runs the preflight gate below
            // and skips only the actual hop, a stale entry
            // revalidates conditionally. GET is always simple,
            // so the preflight call preflights nothing today;
            // it keeps this entry point on the
            // same per-hop CORS gate as the buffered one.
            let mut cache_request_headers: Vec<(String, String)> = Vec::new();
            if let Some(origin) = Self::cors_actual_origin_header(cors_context.as_ref()) {
                cache_request_headers.push(("origin".to_string(), origin));
            }
            cache_request_headers.push((
                "accept-encoding".to_string(),
                compression::ACCEPT_ENCODING_HEADER_VALUE.to_string(),
            ));
            // As on the buffered path, the snapshot carries
            // the wire User-Agent/Referer for `Vary`.
            self.cache_snapshot_wire_headers(&mut cache_request_headers, &prepared);
            let request_cc = http_cache::parse_request_cache_control(&cache_request_headers);
            let cache_now = SystemTime::now();
            let (mut fresh_entry, stale_entry) = match (&self.http_cache, request_cc.no_store) {
                (Some(cache), false) => match cache.lookup(
                    &prepared.storage_key,
                    &prepared.parsed.canonical,
                    &cache_request_headers,
                    &request_cc,
                    cache_now,
                ) {
                    http_cache::CacheLookup::Fresh(key, entry) => (Some((key, entry)), None),
                    http_cache::CacheLookup::Stale(key, entry) => (None, Some((key, entry))),
                    http_cache::CacheLookup::Miss => (None, None),
                },
                _ => (None, None),
            };
            let preflighted = self
                .maybe_cors_preflight(
                    &prepared,
                    &Method::GET,
                    &[],
                    &original,
                    cors_context.as_ref(),
                )
                .await?;
            let mut extra_headers: Vec<(String, String)> = Vec::new();
            if let Some(origin) = Self::cors_actual_origin_header(cors_context.as_ref()) {
                extra_headers.push(("origin".to_string(), origin));
            }
            if fresh_entry.is_none() {
                if let Some((_, stale)) = &stale_entry {
                    if let Some(etag) = &stale.etag {
                        extra_headers.push(("if-none-match".to_string(), etag.clone()));
                    }
                    if let Some(last_modified) = &stale.last_modified {
                        extra_headers
                            .push(("if-modified-since".to_string(), last_modified.clone()));
                    }
                }
            }
            let mut hop_opt = if fresh_entry.is_some() {
                None
            } else {
                Some(
                    self.hop(
                        &prepared,
                        &Method::GET,
                        &[],
                        &original,
                        HopOptions {
                            content_type: None,
                            extra_headers: &extra_headers,
                            send_cookies: true,
                            advertise_encoding: true,
                        },
                    )
                    .await?,
                )
            };
            // As on the buffered path: merge now, commit
            // after the CORS/COEP checks, and apply the
            // 304's own cookies/HSTS as a live answer's.
            let mut revalidation_headers: Option<Vec<(String, String)>> = None;
            let mut pending_304_merge: Option<(
                http_cache::CacheKey,
                http_cache::CacheKey,
                http_cache::CacheEntry,
            )> = None;
            let revalidated =
                matches!(&hop_opt, Some(raw) if raw.status == 304) && stale_entry.is_some();
            if revalidated {
                let (skey, sentry) = stale_entry.clone().expect("stale checked");
                let raw = hop_opt.take().expect("304 hop checked");
                let RawHop {
                    headers: headers_304,
                    body,
                    sender,
                    key,
                    received_at,
                    ..
                } = raw;
                body.collect().await.map_err(|e| {
                    Error::Network(format!(
                        "reading revalidation body from {} failed: {e}",
                        key.host()
                    ))
                })?;
                if !self.pool.checkin(key.clone(), sender) {
                    log::debug!("revalidation connection not pooled for {}", key.host());
                }
                let (new_key, refreshed) = http_cache::HttpCache::merge_after_304(
                    &skey,
                    &sentry,
                    &headers_304,
                    &cache_request_headers,
                    received_at,
                );
                revalidation_headers = Some(headers_304);
                pending_304_merge = Some((skey, new_key.clone(), refreshed.clone()));
                fresh_entry = Some((new_key, refreshed));
            }
            let (outcome_status, outcome_headers, mut outcome_live, outcome_cached) =
                match (fresh_entry, hop_opt) {
                    (Some((_, entry)), _) => (
                        entry.status,
                        cached_response_headers(&entry, cache_now),
                        None,
                        Some(entry.body),
                    ),
                    (None, Some(raw)) => (raw.status, raw.headers.clone(), Some(raw), None),
                    (None, None) => {
                        return Err(Error::Network(
                            "internal: hop produced no response".to_string(),
                        ));
                    }
                };
            let location = outcome_headers
                .iter()
                .find(|(name, _)| name == "location")
                .map(|(_, value)| value.clone());
            // A zero redirect budget means "return redirect
            // responses faithfully" (manual mode); a positive
            // budget exceeded mid-chain is an error.
            let follow =
                is_redirect_status(outcome_status) && location.is_some() && self.max_redirects > 0;
            // M3-47: check every gated/CORS-mode response
            // before it is handed to the caller as a stream —
            // a followed redirect included, at its own hop
            // (see `request_inner`).
            let gated = preflighted || chain_preflighted;
            chain_preflighted = gated;
            self.check_cors_actual_response(
                &prepared,
                &Method::GET,
                &outcome_headers,
                cors_context.as_ref(),
                gated,
            )
            .await?;
            if let Some(headers_304) = &revalidation_headers {
                self.store_cookies(&prepared, headers_304).await;
                self.record_hsts_for_hop(&prepared, headers_304);
            } else if outcome_live.is_some() {
                self.store_cookies(&prepared, &outcome_headers).await;
                self.record_hsts_for_hop(&prepared, &outcome_headers);
            }
            self.check_coep(&prepared, &outcome_headers)?;
            if let Some((old_key, new_key, refreshed)) = &pending_304_merge {
                self.http_cache
                    .as_ref()
                    .expect("revalidation implies an active cache")
                    .commit_after_304(old_key, new_key, refreshed);
            }
            if follow {
                if redirects_done >= self.max_redirects {
                    return Err(load_error(
                        LoadFailure::TooManyRedirects,
                        &current.host,
                        format!("too many redirects (max {}) for {url}", self.max_redirects),
                    ));
                }
                if let Some(raw) = outcome_live.take() {
                    raw.body.collect().await.map_err(|e| {
                        Error::Network(format!(
                            "reading redirect body from {} failed: {e}",
                            raw.key.host()
                        ))
                    })?;
                    if !self.pool.checkin(raw.key.clone(), raw.sender) {
                        log::debug!("redirect connection not pooled for {}", raw.key.host());
                    }
                }
                let location = location.expect("location checked");
                let next_url = Url::parse_with_base(&location, &current.url).map_err(|e| {
                    Error::Network(format!("invalid redirect Location {location:?}: {e}"))
                })?;
                if !matches!(next_url.scheme(), "http" | "https") {
                    return Err(Error::Network(format!(
                        "redirect to unsupported scheme {:?}",
                        next_url.scheme()
                    )));
                }
                if Self::redirect_taints_origin(document_url.as_ref(), &current.url, &next_url) {
                    redirected_cross_origin = true;
                }
                redirects_done += 1;
                current = parsed_url_from_url(&next_url, &next_url.to_string())?;
                continue;
            }
            let final_url = current.canonical.clone();
            match outcome_live.take() {
                Some(raw) => {
                    // M3-62: decode live-when-encoded (never
                    // for a manual-mode redirect response, whose
                    // body nobody renders), strip the encoding
                    // headers the decoded body no longer
                    // matches, and tee the wire body into the
                    // cache on clean completion. An unknown
                    // `Content-Encoding` fails here, at header
                    // time, before the caller reads a byte.
                    let redirect_answered =
                        is_redirect_status(outcome_status) && location.is_some();
                    let stages = if redirect_answered || matches!(outcome_status, 204 | 205 | 304) {
                        Vec::new()
                    } else {
                        compression::parse_content_encoding_headers(&outcome_headers)?
                    };
                    let transform = compression::encodings_transform(&stages);
                    let (decoder, feed) = if transform {
                        let feed = compression::new_shared_feed();
                        let decoder =
                            compression::build_streaming_decoder(&stages, Arc::clone(&feed))?;
                        (Some(decoder), Some(feed))
                    } else {
                        (None, None)
                    };
                    let pending_store = match &self.http_cache {
                        Some(cache)
                            if http_cache::response_storable(
                                outcome_status,
                                &outcome_headers,
                                false,
                                request_cc.no_store,
                            ) =>
                        {
                            Some(Box::new(http_cache::PendingStore::new(
                                Arc::clone(cache),
                                prepared.storage_key.clone(),
                                current.canonical.clone(),
                                cache_request_headers.clone(),
                                outcome_status,
                                outcome_headers.clone(),
                                raw.received_at,
                                false,
                                request_cc.no_store,
                            )))
                        }
                        _ => None,
                    };
                    return Ok(StreamingResponse {
                        status: outcome_status,
                        headers: response_headers_map(&outcome_headers, transform),
                        final_url,
                        body: Some(raw.body),
                        sender: Some(raw.sender),
                        pool: Arc::clone(&self.pool),
                        key: Box::new(raw.key),
                        memory: None,
                        decoder,
                        feed,
                        saw_wire: false,
                        decoded_total: 0,
                        max_decompressed: self.max_decompressed_bytes,
                        pending_store,
                    });
                }
                None => {
                    // Cache serve: decode the stored wire body
                    // under the same limit and serve from memory.
                    let wire = outcome_cached.expect("cached outcome checked");
                    let skip_decode = is_redirect_status(outcome_status) && location.is_some();
                    let (decoded, was_decoded) = decode_wire_body(
                        outcome_status,
                        false,
                        &outcome_headers,
                        wire,
                        self.max_decompressed_bytes,
                        skip_decode,
                    )?;
                    return Ok(StreamingResponse {
                        status: outcome_status,
                        headers: response_headers_map(&outcome_headers, was_decoded),
                        final_url,
                        body: None,
                        sender: None,
                        pool: Arc::clone(&self.pool),
                        key: Box::new(PoolKey::new(
                            &prepared.parsed.scheme,
                            &prepared.parsed.host,
                            prepared.parsed.port,
                        )),
                        memory: Some(Box::new((decoded, 0))),
                        decoder: None,
                        feed: None,
                        saw_wire: false,
                        decoded_total: 0,
                        max_decompressed: self.max_decompressed_bytes,
                        pending_store: None,
                    });
                }
            }
        }
    }

    /// Dial a WebSocket (`ws://` plain, `wss://` over rustls) and
    /// complete the RFC 6455 handshake. The installed security
    /// context is consulted before dialling (mixed content and
    /// the CSP `connect-src` verdict for subresource contexts,
    /// mirroring `prepare` for HTTP fetches); egress policy and
    /// the filter hook are consulted exactly as for HTTP
    /// requests. A stored HSTS policy upgrades `ws:` → `wss:`
    /// before any of those checks (M3-07), so an upgraded dial
    /// is neither mixed content nor plaintext. Direct dials
    /// race addresses (M3-07, as in `dial_any`; TLS/handshake
    /// failures fall through to the next address, M3-47);
    /// `wss` TLS advertises HTTP/1.1 only, because the RFC 6455
    /// upgrade is not an HTTP/2 exchange. Under a document
    /// context the handshake carries that document's `Origin`
    /// (Fetch WebSocket), and a `Strict-Transport-Security`
    /// header on the `wss` handshake response is recorded like
    /// an `https` one (M3-47).
    pub async fn connect_websocket(&self, url: &str) -> Result<websocket::WebSocket> {
        let parsed = parse_ws_url(url)?;
        let rewritten = self.hsts_rewrite_url(&parsed.url);
        let parsed = if rewritten == parsed.url {
            parsed
        } else {
            parsed_url_from_url(&rewritten, &rewritten.to_string())?
        };
        self.check_ws_security_context(&parsed)?;
        if let Some(policy) = &self.egress_policy {
            policy
                .check_url(&parsed.url)
                .map_err(|deny| Error::Network(format!("egress denied: {deny}")))?;
        }
        self.check_filter(&parsed.canonical)?;
        let prepared_like = Prepared {
            parsed: parsed.clone(),
            storage_key: StorageKey::first_party(Origin::parse(&parsed.canonical).ok_or_else(
                || Error::Network(format!("URL has no tuple origin: {:?}", parsed.canonical)),
            )?),
            request_info: cookies::RequestInfo::from_url(&parsed.url),
            same_site: true,
            top_level: true,
            purpose_top_level: false,
            referer: None,
        };
        let host_header = host_header(&parsed.host, parsed.port, parsed.secure);
        // M3-47: a page-initiated WebSocket handshake carries
        // the page's `Origin` (Fetch); with no (or a navigation)
        // context the handshake is unchanged.
        let ws_origin = {
            let state = self
                .security
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state
                .context
                .as_ref()
                .filter(|context| !context.is_navigation)
                .map(|context| context.document_url.serialised_origin())
        };
        if let Some(connector) = &self.connector {
            let request = ConnectRequest {
                host: parsed.host.clone(),
                port: parsed.port,
                scheme: parsed.scheme.clone(),
                purpose: ConnectPurpose::WebSocket,
            };
            let stream = connector
                .connect(&request)
                .await
                .map_err(|e| Error::Network(e.to_string()))?;
            return timeout(
                REQUEST_TIMEOUT,
                self.websocket_over(&parsed, &host_header, stream, ws_origin.as_deref()),
            )
            .await
            .map_err(|_| Error::Network(format!("WebSocket dial to {url} timed out")))?;
        }
        let addresses = self.resolve_addresses(&prepared_like, url).await?;
        timeout(
            REQUEST_TIMEOUT,
            self.websocket_over_addresses(&parsed, &host_header, &addresses, ws_origin.as_deref()),
        )
        .await
        .map_err(|_| Error::Network(format!("WebSocket dial to {url} timed out")))?
    }

    /// Direct WebSocket dial across `addresses` (M3-47): race
    /// the TCP connects, run TLS + handshake on the winner, and
    /// on failure fall through to each remaining address in
    /// turn (mirroring [`Client::dial_any`]). When every address
    /// fails, the race winner's error is surfaced.
    async fn websocket_over_addresses(
        &self,
        parsed: &ParsedUrl,
        host_header: &str,
        addresses: &[IpAddr],
        origin: Option<&str>,
    ) -> Result<websocket::WebSocket> {
        let stream = connector::race_tcp_connect(
            addresses,
            parsed.port,
            REQUEST_TIMEOUT,
            connector::ADDRESS_RACE_STAGGER,
        )
        .await
        .map_err(|failure| Error::Network(failure.to_string()))?;
        let winner_ip = stream.peer_addr().map(|addr| addr.ip()).ok();
        match self
            .websocket_over(parsed, host_header, stream, origin)
            .await
        {
            Ok(socket) => Ok(socket),
            Err(first_failure) => {
                for addr in addresses.iter().filter(|ip| Some(**ip) != winner_ip) {
                    let socket_addr = SocketAddr::new(*addr, parsed.port);
                    let stream =
                        match timeout(REQUEST_TIMEOUT, TcpStream::connect(socket_addr)).await {
                            Ok(Ok(stream)) => stream,
                            Ok(Err(e)) => {
                                log::debug!("fallback connect to {socket_addr} failed: {e}");
                                continue;
                            }
                            Err(_) => {
                                log::debug!("fallback connect to {socket_addr} timed out");
                                continue;
                            }
                        };
                    match self
                        .websocket_over(parsed, host_header, stream, origin)
                        .await
                    {
                        Ok(socket) => return Ok(socket),
                        Err(e) => {
                            log::debug!("fallback WebSocket dial via {socket_addr} failed: {e}");
                        }
                    }
                }
                Err(first_failure)
            }
        }
    }

    /// WebSocket opening handshake over a connected stream (TLS
    /// first for `wss`). A successful handshake's response
    /// headers are recorded for HSTS (M3-47): `wss` responses
    /// count exactly like `https` ones in
    /// [`Client::record_hsts`].
    async fn websocket_over(
        &self,
        parsed: &ParsedUrl,
        host_header: &str,
        stream: TcpStream,
        origin: Option<&str>,
    ) -> Result<websocket::WebSocket> {
        let socket = if parsed.secure {
            let connector = match &self.tls {
                TlsState::Ready(connector) => connector,
                TlsState::Failed(reason) => {
                    return Err(Error::Network(format!(
                        "wss unavailable (TLS connector build failed): {reason}"
                    )));
                }
            };
            // WebSocket upgrades are HTTP/1.1: never let ALPN
            // negotiate HTTP/2 for this handshake (M3-07).
            let tls_stream = connector
                .http11_only()
                .connect(stream, &parsed.host)
                .await?;
            websocket::perform_handshake(tls_stream, host_header, &parsed.path, origin).await?
        } else {
            websocket::perform_handshake(stream, host_header, &parsed.path, origin).await?
        };
        self.record_hsts(&parsed.url, socket.handshake_headers());
        Ok(socket)
    }
}

/// The exchange-specific parts of [`build_request`]: content
/// type, extra headers, and the HTTP version to serialise.
struct RequestSpec<'a> {
    content_type: Option<&'a str>,
    extra_headers: &'a [(String, String)],
    version: Version,
    advertise_encoding: bool,
}

/// Build one hyper request for a hop.
fn build_request(
    parsed: &ParsedUrl,
    method: &Method,
    chunks: &[Bytes],
    user_agent: &str,
    cookie_header: &str,
    referer: Option<&str>,
    spec: RequestSpec<'_>,
) -> Result<Request<RequestBody>> {
    let RequestSpec {
        content_type,
        extra_headers,
        version,
        advertise_encoding,
    } = spec;
    let host_value = host_header(&parsed.host, parsed.port, parsed.secure);
    let path = if parsed.path.starts_with('/') {
        parsed.path.clone()
    } else {
        format!("/{}", parsed.path)
    };
    // HTTP/2 requests need scheme + authority in the URI (the
    // `:scheme`/`:authority` pseudo-headers are taken from it;
    // a relative URI with version HTTP/2 is rejected by the h2
    // layer). HTTP/1.1 keeps the origin-form target plus the
    // `host` header, as before.
    let target = if version == Version::HTTP_2 {
        format!("{}://{}{}", parsed.scheme, host_value, path)
    } else {
        path
    };
    let uri: Uri = target.parse().map_err(|e: hyper::http::uri::InvalidUri| {
        Error::Network(format!("invalid request URI: {e}"))
    })?;
    let mut builder = Request::builder()
        .method(method.clone())
        .uri(uri)
        .version(version)
        .header("host", host_value)
        .header("user-agent", user_agent);
    if !cookie_header.is_empty() {
        builder = builder.header("cookie", cookie_header);
    }
    if let Some(referer) = referer {
        builder = builder.header("referer", referer);
    }
    if let Some(content_type) = content_type {
        builder = builder.header("content-type", content_type);
    }
    // M3-62: advertise the decodable encodings unless the
    // caller already sent an `Accept-Encoding` of their own
    // (which then rides along in `extra_headers` below).
    if advertise_encoding
        && !extra_headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("accept-encoding"))
    {
        builder = builder.header("accept-encoding", compression::ACCEPT_ENCODING_HEADER_VALUE);
    }
    // Caller-supplied exchange headers (CORS preflight, M3-07):
    // appended after the standard set; names/values are
    // internally generated.
    for (name, value) in extra_headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let body = RequestBody::new(chunks.to_vec());
    builder
        .body(body)
        .map_err(|e| Error::Network(format!("invalid HTTP request: {e}")))
}

/// Run the hyper HTTP/1.1 handshake over `io` and spawn the
/// connection driver task.
async fn handshake_sender_http1<Io>(io: TokioIo<Io>, addr: SocketAddr) -> Result<pool::Sender>
where
    Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sender, connection) = http1::handshake(io)
        .await
        .map_err(|e| Error::Network(format!("HTTP handshake with {addr} failed: {e}")))?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            log::debug!("HTTP connection to {addr} closed with error: {e}");
        }
    });
    Ok(pool::Sender::Http1(sender))
}

/// Run the hyper HTTP/2 handshake over `io` and spawn the
/// connection driver task (M3-07). The executor is hyper-util's
/// Tokio executor, the same runtime the HTTP/1.1 driver tasks
/// run on.
async fn handshake_sender_http2<Io>(io: TokioIo<Io>, addr: SocketAddr) -> Result<pool::Sender>
where
    Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sender, connection) =
        hyper::client::conn::http2::handshake(hyper_util::rt::TokioExecutor::new(), io)
            .await
            .map_err(|e| Error::Network(format!("HTTP/2 handshake with {addr} failed: {e}")))?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            log::debug!("HTTP/2 connection to {addr} closed with error: {e}");
        }
    });
    Ok(pool::Sender::Http2(sender))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The permission-wait record is process-wide (M3-36), so the
    /// tests that exercise it hold this lock to run one at a time.
    static PERMISSION_TEST_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
        std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

    #[test]
    fn document_security_context_merges_meta_policies() {
        // M3-22: header CSP + meta CSP intersect (both kept);
        // header Referrer-Policy wins, meta fills its absence.
        let url = Url::parse("https://example.com/page").unwrap();
        let headers = ResponseSecurityHeaders::collect(&[
            (
                "Content-Security-Policy".to_string(),
                "default-src 'self'".to_string(),
            ),
            ("Referrer-Policy".to_string(), "no-referrer".to_string()),
        ]);
        let ctx = document_security_context(
            &url,
            &headers,
            &["img-src data:".to_string()],
            Some("strict-origin"),
        );
        assert!(!ctx.is_navigation);
        assert_eq!(ctx.document_headers.content_security_policies.len(), 2);
        assert_eq!(
            ctx.document_headers.referrer_policy.as_deref(),
            Some("no-referrer")
        );
        let bare = document_security_context(
            &url,
            &ResponseSecurityHeaders::default(),
            &[],
            Some("origin"),
        );
        assert_eq!(
            bare.document_headers.referrer_policy.as_deref(),
            Some("origin")
        );
        let nav = navigation_security_context(&url);
        assert!(nav.is_navigation);
        assert!(nav.document_headers.content_security_policies.is_empty());
    }

    #[test]
    fn parse_url_strips_scheme_and_path() {
        assert_eq!(
            parse_url("http://example.com/foo").unwrap().host,
            "example.com"
        );
        assert_eq!(
            parse_url("http://example.com:8080/x").unwrap().host,
            "example.com"
        );
        assert_eq!(
            parse_url("http://user:pass@example.com/").unwrap().host,
            "example.com"
        );
        assert_eq!(
            parse_url("https://example.com/foo").unwrap().host,
            "example.com"
        );
    }

    #[test]
    fn parse_url_rejects_non_dialable_schemes() {
        assert!(parse_url("ftp://example.com").is_err());
        assert!(parse_url("ws://example.com").is_err());
        assert!(parse_url("not a url").is_err());
    }

    #[test]
    fn parse_url_accepts_https_with_tls_defaults() {
        let parsed = parse_url("https://example.com/").unwrap();
        assert!(parsed.secure);
        assert_eq!(parsed.port, 443);
        let explicit = parse_url("https://example.com:8443/x").unwrap();
        assert_eq!(explicit.port, 8443);
    }

    #[test]
    fn parse_ws_url_schemes() {
        let ws = parse_ws_url("ws://127.0.0.1:9000/chat").unwrap();
        assert!(!ws.secure);
        assert_eq!(ws.port, 9000);
        let wss = parse_ws_url("wss://example.com/chat").unwrap();
        assert!(wss.secure);
        assert_eq!(wss.port, 443);
        assert!(parse_ws_url("http://example.com/").is_err());
    }

    #[test]
    fn parse_url_rejects_empty_host() {
        assert!(parse_url("http://").is_err());
        assert!(parse_url("http://:8080/").is_err());
        assert_eq!(parse_url("http:///foo").unwrap().host, "foo");
    }

    #[test]
    fn parse_url_drops_fragment_and_keeps_query() {
        let parsed = parse_url("http://example.com/p?q=1#frag").unwrap();
        assert_eq!(parsed.path, "/p?q=1");
    }

    #[test]
    fn parse_url_idna_host_reaches_resolver_as_punycode() {
        let parsed = parse_url("http://bücher.de/").unwrap();
        assert_eq!(parsed.host, "xn--bcher-kva.de");
    }

    #[test]
    fn parse_url_canonical_names_the_dialled_host() {
        let parsed = parse_url("http://doubleclick.net\\@example.com/").unwrap();
        assert_eq!(parsed.host, "doubleclick.net");
        assert_eq!(parsed.canonical, "http://doubleclick.net/@example.com/");
        let parsed = parse_url("http://doubleclick%2Enet/").unwrap();
        assert_eq!(parsed.host, "doubleclick.net");
        assert_eq!(parsed.canonical, "http://doubleclick.net/");
        let parsed = parse_url("http://doubleclick.net\t/").unwrap();
        assert_eq!(parsed.host, "doubleclick.net");
        assert_eq!(parsed.canonical, "http://doubleclick.net/");
        let parsed = parse_url("http://2130706433/").unwrap();
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.canonical, "http://127.0.0.1/");
    }

    #[test]
    fn filter_consultation_url_encodes_only_post_authority_at_signs() {
        assert_eq!(
            filter_consultation_url("http://user:pass@doubleclick.net/@example.com/?x=a@b"),
            "http://user:pass@doubleclick.net/%40example.com/?x=a%40b"
        );
        assert_eq!(
            filter_consultation_url("http://doubleclick.net/"),
            "http://doubleclick.net/"
        );
        assert_eq!(
            filter_consultation_url("http://[::1]:8080/@x"),
            "http://[::1]:8080/%40x"
        );
    }

    #[test]
    fn parse_url_ipv6_host_is_unbracketed_for_resolver() {
        let parsed = parse_url("http://[::1]:8080/x").unwrap();
        assert_eq!(parsed.host, "::1");
        assert_eq!(parsed.port, 8080);
    }

    #[test]
    fn parse_url_extracts_port_and_path() {
        let parsed = parse_url("http://127.0.0.1:8123/page?q=1").unwrap();
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 8123);
        assert_eq!(parsed.path, "/page?q=1");
    }

    #[test]
    fn parse_url_defaults_port_and_path() {
        let parsed = parse_url("http://example.com").unwrap();
        assert_eq!(parsed.port, 80);
        assert_eq!(parsed.path, "/");
    }

    #[test]
    fn parse_url_rejects_bad_port() {
        assert!(parse_url("http://example.com:notaport/").is_err());
    }

    #[test]
    fn host_header_includes_non_default_port() {
        assert_eq!(host_header("example.com", 80, false), "example.com");
        assert_eq!(host_header("127.0.0.1", 8123, false), "127.0.0.1:8123");
        assert_eq!(host_header("::1", 8080, false), "[::1]:8080");
        assert_eq!(host_header("::1", 80, false), "[::1]");
        assert_eq!(host_header("example.com", 443, true), "example.com");
        assert_eq!(host_header("example.com", 8443, true), "example.com:8443");
        // 443 is non-default for plain http and stays explicit.
        assert_eq!(host_header("example.com", 443, false), "example.com:443");
    }

    #[test]
    fn redirect_rewriting_matrix() {
        let body = vec![Bytes::from_static(b"x")];
        // 303: anything but HEAD drops to GET with no body.
        assert_eq!(
            redirect_rewrite(303, &Method::POST, &body),
            (Method::GET, Vec::new())
        );
        assert_eq!(
            redirect_rewrite(303, &Method::GET, &body),
            (Method::GET, Vec::new())
        );
        assert_eq!(
            redirect_rewrite(303, &Method::HEAD, &body),
            (Method::HEAD, body.clone())
        );
        // 301/302: POST drops to GET; other methods replay.
        assert_eq!(
            redirect_rewrite(301, &Method::POST, &body),
            (Method::GET, Vec::new())
        );
        assert_eq!(
            redirect_rewrite(302, &Method::PUT, &body),
            (Method::PUT, body.clone())
        );
        // 307/308 replay verbatim.
        assert_eq!(
            redirect_rewrite(307, &Method::POST, &body),
            (Method::POST, body.clone())
        );
        assert_eq!(
            redirect_rewrite(308, &Method::DELETE, &body),
            (Method::DELETE, body.clone())
        );
        assert!(is_redirect_status(301) && is_redirect_status(308));
        assert!(!is_redirect_status(300) && !is_redirect_status(304) && !is_redirect_status(200));
    }

    #[test]
    fn headers_to_map_last_wins_and_cookies_preserved_raw() {
        let headers = vec![
            ("content-type".to_string(), "text/html".to_string()),
            ("set-cookie".to_string(), "a=1".to_string()),
            ("set-cookie".to_string(), "b=2".to_string()),
            ("x-dup".to_string(), "first".to_string()),
            ("x-dup".to_string(), "second".to_string()),
        ];
        let map = headers_to_map(&headers);
        assert_eq!(map.get("x-dup").unwrap(), "second");
        assert_eq!(
            set_cookie_values(&headers),
            vec!["a=1".to_string(), "b=2".to_string()]
        );
    }

    #[test]
    fn method_parsing() {
        assert_eq!(parse_method("GET").unwrap(), Method::GET);
        assert_eq!(parse_method("post").unwrap(), Method::POST);
        assert!(parse_method("").is_err());
        assert!(parse_method("GE T").is_err());
    }

    #[test]
    fn http_response_ok_has_status_200() {
        let r = HttpResponse::ok();
        assert_eq!(r.status, 200);
        assert!(r.headers.is_empty());
        assert!(r.body.is_empty());
    }

    #[test]
    fn http_response_with_status() {
        let r = HttpResponse::with_status(404);
        assert_eq!(r.status, 404);
    }

    #[test]
    fn zero_max_age_cache_store_neither_evicts_nor_inserts() {
        fn cache_key() -> PreflightCacheKey {
            PreflightCacheKey {
                origin: "http://example.com".to_string(),
                url: "http://127.0.0.1/resource".to_string(),
                credentials: false,
                method: "PUT".to_string(),
                headers: vec![(
                    "content-type".to_string(),
                    "application/octet-stream".to_string(),
                )],
            }
        }
        let key = cache_key();
        let mut state = SecurityState::new();
        state.store_preflight_cache(key.clone(), Duration::from_secs(600));
        assert!(state.preflight_cache_hit(&key));
        state.store_preflight_cache(cache_key(), Duration::ZERO);
        assert!(
            state.preflight_cache_hit(&key),
            "a zero max-age must leave a live grant in place"
        );
        let mut empty = SecurityState::new();
        empty.store_preflight_cache(cache_key(), Duration::ZERO);
        assert!(
            !empty.preflight_cache_hit(&cache_key()),
            "a zero max-age stores no dead entry"
        );
    }

    #[test]
    fn hsts_upgrade_target_rewrites_http_when_policy_stored() {
        struct DummyResolver;
        impl spiral_net::Resolver for DummyResolver {
            async fn resolve(&self, _domain: &str) -> spiral_core::Result<Vec<std::net::IpAddr>> {
                Ok(Vec::new())
            }
        }
        let client: Client<DummyResolver> = Client::new(DummyResolver);
        assert_eq!(client.hsts_upgrade_target("http://example.com/a"), None);
        let mut store = HstsStore::default();
        store.store(
            "example.com",
            policy::HstsPolicy {
                max_age: std::time::Duration::from_secs(3600),
                include_subdomains: false,
                preload: false,
            },
            std::time::Duration::from_secs(0),
        );
        client.install_hsts_store(store);
        assert_eq!(
            client.hsts_upgrade_target("http://example.com/a"),
            Some("https://example.com/a".to_string())
        );
        assert_eq!(client.hsts_upgrade_target("https://example.com/a"), None);
    }

    #[tokio::test]
    async fn request_timeout_pauses_while_a_permission_wait_is_active() {
        // M3-36: a fetch whose connect waits on the user past the
        // budget is not cut off; the deciding time does not count.
        // The wait record is process-wide, so these tests serialise
        // on one lock rather than run in parallel threads.
        let _serial = PERMISSION_TEST_LOCK.lock().await;
        let work = async {
            let wait = PermissionWait::new();
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(wait);
            42
        };
        let started = Instant::now();
        let out = with_budget(Duration::from_millis(100), work).await;
        assert_eq!(out, Some(42));
        assert!(started.elapsed() >= Duration::from_millis(300));
    }

    #[tokio::test]
    async fn request_timeout_still_fires_without_a_permission_wait() {
        let _serial = PERMISSION_TEST_LOCK.lock().await;
        let work = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            42
        };
        let started = Instant::now();
        let out = with_budget(Duration::from_millis(50), work).await;
        assert_eq!(out, None);
        assert!(started.elapsed() < Duration::from_millis(300));
    }

    #[tokio::test]
    async fn time_after_a_permission_wait_still_counts() {
        // The wait is excluded, but the work around it is not: a
        // request that overran its budget before the prompt and
        // again after it still times out.
        let _serial = PERMISSION_TEST_LOCK.lock().await;
        let work = async {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let wait = PermissionWait::new();
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(wait);
            tokio::time::sleep(Duration::from_millis(80)).await;
            42
        };
        let out = with_budget(Duration::from_millis(100), work).await;
        assert_eq!(out, None, "80 ms before + 80 ms after overran 100 ms");

        // The same shape inside the budget completes.
        let work = async {
            let wait = PermissionWait::new();
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(wait);
            tokio::time::sleep(Duration::from_millis(60)).await;
            42
        };
        let out = with_budget(Duration::from_millis(100), work).await;
        assert_eq!(out, Some(42));
    }
}
