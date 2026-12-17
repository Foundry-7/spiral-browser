//! Spiral Browser — HTTP Client
//!
//! HTTP client and networking for Spiral Browser.
//!
//! # Surfaces
//!
//! - [`Client`] — the HTTP client surface. Generic over a DNS
//!   resolver (`R: spiral_core::Resolver`, ADR 0010) and exposes
//!   `get` and `post` against a real `HttpResponse` shape. This
//!   is the surface the renderer pipeline calls from M1-03.
//!
//! ADR 0010 (M2-01) retired the legacy `HttpClient` duplicate
//! surface (init-then-use; no consumer outside its own tests)
//! and moved the `HttpResponse` value contract to
//! `spiral_core`, re-exported below as
//! `spiral_network::HttpResponse`.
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
use spiral_core::{Decision, Error, FilterHook, Host, Party, Resolver, Result, Url};

/// HTTP response value (ADR 0010): the contract lives in
/// `spiral_core` next to `Resolver`; re-exported here so the
/// `spiral_network::HttpResponse` path keeps working.
pub use spiral_core::HttpResponse;
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Per-request deadline for connect + exchange. A request that does
/// not complete within this window fails with [`Error::Network`].
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Parsed URL parts for the dialling path, taken from the
/// single-owner `spiral_core::Url` parser (ADR 0012). `host` is
/// the resolver-facing form (an unbracketed IPv6 literal stays
/// unbracketed; brackets are re-added for the `Host` header).
/// `canonical` is the parsed URL's serialisation, from which
/// the filter-consultation string is derived (see
/// `filter_consultation_url`): the filter never sees the raw
/// input, so its host decision is made on the canonical host
/// that will be dialled, whatever spelling (percent-encoded,
/// backslash, tab-stripped, decimal-IP, IDNA) the caller used.
struct ParsedUrl {
    host: String,
    port: u16,
    path: String,
    canonical: String,
}

/// Parse an `http://host[:port][/path]` URL through
/// `spiral_core::Url`.
///
/// `https://` is rejected explicitly: TLS is not wired yet, and
/// fabricating a plaintext exchange for an https resource would be
/// dishonest. Any other scheme is rejected as malformed for this
/// client. The request target is the parsed path plus query;
/// fragments never reach the wire.
fn parse_http_url(url: &str) -> Result<ParsedUrl> {
    let parsed =
        Url::parse(url).map_err(|e| Error::Network(format!("invalid URL {url:?}: {e}")))?;
    parsed_url_from_url(&parsed, url)
}

