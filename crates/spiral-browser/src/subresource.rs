//! The shared subresource loader (M3-51): one fetch path
//! with per-page limits, for files a page refers to.
//!
//! The renderer collects a page's references (`<link
//! rel="stylesheet">`, images in M3-52, `@font-face` fonts
//! in M3-69) and each fetch goes through
//! [`SubresourceLoader::fetch_stylesheet`] (or the image /
//! font counterparts) here, over the renderer's brokered
//! [`spiral_network::Client`] with the document
//! `SecurityContext` installed. The client already judges
//! every hop against that context — filter rules, mixed
//! content, the CSP fetch verdict for the requested kind,
//! partitioned cookies, referrer shaping, HSTS — and dials
//! through the broker with the `Subresource` purpose, so
//! Local Network Access and egress policy apply. The loader
//! adds the resource-kind judgements on top: response
//! status, stylesheet content type and `nosniff`, integrity
//! when the page carries it, and the per-page count, byte
//! and time limits, so one slow or missing file delays the
//! first paint only up to the stated budget.
//!
//! Cross-origin loads are not refused by the loader itself:
//! the document CSP (judged per hop inside the client,
//! `style-src-elem` chain for stylesheets) is the page's own
//! policy surface for them, and the broker's egress and
//! Local Network Access checks decide reachability. That
//! differs from classic scripts, which stay same-origin in
//! the renderer (M3-24 subset).

use std::time::{Duration, Instant};

use spiral_core::Resolver;
use spiral_network::policy::{sri_matches, CspFetchKind};
use spiral_network::{Client, StreamingResponse};
use thiserror::Error;

/// Per-page limits for subresource fetches (M3-51 goal 2):
/// counts and bytes bound the work one page can make the
/// renderer do before its first paint, and the time budget
/// bounds the delay itself. Every refused fetch is skipped
/// and rendering carries on without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubresourceLimits {
    /// Most fetches (links plus `@import`s) per page.
    pub max_fetches: usize,
    /// Largest single response body, in bytes.
    pub max_bytes_per_fetch: usize,
    /// Most subresource bytes per page, in total.
    pub max_total_bytes: usize,
    /// Deepest `@import` chain fetched, counting the
    /// document's own sheet as depth 0.
    pub max_import_depth: usize,
    /// Total time all fetches for one page may take before
    /// the first paint, counting from the first fetch. A
    /// fetch that would exceed the remaining budget is
    /// refused and the rest are skipped.
    pub time_budget: Duration,
}

impl Default for SubresourceLimits {
    fn default() -> Self {
        Self {
            max_fetches: 32,
            max_bytes_per_fetch: 2 * 1024 * 1024,
            max_total_bytes: 8 * 1024 * 1024,
            max_import_depth: 3,
            time_budget: Duration::from_secs(3),
        }
    }
}

/// One loaded subresource, already judged.
#[derive(Debug, Clone)]
pub struct LoadedSubresource {
    /// Response body bytes.
    pub body: Vec<u8>,
    /// URL after redirects; relative references inside the
    /// body (a stylesheet's `@import`s) resolve against it.
    pub final_url: String,
    /// The response `Content-Type` header value, if present
    /// (its `charset` parameter decodes the body).
    pub content_type: Option<String>,
}

