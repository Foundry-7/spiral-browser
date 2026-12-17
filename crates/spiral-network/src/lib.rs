//! Spiral Browser — HTTP Client
//!
//! HTTP client and networking for Spiral Browser.
//!
//! # Surfaces
//!
//! - [`HttpClient`] — the Phase 1 hello-world client. Stateful
//!   (`init()`-then-use). Kept for backward compat with the M4.4 call
//!   sites; its GET/POST now perform a real HTTP/1.1 exchange over TCP
//!   (see [`Client`]).
//! - [`Client`] — the **packet 1.6.3 surface**. Generic over a DNS
//!   resolver (`R: spiral_net::Resolver`) and exposes `get` and `post`
//!   against a real `HttpResponse` shape. This is the surface the
//!   renderer pipeline calls from M1-03.
//!
//! M1-03 wires a real `hyper` HTTP/1.1 exchange over TCP: every
//! response comes from the wire (real status, headers and body —
//! including non-200 statuses, passed through faithfully), and
//! connect/DNS/timeout failures surface as errors. Plain `http://` is
//! the slice requirement; `https://` is rejected with an explicit
//! error until the rustls hand-off lands.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper::header::{HeaderName, HeaderValue};
use hyper::{Method, Request, Uri, Version};
use hyper_util::rt::TokioIo;
use spiral_core::{Decision, Error, FilterHook, Party, Result};
use spiral_net::Resolver;
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Per-request deadline for connect + exchange. A request that does
/// not complete within this window fails with [`Error::Network`].
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// HTTP response.
///
/// The body is `Vec<u8>` rather than `String` so binary responses
/// (images, fonts, gzipped HTML) round-trip without a lossy decode.
/// Decoding to `String` / structured types is the caller's job.
pub struct HttpResponse {
    /// HTTP status code (e.g. 200, 404, 500).
    pub status: u16,
    /// Response headers (lowercased key → value).
    pub headers: HashMap<String, String>,
    /// Response body bytes.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Construct an empty 200 OK response.
    ///
    /// Retained as a value constructor for tests and callers that
    /// synthesise responses; the dialling path never fabricates one.
    pub fn ok() -> Self {
        Self {
            status: 200,
            headers: HashMap::new(),
            body: Vec::new(),
        }
    }

    /// Construct a response with the given status and an empty body.
    pub fn with_status(status: u16) -> Self {
        Self {
            status,
            headers: HashMap::new(),
            body: Vec::new(),
        }
    }
}

/// Parsed URL parts for the dialling path.
struct ParsedUrl {
    host: String,
    port: u16,
    path: String,
}

/// Parse an `http://host[:port][/path]` URL.
///
/// `https://` is rejected explicitly: TLS is not wired yet, and
/// fabricating a plaintext exchange for an https resource would be
/// dishonest. Any other scheme is rejected as malformed for this
/// client.
fn parse_http_url(url: &str) -> Result<ParsedUrl> {
    if url.starts_with("https://") {
        return Err(Error::Network(format!(
            "https:// is not supported yet (TLS wiring pending): {url:?}"
        )));
    }
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| Error::Network(format!("URL must be http:// (got {url:?})")))?;
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(Error::Network(format!("URL has empty host: {url:?}")));
    }
    // Strip any userinfo (`user:pass@host`); the filter's host
    // extraction tolerates it, so the dialling path does too.
    let hostport = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    let (host, port) = match hostport.rfind(':') {
        Some(colon) => {
            let port_str = &hostport[colon + 1..];
            let port: u16 = port_str
                .parse()
                .map_err(|_| Error::Network(format!("invalid port in URL: {url:?}")))?;
            (&hostport[..colon], port)
        }
        None => (hostport, 80),
    };
    if host.is_empty() {
        return Err(Error::Network(format!("URL has empty host: {url:?}")));
    }
    let path = if authority_end < rest.len() {
        rest[authority_end..].to_string()
    } else {
        "/".to_string()
    };
    Ok(ParsedUrl {
        host: host.to_string(),
        port,
        path,
    })
}