/// The dialling parts of an already-parsed `Url`, rejecting
/// non-`http` schemes. `url` is the caller's original input,
/// kept only for error messages.
fn parsed_url_from_url(parsed: &Url, url: &str) -> Result<ParsedUrl> {
    match parsed.scheme() {
        "http" => {}
        "https" => {
            return Err(Error::Network(format!(
                "https:// is not supported yet (TLS wiring pending): {url:?}"
            )));
        }
        other => {
            return Err(Error::Network(format!(
                "URL must be http:// (got scheme {other:?} in {url:?})"
            )));
        }
    }
    let host = match parsed.host() {
        Some(Host::Domain(domain)) => domain.clone(),
        Some(Host::Ipv4(addr)) => addr.to_string(),
        Some(Host::Ipv6(addr)) => addr.to_string(),
        _ => return Err(Error::Network(format!("URL has empty host: {url:?}"))),
    };
    if host.is_empty() {
        return Err(Error::Network(format!("URL has empty host: {url:?}")));
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    let mut path = parsed.path();
    if let Some(query) = parsed.query() {
        path.push('?');
        path.push_str(query);
    }
    Ok(ParsedUrl {
        host,
        port,
        path,
        canonical: parsed.to_string(),
    })
}

/// The string handed to the filter hook for a dial.
///
/// This is the parsed URL's canonical serialisation with one
/// adjustment: every `@` after the authority is percent-encoded.
/// Filter implementations extract the host with a plain
/// splitter that searches for the last `@` in the whole string
/// (`spiral-filter`'s `extract_host` today), so a literal `@`
/// in the path — as in the canonical form of
/// `http://doubleclick.net\@example.com/`, whose path is
/// `/@example.com/` — would make the splitter read the path
/// segment as the host while the dial goes to the authority.
/// Encoding post-authority `@`s keeps the parsed authority the
/// one host the splitter can find, without changing the
/// dialled URL.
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
/// Includes the port only when it is not the HTTP default (80), per
/// RFC 9110 §7.2. IPv6 literals (given unbracketed, as the
/// resolver wants them) are bracketed here.
fn host_header(host: &str, port: u16) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    if port == 80 {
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
        // Parse first, filter second, dial third: the filter
        // hook is consulted on a string derived from the
        // parsed URL (see `filter_consultation_url`), so it
        // decides on the same host that will be dialled (the
        // raw input may spell that host with backslashes,
        // percent-escapes, or stripped tabs that the filter's
        // own splitter cannot see through).
        let parsed = parse_http_url(url)?;
        self.check_filter(&filter_consultation_url(&parsed.canonical))?;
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
        // Parse first, filter second, dial third — see `get`.
        let parsed = parse_http_url(url)?;
        self.check_filter(&filter_consultation_url(&parsed.canonical))?;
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
        assert!(parse_http_url("http://").is_err());
        assert!(parse_http_url("http://:8080/").is_err());
        // Extra slashes are skipped by the WHATWG special
        // authority ignore-slashes state, so this has a host.
        assert_eq!(parse_http_url("http:///foo").unwrap().host, "foo");
    }

    #[test]
    fn parse_http_url_drops_fragment_and_keeps_query() {
        let parsed = parse_http_url("http://example.com/p?q=1#frag").unwrap();
        assert_eq!(parsed.path, "/p?q=1");
    }

    #[test]
    fn parse_http_url_idna_host_reaches_resolver_as_punycode() {
        let parsed = parse_http_url("http://bücher.de/").unwrap();
        assert_eq!(parsed.host, "xn--bcher-kva.de");
    }

    #[test]
    fn parse_http_url_canonical_names_the_dialled_host() {
        // The canonical serialisation the filter string is
        // derived from: host spellings the filter's own
        // splitter cannot see through are already
        // canonicalised by `Url::parse`.
        let parsed = parse_http_url("http://doubleclick.net\\@example.com/").unwrap();
        assert_eq!(parsed.host, "doubleclick.net");
        assert_eq!(parsed.canonical, "http://doubleclick.net/@example.com/");
        let parsed = parse_http_url("http://doubleclick%2Enet/").unwrap();
        assert_eq!(parsed.host, "doubleclick.net");
        assert_eq!(parsed.canonical, "http://doubleclick.net/");
        let parsed = parse_http_url("http://doubleclick.net\t/").unwrap();
        assert_eq!(parsed.host, "doubleclick.net");
        assert_eq!(parsed.canonical, "http://doubleclick.net/");
        let parsed = parse_http_url("http://2130706433/").unwrap();
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.canonical, "http://127.0.0.1/");
    }

    #[test]
    fn filter_consultation_url_encodes_only_post_authority_at_signs() {
        // The authority `@` (userinfo delimiter) is untouched;
        // `@`s in path/query are encoded so a last-`@` host
        // splitter cannot mistake them for the authority.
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
    fn parse_http_url_ipv6_host_is_unbracketed_for_resolver() {
        let parsed = parse_http_url("http://[::1]:8080/x").unwrap();
        assert_eq!(parsed.host, "::1");
        assert_eq!(parsed.port, 8080);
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
        assert_eq!(host_header("::1", 8080), "[::1]:8080");
        assert_eq!(host_header("::1", 80), "[::1]");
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
}