/// Why a subresource fetch was refused. Every variant is a
/// skip-and-render-on outcome, never a navigation failure.
#[derive(Debug, Error)]
pub enum SubresourceRefusal {
    /// The per-page fetch count is exhausted.
    #[error("subresource fetch limit ({0} per page) reached")]
    FetchCountLimit(usize),
    /// The per-page total byte budget is exhausted.
    #[error("subresource byte limit ({0} bytes per page) reached")]
    TotalByteLimit(usize),
    /// One response body exceeded the per-fetch cap.
    #[error("subresource body exceeds the {0}-byte per-fetch cap")]
    PerFetchByteLimit(usize),
    /// The page's time budget ran out before this fetch.
    #[error("subresource time budget exhausted")]
    TimeLimit,
    /// The fetch itself failed (dial, TLS, policy refusal
    /// inside the client such as mixed content or the CSP
    /// fetch verdict, or a mid-body error).
    #[error("subresource fetch failed: {0}")]
    FetchFailed(String),
    /// The response status was not 2xx.
    #[error("subresource answered status {0}")]
    HttpStatus(u16),
    /// The response content type is not a stylesheet type.
    #[error("subresource served as {0:?}, not text/css")]
    ContentType(String),
    /// `nosniff` was set but no usable stylesheet content
    /// type was declared.
    #[error("subresource refused: nosniff without a text/css content type")]
    Nosniff,
    /// The body's hash does not match the page's `integrity`.
    #[error("subresource failed its integrity check")]
    IntegrityFailed,
}

/// Stateful loader for one page's subresource fetches:
/// create it per navigation with [`SubresourceLoader::new`]
/// (or [`Default`]), then fetch each reference in document
/// order. Limits accounting lives here so every resource
/// kind shares it.
#[derive(Debug, Clone)]
pub struct SubresourceLoader {
    limits: SubresourceLimits,
    fetches_used: usize,
    bytes_used: usize,
    started: Option<Instant>,
}

impl Default for SubresourceLoader {
    fn default() -> Self {
        Self::new(SubresourceLimits::default())
    }
}

impl SubresourceLoader {
    /// A loader with explicit limits (the renderer uses
    /// [`SubresourceLimits::default`]).
    #[must_use]
    pub fn new(limits: SubresourceLimits) -> Self {
        Self {
            limits,
            fetches_used: 0,
            bytes_used: 0,
            started: None,
        }
    }

    /// The limits this loader enforces.
    #[must_use]
    pub fn limits(&self) -> SubresourceLimits {
        self.limits
    }

    /// Fetch one stylesheet through `client` (with the
    /// document `SecurityContext` installed on it, as the
    /// renderer installs per navigation), judging it as a
    /// stylesheet: CSP fetch kind `StyleElem` per hop inside
    /// the client, then status, content type/`nosniff`,
    /// size caps and SRI here. `integrity` is the referring
    /// element's `integrity` attribute, if any (`@import`
    /// carries none).
    pub async fn fetch_stylesheet<R: Resolver>(
        &mut self,
        client: &Client<R>,
        url: &str,
        integrity: Option<&str>,
    ) -> Result<LoadedSubresource, SubresourceRefusal> {
        self.fetch_resource(client, url, ResourceKind::Stylesheet, integrity)
            .await
    }

    /// Fetch one image through `client`, judging it as an
    /// image (M3-52): CSP fetch kind `Img` per hop inside
    /// the client, then status, `nosniff` type enforcement
    /// and the shared size/time/count accounting. Without
    /// `nosniff` the declared content type does not decide
    /// — the decoder sniffs the format from the bytes, as
    /// browsers do. `integrity` is the element's
    /// `integrity` attribute, if any.
    pub async fn fetch_image<R: Resolver>(
        &mut self,
        client: &Client<R>,
        url: &str,
        integrity: Option<&str>,
    ) -> Result<LoadedSubresource, SubresourceRefusal> {
        self.fetch_resource(client, url, ResourceKind::Image, integrity)
            .await
    }

    /// Fetch one web font through `client`, judging it as
    /// a font (M3-69, ADR 0054): CSP fetch kind `Font`
    /// (`font-src` chain) per hop inside the client, then
    /// status, `nosniff` font-type enforcement and the
    /// shared size/time/count accounting, under the same
    /// whole-page budget as stylesheets and images (one
    /// loader instance per page; see [`charge_data_font`]
    /// for the inline counterpart). The caller judges the
    /// bytes themselves as a font (sfnt parse).
    pub async fn fetch_font<R: Resolver>(
        &mut self,
        client: &Client<R>,
        url: &str,
        integrity: Option<&str>,
    ) -> Result<LoadedSubresource, SubresourceRefusal> {
        self.fetch_resource(client, url, ResourceKind::Font, integrity)
            .await
    }