/// Build the `Host` header value for a dial.
///
/// Includes the port only when it is not the HTTP default (80), per
/// RFC 9110 §7.2.
fn host_header(host: &str, port: u16) -> String {
    if port == 80 {
        host.to_string()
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

/// Perform one HTTP/1.1 exchange over TCP to `addr`.
///
/// Sends `method` with `path`, the `Host` header, `User-Agent`,
/// `Connection: close`, and (for POST) the request body. Returns the
/// wire response: real status, headers and body. Non-200 statuses are
/// returned faithfully — error classification is the caller's job.
async fn exchange(
    addr: SocketAddr,
    host: &str,
    port: u16,
    path: &str,
    method: Method,
    user_agent: &str,
    body: &[u8],
) -> Result<HttpResponse> {
    let stream = TcpStream::connect(addr)
        .await
        .map_err(|e| Error::Network(format!("connect to {addr} failed: {e}")))?;

    let (mut sender, connection) = http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| Error::Network(format!("HTTP handshake with {addr} failed: {e}")))?;

    // Drive the connection future; it completes when the exchange
    // finishes (the server closes after `Connection: close`, or the
    // sender is dropped).
    let connection_task = tokio::spawn(async move {
        if let Err(e) = connection.await {
            log::debug!("HTTP connection closed with error: {e}");
        }
    });

    // Origin-form request target (path only): the authority travels in
    // the `Host` header. Sending the absolute-form URI instead would
    // make path-based servers misroute the request.
    let target = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let uri: Uri = target.parse().map_err(|e: hyper::http::uri::InvalidUri| {
        Error::Network(format!("invalid request URI: {e}"))
    })?;

    let mut builder = Request::builder()
        .method(method.clone())
        .uri(uri)
        .version(Version::HTTP_11)
        .header("host", host_header(host, port))
        .header("user-agent", user_agent)
        .header("connection", "close");
    if method == Method::POST {
        builder = builder.header("content-type", "application/octet-stream");
    }
    let request = builder
        .body(Full::new(hyper::body::Bytes::copy_from_slice(body)))
        .map_err(|e| Error::Network(format!("invalid HTTP request: {e}")))?;

    let response = sender
        .send_request(request)
        .await
        .map_err(|e| Error::Network(format!("HTTP exchange with {addr} failed: {e}")))?;

    let status = response.status().as_u16();
    let mut headers: HashMap<String, String> = HashMap::new();
    for (name, value) in response.headers() {
        let key: &HeaderName = name;
        headers.insert(
            key.as_str().to_ascii_lowercase(),
            header_value_to_string(value),
        );
    }

    let body_bytes = response
        .into_body()
        .collect()
        .await
        .map_err(|e| Error::Network(format!("reading response body from {addr} failed: {e}")))?
        .to_bytes();

    connection_task.abort();

    Ok(HttpResponse {
        status,
        headers,
        body: body_bytes.to_vec(),
    })
}

/// HTTP client (Phase 1 hello-world surface).
///
/// Kept for backward compat with the M4.4 call sites. `init()` marks
/// the client ready; `get`/`post` then perform a real HTTP/1.1
/// exchange (the same wire path as [`Client`], with the system
/// resolver standing in for an explicit `Resolver`).
pub struct HttpClient {
    /// Client is initialized.
    initialized: bool,
    user_agent: String,
}

impl HttpClient {
    /// Create a new HTTP client.
    pub fn new() -> Self {
        Self {
            initialized: false,
            user_agent: format!("SpiralBrowser/{}", env!("CARGO_PKG_VERSION")),
        }
    }

    /// Initialize the client.
    pub fn init(&mut self) -> Result<()> {
        self.initialized = true;
        log::info!("HTTP client initialized");
        Ok(())
    }

    /// Perform a GET request.
    pub async fn get(&self, url: &str) -> Result<HttpResponse> {
        if !self.initialized {
            return Err(Error::Network("Client not initialized".to_string()));
        }
        self.exchange(Method::GET, url, &[]).await
    }

    /// Perform a POST request.
    pub async fn post(&self, url: &str, body: &[u8]) -> Result<HttpResponse> {
        if !self.initialized {
            return Err(Error::Network("Client not initialized".to_string()));
        }
        self.exchange(Method::POST, url, body).await
    }

    /// Check if client is initialized.
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Resolve `url`'s host with the system resolver and run the
    /// exchange. Unlike [`Client`], this surface holds no resolver —
    /// it uses `tokio`'s DNS lookup directly.
    async fn exchange(&self, method: Method, url: &str, body: &[u8]) -> Result<HttpResponse> {
        let parsed = parse_http_url(url)?;
        let addrs = tokio::net::lookup_host((parsed.host.as_str(), parsed.port))
            .await
            .map_err(|e| Error::Network(format!("DNS lookup for {} failed: {e}", parsed.host)))?;
        let addr = addrs
            .into_iter()
            .next()
            .ok_or_else(|| Error::Network(format!("no addresses for {}", parsed.host)))?;
        log::trace!("{} {} -> {}", method.as_str(), url, addr);
        timeout(
            REQUEST_TIMEOUT,
            exchange(
                addr,
                &parsed.host,
                parsed.port,
                &parsed.path,
                method,
                &self.user_agent,
                body,
            ),
        )
        .await
        .map_err(|_| Error::Network(format!("request to {url} timed out")))?
    }
}

impl Default for HttpClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Generic-bound HTTP client (packet 1.6.3 surface).
///
/// `Client<R: Resolver>` takes a DNS resolver by **generic bound**, not
/// `Box<dyn Resolver>`. This matches the workspace-wide convention
/// (ADR 0004): the `Resolver` trait uses native `async fn`, which
/// returns `impl Future + Send` and is **not dyn-compatible**. Generic
/// bounds sidestep the object-safety problem and avoid pulling in the
/// `async-trait` crate workspace-wide.
///
/// M1-03: `get`/`post` resolve the host through `R`, then perform a
/// real HTTP/1.1 exchange over TCP (hyper) to the first resolved
/// address. Plain `http://` only; `https://` is rejected until the
/// rustls hand-off lands.
///
/// # Filter hook (packet 1.6.4, Bet 3)
///
/// `Client` holds an `Option<Box<dyn FilterHook>>`. The default is
/// `None` — the no-op path. When set, every `get` / `post` consults
/// the filter before doing DNS. A `Block` decision surfaces as
/// `Err(Error::Network(...))`. First/third-party classification is
/// `Party::Third` for the dialling path (real first-party detection
/// from the document origin lands with subresource fetching).
pub struct Client<R: Resolver> {
    resolver: R,
    user_agent: String,
    filter: Option<Box<dyn FilterHook>>,
}

impl<R: Resolver> Client<R> {
    /// Construct a `Client` that uses the given resolver.
    pub fn new(resolver: R) -> Self {
        Self {
            resolver,
            user_agent: format!("SpiralBrowser/{}", env!("CARGO_PKG_VERSION")),
            filter: None,
        }
    }

    /// Construct a `Client` with a custom `User-Agent` string.
    pub fn with_user_agent(resolver: R, user_agent: impl Into<String>) -> Self {
        Self {
            resolver,
            user_agent: user_agent.into(),
            filter: None,
        }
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
    ///
    /// Pass `None` to remove the hook (return to the no-op path).
    /// The default `Client::new` has no filter installed.
    pub fn set_filter(&mut self, filter: Option<Box<dyn FilterHook>>) {
        self.filter = filter;
    }

    /// Borrow the installed filter hook, if any.
    #[must_use]
    pub fn filter(&self) -> Option<&dyn FilterHook> {
        self.filter.as_deref()
    }

    /// The policy name advertised by the installed filter, or
    /// `"none"` if no filter is installed. Used for logs.
    #[must_use]
    pub fn filter_policy_name(&self) -> &str {
        self.filter
            .as_deref()
            .map(|f| f.policy_name())
            .unwrap_or("none")
    }

    /// Consult the filter (if installed) and decide whether this
    /// URL is allowed. Returns the [`Decision`] for logging or
    /// returns `Block` as an [`Error::Network`].
    fn check_filter(&self, url: &str) -> Result<()> {
        const PARTY: Party = Party::Third;
        if let Some(f) = self.filter.as_deref() {
            match f.should_block(url, PARTY) {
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

    /// Resolve `parsed.host` and pick the first address.
    async fn resolve_first(&self, parsed: &ParsedUrl, url: &str) -> Result<SocketAddr> {
        let ips = self.resolver.resolve(&parsed.host).await.map_err(|e| {
            Error::Network(format!("resolving {} for {url} failed: {e}", parsed.host))
        })?;
        let ip = ips.into_iter().next().ok_or_else(|| {
            Error::Network(format!(
                "Resolver returned no addresses for {}",
                parsed.host
            ))
        })?;
        Ok(SocketAddr::new(ip, parsed.port))
    }

    /// Perform a `GET` request.
    ///
    /// Consults the filter hook (if installed), resolves the host,
    /// then performs a real HTTP/1.1 exchange over TCP. Non-200
    /// statuses are returned faithfully; connect/DNS/timeout failures
    /// surface as errors.
    pub async fn get(&self, url: &str) -> Result<HttpResponse> {
        self.check_filter(url)?;
        let parsed = parse_http_url(url)?;
        let addr = self.resolve_first(&parsed, url).await?;
        log::trace!(
            "Client<R>::get url={} host={} addr={} ua={}",
            url,
            parsed.host,
            addr,
            self.user_agent
        );
        timeout(
            REQUEST_TIMEOUT,
            exchange(
                addr,
                &parsed.host,
                parsed.port,
                &parsed.path,
                Method::GET,
                &self.user_agent,
                &[],
            ),
        )
        .await
        .map_err(|_| Error::Network(format!("request to {url} timed out")))?
    }

    /// Perform a `POST` request.
    ///
    /// Same wire path as [`get`](Self::get) with the given body bytes.
    pub async fn post(&self, url: &str, body: &[u8]) -> Result<HttpResponse> {
        self.check_filter(url)?;
        let parsed = parse_http_url(url)?;
        let addr = self.resolve_first(&parsed, url).await?;
        log::trace!(
            "Client<R>::post url={} host={} addr={} body_len={} ua={}",
            url,
            parsed.host,
            addr,
            body.len(),
            self.user_agent
        );
        timeout(
            REQUEST_TIMEOUT,
            exchange(
                addr,
                &parsed.host,
                parsed.port,
                &parsed.path,
                Method::POST,
                &self.user_agent,
                body,
            ),
        )
        .await
        .map_err(|_| Error::Network(format!("request to {url} timed out")))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_http_url_strips_scheme_and_path() {
        assert_eq!(
            parse_http_url("http://example.com/foo").unwrap().host,
            "example.com"
        );
        assert_eq!(
            parse_http_url("http://example.com:8080/x").unwrap().host,
            "example.com"
        );
        assert_eq!(
            parse_http_url("http://user:pass@example.com/")
                .unwrap()
                .host,
            "example.com"
        );
    }

    #[test]
    fn parse_http_url_rejects_non_http() {
        assert!(parse_http_url("ftp://example.com").is_err());
        assert!(parse_http_url("not a url").is_err());
    }

    #[test]
    fn parse_http_url_rejects_https_explicitly() {
        let result = parse_http_url("https://example.com/");
        assert!(result.is_err());
        let err = result.err().expect("https must be rejected");
        assert!(err.to_string().contains("not supported yet"), "got: {err}");
    }

    #[test]
    fn parse_http_url_rejects_empty_host() {
        assert!(parse_http_url("http:///foo").is_err());
    }

    #[test]
    fn parse_http_url_extracts_port_and_path() {
        let parsed = parse_http_url("http://127.0.0.1:8123/page?q=1").unwrap();
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 8123);
        assert_eq!(parsed.path, "/page?q=1");
    }

    #[test]
    fn parse_http_url_defaults_port_and_path() {
        let parsed = parse_http_url("http://example.com").unwrap();
        assert_eq!(parsed.port, 80);
        assert_eq!(parsed.path, "/");
    }

    #[test]
    fn parse_http_url_rejects_bad_port() {
        assert!(parse_http_url("http://example.com:notaport/").is_err());
    }

    #[test]
    fn host_header_includes_non_default_port() {
        assert_eq!(host_header("example.com", 80), "example.com");
        assert_eq!(host_header("127.0.0.1", 8123), "127.0.0.1:8123");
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

    #[tokio::test]
    async fn test_create_http_client() {
        let client = HttpClient::new();
        assert!(!client.is_initialized());
    }

    #[tokio::test]
    async fn test_init_http_client() {
        let mut client = HttpClient::new();
        client.init().unwrap();
        assert!(client.is_initialized());
    }

    #[tokio::test]
    async fn test_http_client_get_before_init() {
        let client = HttpClient::new();
        assert!(client.get("http://127.0.0.1/").await.is_err());
    }
}