    /// Charge one inline (`data:` URL) font's decoded
    /// bytes to this loader's shared accounting (M3-69):
    /// the fetch count, the time budget and the byte caps
    /// are charged exactly as for a fetched font, so an
    /// inline font cannot spend more page resources than
    /// a network one. Bytes are charged before the cap
    /// verdict, including a body the verdict refuses: the
    /// bytes were decoded either way. The caller decodes
    /// first (a malformed payload refuses before any
    /// charge) and judges the document CSP before calling.
    pub fn charge_data_font(&mut self, byte_len: usize) -> Result<(), SubresourceRefusal> {
        if self.fetches_used >= self.limits.max_fetches {
            return Err(SubresourceRefusal::FetchCountLimit(self.limits.max_fetches));
        }
        if self.bytes_used >= self.limits.max_total_bytes {
            return Err(SubresourceRefusal::TotalByteLimit(
                self.limits.max_total_bytes,
            ));
        }
        let total_remaining = self.limits.max_total_bytes - self.bytes_used;
        let started = *self.started.get_or_insert_with(Instant::now);
        self.limits
            .time_budget
            .checked_sub(started.elapsed())
            .filter(|budget| !budget.is_zero())
            .ok_or(SubresourceRefusal::TimeLimit)?;
        self.fetches_used += 1;
        self.bytes_used += byte_len;
        if byte_len > self.limits.max_bytes_per_fetch.min(total_remaining) {
            return Err(if total_remaining <= self.limits.max_bytes_per_fetch {
                SubresourceRefusal::TotalByteLimit(self.limits.max_total_bytes)
            } else {
                SubresourceRefusal::PerFetchByteLimit(self.limits.max_bytes_per_fetch)
            });
        }
        Ok(())
    }

    /// Shared accounting and fetch path for every
    /// resource kind; only the CSP fetch kind and the
    /// content-type judgement differ.
    async fn fetch_resource<R: Resolver>(
        &mut self,
        client: &Client<R>,
        url: &str,
        kind: ResourceKind,
        integrity: Option<&str>,
    ) -> Result<LoadedSubresource, SubresourceRefusal> {
        if self.fetches_used >= self.limits.max_fetches {
            return Err(SubresourceRefusal::FetchCountLimit(self.limits.max_fetches));
        }
        // The total budget refuses before any transfer once
        // it is spent, and bounds the read below by what
        // remains, so the cap limits bytes actually moved —
        // not just bytes accepted (review round 1).
        if self.bytes_used >= self.limits.max_total_bytes {
            return Err(SubresourceRefusal::TotalByteLimit(
                self.limits.max_total_bytes,
            ));
        }
        let total_remaining = self.limits.max_total_bytes - self.bytes_used;
        let started = *self.started.get_or_insert_with(Instant::now);
        let remaining = self
            .limits
            .time_budget
            .checked_sub(started.elapsed())
            .filter(|budget| !budget.is_zero())
            .ok_or(SubresourceRefusal::TimeLimit)?;
        self.fetches_used += 1;
        // Bytes are charged to the total as they are read
        // (inside the future, so a time-out mid-body still
        // charges what arrived), including a body the
        // integrity check is about to refuse: the bytes
        // were transferred either way (review round 2).
        let loaded = tokio::time::timeout(
            remaining,
            fetch_resource_within(
                client,
                url,
                kind,
                self.limits.max_bytes_per_fetch,
                self.limits.max_total_bytes,
                total_remaining,
                &mut self.bytes_used,
            ),
        )
        .await
        .map_err(|_| SubresourceRefusal::TimeLimit)??;
        if let Some(integrity) = integrity.filter(|value| !value.trim().is_empty()) {
            if !sri_matches(integrity, &loaded.body) {
                return Err(SubresourceRefusal::IntegrityFailed);
            }
        }
        Ok(loaded)
    }
}

/// Which kind of subresource is being fetched: selects the
/// CSP fetch kind and the content-type judgement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResourceKind {
    Stylesheet,
    Image,
    Font,
}

/// The fetch-and-judge half of
/// [`SubresourceLoader::fetch_stylesheet`], split out so the
/// time budget wraps the whole exchange including the body.
async fn fetch_resource_within<R: Resolver>(
    client: &Client<R>,
    url: &str,
    kind: ResourceKind,
    max_bytes_per_fetch: usize,
    max_total_bytes: usize,
    total_remaining: usize,
    charged: &mut usize,
) -> Result<LoadedSubresource, SubresourceRefusal> {
    let csp_kind = match kind {
        ResourceKind::Stylesheet => CspFetchKind::StyleElem,
        ResourceKind::Image => CspFetchKind::Img,
        ResourceKind::Font => CspFetchKind::Font,
    };
    let mut response: StreamingResponse = client
        .get_streaming_for_kind(url, csp_kind)
        .await
        .map_err(|err| SubresourceRefusal::FetchFailed(err.to_string()))?;
    let status = response.status();
    if !(200..300).contains(&status) {
        return Err(SubresourceRefusal::HttpStatus(status));
    }
    let headers = response.headers().clone();
    let content_type = headers.get("content-type").cloned();
    let essence = content_type.as_deref().map(|value| {
        value
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
    });
    let nosniff = headers
        .get("x-content-type-options")
        .is_some_and(|value| value.to_ascii_lowercase().contains("nosniff"));
    match kind {
        ResourceKind::Stylesheet => {
            // No declared type: only `nosniff` refuses,
            // since it forbids deciding the type from the
            // body. Without it the body is judged as CSS
            // text (unsupported rules are skipped downstream).
            if essence.as_deref() != Some("text/css") {
                if nosniff {
                    return Err(SubresourceRefusal::Nosniff);
                }
                if let Some(other) = essence {
                    return Err(SubresourceRefusal::ContentType(other));
                }
            }
        }
        ResourceKind::Image => {
            // `nosniff` requires a declared image type;
            // without it the decoder sniffs the format from
            // the bytes, as browsers do for `<img>`.
            let declared_image = essence.as_deref().is_some_and(|e| e.starts_with("image/"));
            if nosniff && !declared_image {
                return Err(SubresourceRefusal::Nosniff);
            }
        }
        ResourceKind::Font => {
            // `nosniff` requires a declared font type;
            // without it the sfnt check in the caller
            // judges the bytes, as browsers do for fonts.
            if nosniff && !essence.as_deref().is_some_and(is_font_mime) {
                return Err(SubresourceRefusal::Nosniff);
            }
        }
    }
    let mut body: Vec<u8> = Vec::new();
    loop {
        let chunk = response
            .next_chunk()
            .await
            .map_err(|err| SubresourceRefusal::FetchFailed(err.to_string()))?;
        let Some(chunk) = chunk else { break };
        // Charge the chunk to the page total the moment it
        // arrives, before the cap verdict: bytes already
        // transferred by a refused body still count, so
        // repeated oversized sheets cannot amplify past
        // the total (review round 2).
        *charged += chunk.len();
        // Bound the read by whichever budget is tighter,
        // and blame the refusal on that budget (the total
        // wins ties).
        if body.len() + chunk.len() > max_bytes_per_fetch.min(total_remaining) {
            return Err(if total_remaining <= max_bytes_per_fetch {
                SubresourceRefusal::TotalByteLimit(max_total_bytes)
            } else {
                SubresourceRefusal::PerFetchByteLimit(max_bytes_per_fetch)
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(LoadedSubresource {
        body,
        final_url: response.final_url().to_string(),
        content_type,
    })
}

fn is_font_mime(essence: &str) -> bool {
    essence.starts_with("font/")
        || essence.starts_with("application/font-")
        || essence.starts_with("application/x-font-")
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    use spiral_net::DnsResolver;
    use spiral_network::policy::CspFetchKind;
    use spiral_network::{document_security_context, Client, ResponseSecurityHeaders};

    use super::{SubresourceLimits, SubresourceLoader, SubresourceRefusal};

    const CSS: &[u8] = b"body { background-color: #ff0000; }";

    /// One-shot loopback server answering every connection
    /// with the same status/headers/body. Returns its port
    /// and a counter of requests it has answered.
    fn serve_once(
        status: &str,
        headers: &str,
        body: &[u8],
    ) -> (u16, std::sync::Arc<std::sync::Mutex<usize>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let head = format!(
            "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        let body = body.to_vec();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let counted = std::sync::Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                *counted.lock().expect("counter lock") += 1;
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (port, requests)
    }

    fn client() -> Client<DnsResolver> {
        let mut resolver = DnsResolver::new();
        resolver.init().expect("resolver");
        Client::new(resolver)
    }

    #[tokio::test]
    async fn a_stylesheet_loads_through_the_loader() {
        let (port, _) = serve_once("200 OK", "content-type: text/css\r\n", CSS);
        let mut loader = SubresourceLoader::default();
        let loaded = loader
            .fetch_stylesheet(&client(), &format!("http://127.0.0.1:{port}/s.css"), None)
            .await
            .expect("stylesheet loads");
        assert_eq!(loaded.body, CSS);
    }

    #[tokio::test]
    async fn a_zero_time_budget_refuses_before_any_fetch() {
        let limits = SubresourceLimits {
            time_budget: Duration::ZERO,
            ..SubresourceLimits::default()
        };
        let mut loader = SubresourceLoader::new(limits);
        let refused = loader
            .fetch_stylesheet(&client(), "http://127.0.0.1:1/s.css", None)
            .await;
        assert!(
            matches!(refused, Err(SubresourceRefusal::TimeLimit)),
            "expected TimeLimit, got {refused:?}"
        );
    }

    #[tokio::test]
    async fn the_fetch_count_limit_is_enforced() {
        let (port, _) = serve_once("200 OK", "content-type: text/css\r\n", CSS);
        let url = format!("http://127.0.0.1:{port}/s.css");
        let limits = SubresourceLimits {
            max_fetches: 1,
            ..SubresourceLimits::default()
        };
        let mut loader = SubresourceLoader::new(limits);
        let client = client();
        loader
            .fetch_stylesheet(&client, &url, None)
            .await
            .expect("first fetch loads");
        let refused = loader.fetch_stylesheet(&client, &url, None).await;
        assert!(
            matches!(refused, Err(SubresourceRefusal::FetchCountLimit(1))),
            "expected FetchCountLimit, got {refused:?}"
        );
    }

    #[tokio::test]
    async fn the_per_fetch_byte_cap_is_enforced() {
        let (port, _) = serve_once("200 OK", "content-type: text/css\r\n", CSS);
        let limits = SubresourceLimits {
            max_bytes_per_fetch: 4,
            ..SubresourceLimits::default()
        };
        let mut loader = SubresourceLoader::new(limits);
        let refused = loader
            .fetch_stylesheet(&client(), &format!("http://127.0.0.1:{port}/s.css"), None)
            .await;
        assert!(
            matches!(refused, Err(SubresourceRefusal::PerFetchByteLimit(4))),
            "expected PerFetchByteLimit, got {refused:?}"
        );
    }

    #[tokio::test]
    async fn the_total_byte_cap_stops_further_transfers() {
        // The total budget fits exactly one body: the
        // second fetch must refuse before issuing another
        // request (review round 1: the cap previously only
        // applied after each full download).
        let (port, requests) = serve_once("200 OK", "content-type: text/css\r\n", CSS);
        let url = format!("http://127.0.0.1:{port}/s.css");
        let limits = SubresourceLimits {
            max_total_bytes: CSS.len(),
            ..SubresourceLimits::default()
        };
        let mut loader = SubresourceLoader::new(limits);
        let client = client();
        loader
            .fetch_stylesheet(&client, &url, None)
            .await
            .expect("first fetch fills the total budget exactly");
        let refused = loader.fetch_stylesheet(&client, &url, None).await;
        assert!(
            matches!(refused, Err(SubresourceRefusal::TotalByteLimit(_))),
            "expected TotalByteLimit, got {refused:?}"
        );
        assert_eq!(
            *requests.lock().expect("counter lock"),
            1,
            "no second transfer was issued"
        );
    }

    #[tokio::test]
    async fn refused_bodies_still_charge_the_total_budget() {
        // Both budgets are 8 bytes and the body is longer:
        // the first fetch is refused at the cap, but the
        // bytes already read are charged, so the second
        // call refuses on the total before any transfer
        // (review round 2: previously each oversized sheet
        // re-downloaded up to the per-fetch cap).
        let (port, requests) = serve_once("200 OK", "content-type: text/css\r\n", CSS);
        let url = format!("http://127.0.0.1:{port}/s.css");
        let limits = SubresourceLimits {
            max_total_bytes: 8,
            max_bytes_per_fetch: 8,
            ..SubresourceLimits::default()
        };
        let mut loader = SubresourceLoader::new(limits);
        let client = client();
        let first = loader.fetch_stylesheet(&client, &url, None).await;
        assert!(first.is_err(), "the oversized body is refused: {first:?}");
        let second = loader.fetch_stylesheet(&client, &url, None).await;
        assert!(
            matches!(second, Err(SubresourceRefusal::TotalByteLimit(8))),
            "expected TotalByteLimit, got {second:?}"
        );
        assert_eq!(
            *requests.lock().expect("counter lock"),
            1,
            "the refused body charged the budget; no second transfer"
        );
    }

    #[tokio::test]
    async fn an_image_loads_through_the_loader() {
        let (port, _) = serve_once(
            "200 OK",
            "content-type: image/png\r\n",
            include_bytes!("../../spiral-imagedecoder/tests/fixtures/red.png"),
        );
        let mut loader = SubresourceLoader::default();
        let loaded = loader
            .fetch_image(&client(), &format!("http://127.0.0.1:{port}/red.png"), None)
            .await
            .expect("image loads");
        assert_eq!(loaded.body.len(), 75);
    }

    #[tokio::test]
    async fn nosniff_refuses_a_non_image_type_for_images() {
        let (port, _) = serve_once(
            "200 OK",
            "content-type: text/html\r\nx-content-type-options: nosniff\r\n",
            include_bytes!("../../spiral-imagedecoder/tests/fixtures/red.png"),
        );
        let mut loader = SubresourceLoader::default();
        let refused = loader
            .fetch_image(&client(), &format!("http://127.0.0.1:{port}/red.png"), None)
            .await;
        assert!(
            matches!(refused, Err(SubresourceRefusal::Nosniff)),
            "expected Nosniff, got {refused:?}"
        );
    }

    #[tokio::test]
    async fn a_font_loads_through_the_loader() {
        let bytes = spiral_gyre::TextFont::default().face_bytes();
        let (port, _) = serve_once("200 OK", "content-type: font/ttf\r\n", bytes);
        let mut loader = SubresourceLoader::default();
        let loaded = loader
            .fetch_font(
                &client(),
                &format!("http://127.0.0.1:{port}/face.ttf"),
                None,
            )
            .await
            .expect("font loads");
        assert_eq!(loaded.body.as_slice(), bytes);
    }

    #[tokio::test]
    async fn nosniff_refuses_a_non_font_type_for_fonts() {
        let bytes = spiral_gyre::TextFont::default().face_bytes();
        let (port, _) = serve_once(
            "200 OK",
            "content-type: text/html\r\nx-content-type-options: nosniff\r\n",
            bytes,
        );
        let mut loader = SubresourceLoader::default();
        let refused = loader
            .fetch_font(
                &client(),
                &format!("http://127.0.0.1:{port}/face.ttf"),
                None,
            )
            .await;
        assert!(
            matches!(refused, Err(SubresourceRefusal::Nosniff)),
            "expected Nosniff, got {refused:?}"
        );
    }

    #[tokio::test]
    async fn fonts_share_the_one_page_budget() {
        // One fetch budget for the whole page (ADR 0044,
        // M3-69): a font fetch spends the same count the
        // stylesheet fetch would need, so the second fetch
        // refuses before any transfer.
        let font_port = serve_once(
            "200 OK",
            "content-type: font/ttf\r\n",
            spiral_gyre::TextFont::default().face_bytes(),
        )
        .0;
        let (sheet_port, sheets) = serve_once("200 OK", "content-type: text/css\r\n", CSS);
        let limits = SubresourceLimits {
            max_fetches: 1,
            ..SubresourceLimits::default()
        };
        let mut loader = SubresourceLoader::new(limits);
        let client = client();
        loader
            .fetch_font(
                &client,
                &format!("http://127.0.0.1:{font_port}/face.ttf"),
                None,
            )
            .await
            .expect("font loads first");
        let refused = loader
            .fetch_stylesheet(
                &client,
                &format!("http://127.0.0.1:{sheet_port}/s.css"),
                None,
            )
            .await;
        assert!(
            matches!(refused, Err(SubresourceRefusal::FetchCountLimit(1))),
            "expected FetchCountLimit, got {refused:?}"
        );
        assert_eq!(
            *sheets.lock().expect("counter lock"),
            0,
            "no stylesheet transfer was issued"
        );
    }

    #[tokio::test]
    async fn data_fonts_charge_the_shared_budget() {
        // An inline (`data:`) font charges the same
        // counts and caps a fetched one does (M3-69).
        let font_len = spiral_gyre::TextFont::default().face_bytes().len();
        let mut loader = SubresourceLoader::default();
        loader
            .charge_data_font(font_len)
            .expect("inline font charges the budget");
        // A zero fetch budget refuses before any charge.
        let mut zero = SubresourceLoader::new(SubresourceLimits {
            max_fetches: 0,
            ..SubresourceLimits::default()
        });
        assert!(
            matches!(
                zero.charge_data_font(1),
                Err(SubresourceRefusal::FetchCountLimit(0))
            ),
            "expected FetchCountLimit"
        );
        // The per-fetch cap names its refusal and still
        // charges the bytes it refused: a loader whose
        // total fits exactly one such body then refuses the
        // next charge on the total before counting it.
        let mut capped = SubresourceLoader::new(SubresourceLimits {
            max_bytes_per_fetch: 16,
            max_total_bytes: 16,
            ..SubresourceLimits::default()
        });
        assert!(
            matches!(
                capped.charge_data_font(font_len),
                Err(SubresourceRefusal::TotalByteLimit(16))
            ),
            "expected TotalByteLimit (the tighter budget wins)"
        );
        assert!(
            matches!(
                capped.charge_data_font(1),
                Err(SubresourceRefusal::TotalByteLimit(16))
            ),
            "the refused body charged the total budget; no further charge"
        );
    }

    #[tokio::test]
    async fn mixed_content_is_refused_under_an_https_document() {
        // The stylesheet is plain http under an https
        // document: the client refuses it per hop before
        // dialling (mixed content), and the loader surfaces
        // that refusal.
        let document = spiral_core::Url::parse("https://example.test/page").expect("doc url");
        let context =
            document_security_context(&document, &ResponseSecurityHeaders::default(), &[], None);
        assert_eq!(context.fetch_kind, CspFetchKind::ScriptElem);
        let client = client();
        client.set_security_context(Some(context));
        let mut loader = SubresourceLoader::default();
        let refused = loader
            .fetch_stylesheet(&client, "http://127.0.0.1:1/s.css", None)
            .await;
        match refused {
            Err(SubresourceRefusal::FetchFailed(message)) => {
                assert!(message.contains("mixed content"), "got: {message}");
            }
            other => panic!("expected mixed-content refusal, got {other:?}"),
        }
    }
}
