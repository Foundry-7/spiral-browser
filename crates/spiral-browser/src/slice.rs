//! M1-03 vertical slice — real fetch to rendered PNG.
//!
//! The slice pipeline, in order:
//!
//! 1. **Fetch** — [`spiral_network::Client`] performs a real HTTP/1.1
//!    exchange over TCP (the default `spiral_filter::Filter` policy is
//!    installed on the client via the core `FilterHook`, so known
//!    trackers are blocked before any dialling).
//! 2. **Parse** — the response is read as what its headers say it is
//!    (HTML or plain text, in its declared encoding); a file is
//!    refused (M3-59).
//! 3. **Layout** — Gyre computes block layout for the DOM at the tab
//!    viewport size.
//! 4. **Paint** — [`spiral_paint::PaintEngine`] builds a
//!    retained display list from the layout tree, the DOM
//!    and the stylesheet (backgrounds, borders, text runs
//!    at their Gyre positions, opacity layers; M2-14).
//! 5. **Render** — the tile cache above the software
//!    renderer rasterises the display list tile by tile
//!    and the PNG bytes are returned (and written to disk
//!    by the caller).
//!
//! JavaScript execution is out of scope (Vortex binds in M2); the
//! slice proves fetch/parse/layout/paint/render with real bytes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use log::info;
use thiserror::Error;

use spiral_core::{BrowserConfig, Resolver};
use spiral_gyre::LayoutEngine;
use spiral_net::DnsResolver;
use spiral_network::document_type::{disposition, document_type, DocumentType, SNIFF_LEN};
use spiral_network::policy::{sri_matches, CspFetchKind};
use spiral_network::{Client, StreamingResponse};
use spiral_paint::{DirtyRegion, DisplayList, ImageStore, PaintEngine, PaintRect, RenderOp};
use spiral_render::{encode_png, TileCache};

use crate::subresource::SubresourceLimits;
use crate::tab::TabState;

/// Default output path for the slice render.
pub const DEFAULT_SLICE_RENDER_PATH: &str = "target/m1-03-slice.png";

/// Errors from the vertical-slice pipeline.
#[derive(Debug, Error)]
pub enum SliceError {
    #[error("network error: {0}")]
    Network(#[from] spiral_core::Error),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("layout error: {0}")]
    Layout(spiral_core::Error),
    #[error("paint error: {0}")]
    Paint(spiral_core::Error),
    #[error("renderer error: {0}")]
    Renderer(#[from] spiral_render::RenderError),
    #[error("png encoder error: {0}")]
    Png(#[from] spiral_render::PngError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported status {0} for {1}")]
    BadStatus(u16, String),
    #[error("{0} is a file, not a page")]
    NotAPage(String),
}

pub type SliceResult<T> = std::result::Result<T, SliceError>;

/// The rendered slice output.
pub struct SliceOutput {
    /// PNG bytes.
    pub png: Vec<u8>,
    /// HTTP status the page was fetched with.
    pub status: u16,
    /// Number of display-list ops painted.
    pub op_count: usize,
}

/// Fetch `url` through the default filter policy, parse it, lay it
/// out, paint it and render PNG bytes.
///
/// `url` must be a plain `http://` URL (the slice requirement). The
/// filter is the default `spiral_filter::Filter` ("worst offenders"
/// policy) installed on the client, so known trackers are blocked
/// before dialling. Raises [`SliceError::BadStatus`] for non-2xx
/// responses so a failed fetch never renders as if it succeeded.
pub async fn fetch_and_render(url: &str) -> SliceResult<SliceOutput> {
    let mut resolver = DnsResolver::new();
    resolver.init().map_err(SliceError::Network)?;
    let mut client = Client::new(resolver);
    client.set_filter(Some(Box::new(spiral_filter::Filter::with_default_policy())));

    let response = client.get(url).await.map_err(SliceError::Network)?;
    if !(200..300).contains(&response.status) {
        return Err(SliceError::BadStatus(response.status, url.to_string()));
    }

    let dom = document_from_response(response.status, &response.headers, &response.body).map_err(
        |err| match err {
            DocumentError::Network(err) => SliceError::Network(err),
            DocumentError::Parse(detail) => SliceError::Parse(detail),
            DocumentError::Empty(status) => SliceError::BadStatus(status, url.to_string()),
            DocumentError::File { .. } => SliceError::NotAPage(url.to_string()),
        },
    )?;
    let (renderer, op_count) = render_dom_core(
        &dom,
        &spiral_fmt::Stylesheet::default(),
        &RenderImages::default(),
    )?;
    Ok(SliceOutput {
        png: encode_png(&renderer).map_err(SliceError::Png)?,
        status: response.status,
        op_count,
    })
}

/// Why a response gave no document to show (M3-59).
#[derive(Debug)]
pub enum DocumentError {
    /// The body did not arrive.
    Network(spiral_core::Error),
    /// The HTML parser failed.
    Parse(String),
    /// An error status with an empty body.
    Empty(u16),
    /// A file: a type Spiral cannot show, or one the server wants
    /// saved. `filename` is the server's name for it, untrusted.
    File {
        /// The server's file name, if it gave one.
        filename: Option<String>,
    },
}

/// A response read and turned into a document.
pub struct LoadedDocument {
    /// The parsed page, or plain text wrapped in one.
    pub dom: spiral_dom::Dom,
    /// Size of the body.
    pub bytes: usize,
}

/// Decide what a response is before parsing any of it, then read the
/// rest and build its document. A file is
/// refused as soon as its type is known, without reading the rest.
///
/// # Errors
///
/// See [`DocumentError`].
pub async fn read_document(
    response: &mut StreamingResponse,
) -> std::result::Result<LoadedDocument, DocumentError> {
    let (status, headers) = (response.status(), response.headers().clone());
    let mut body: Vec<u8> = Vec::new();
    let mut checked = false;
    while let Some(chunk) = response
        .next_chunk()
        .await
        .map_err(DocumentError::Network)?
    {
        body.extend_from_slice(&chunk);
        if !checked && body.len() >= SNIFF_LEN {
            showable_type(status, &headers, &body)?;
            checked = true;
        }
    }
    Ok(LoadedDocument {
        dom: document_from_response(status, &headers, &body)?,
        bytes: body.len(),
    })
}

/// The document in a complete response (see [`read_document`]).
///
/// # Errors
///
/// See [`DocumentError`].
pub fn document_from_response(
    status: u16,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> std::result::Result<spiral_dom::Dom, DocumentError> {
    let parsed = match showable_type(status, headers, body)? {
        DocumentType::Html { charset } => {
            spiral_fmt::parse_html_bytes(body, charset.as_deref()).map_err(|err| err.to_string())
        }
        DocumentType::Text { charset } => text_document(&spiral_fmt::encoding::decode_text_bytes(
            body,
            charset.as_deref(),
        ))
        .map_err(|err| err.to_string()),
        DocumentType::Other { .. } => {
            return Err(DocumentError::File { filename: None });
        }
    };
    parsed.map_err(DocumentError::Parse)
}

/// The response's type, if it is one to show.
fn showable_type(
    status: u16,
    headers: &HashMap<String, String>,
    prefix: &[u8],
) -> std::result::Result<DocumentType, DocumentError> {
    let found = document_type(headers, prefix);
    let asked = disposition(headers);
    if (200..300).contains(&status) {
        if asked.attachment || matches!(found, DocumentType::Other { .. }) {
            return Err(DocumentError::File {
                filename: asked.filename,
            });
        }
    } else if prefix.is_empty() || matches!(found, DocumentType::Other { .. }) {
        // Nothing to show, and an error is not worth saving.
        return Err(DocumentError::Empty(status));
    }
    Ok(found)
}

/// Plain text as a document: one preserved block per line, built
/// node by node so that nothing in it is ever read as markup.
fn text_document(text: &str) -> spiral_core::Result<spiral_dom::Dom> {
    const LINE_HEIGHT: usize = 20;
    let mut dom = spiral_dom::Dom::new();
    let html = dom.create_element("html");
    dom.append_child(dom.root, html)?;
    let body = dom.create_element("body");
    dom.append_child(html, body)?;
    for line in text.lines() {
        let block = dom.create_element("div");
        if line.trim().is_empty() {
            dom.set_attribute(
                block,
                "style",
                &format!("height: {LINE_HEIGHT}px; white-space: pre"),
            )?;
        } else {
            dom.set_attribute(block, "style", "white-space: pre")?;
        }
        let content = dom.create_text(line);
        dom.append_child(block, content)?;
        dom.append_child(body, block)?;
    }
    Ok(dom)
}

/// Parse and render `html` to a software framebuffer (the slice
/// URL is used only for logging).
///
/// This is the fetch-free core of [`fetch_and_render`], exercised
/// directly by the integration tests so layout/paint/render behaviour
/// is proven without a server. The windowed shell (M3-01) presents
/// this framebuffer directly; [`render_html`] is the PNG-encoding
/// wrapper the headless slice has always used, and both share this
/// one pipeline so window and PNG can never diverge.
pub fn render_html_frame(html: &str, url: &str) -> SliceResult<spiral_render::SoftwareRenderer> {
    Ok(render_html_core(html, url)?.0)
}

/// Render an already-parsed DOM to a software framebuffer
/// (M3-02): the shell's stored-DOM path after navigation, over
/// the identical layout→paint→tile pipeline as
/// [`render_html_frame`].
pub fn render_dom_frame(dom: &spiral_dom::Dom) -> SliceResult<spiral_render::SoftwareRenderer> {
    render_dom_frame_with_stylesheet(dom, &spiral_fmt::Stylesheet::default())
}

/// Render an already-parsed DOM against a caller-supplied author
/// stylesheet instead of an empty one (M3-50): the renderer
/// collects the page's `<style>` blocks after its scripts have
/// run, filters them through the document CSP, and passes the
/// concatenated sheet here so the same rules reach both layout
/// and paint. Callers with no page stylesheet keep
/// [`render_dom_frame`].
pub fn render_dom_frame_with_stylesheet(
    dom: &spiral_dom::Dom,
    stylesheet: &spiral_fmt::Stylesheet,
) -> SliceResult<spiral_render::SoftwareRenderer> {
    render_dom_frame_with_images(dom, stylesheet, &RenderImages::default())
}

/// Decoded page images for one render (M3-52): natural
/// sizes by `<img>` node id for layout, pixels by resolved
/// URL for paint, and the document URL relative references
/// resolve against. The renderer fetches and decodes them
/// (in its sandbox, through the subresource loader); the
/// default is no images, which renders `<img>` by its CSS
/// size/attributes/`alt` only.
/// Per-page cap on decoded image bytes retained for one
/// render (M3-52 review round 1): fetched bytes are already
/// bounded by the loader, but decoding expands them (a
/// small compressed file can declare megapixels), and one
/// image referenced by many elements must not multiply
/// that. Beyond the cap an image is skipped (its elements
/// fall back to attributes/`alt`).
pub const MAX_DECODED_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RenderImages {
    /// Natural pixel sizes by `<img>` element node id.
    pub sizes: HashMap<spiral_dom::NodeId, (u32, u32)>,
    /// Decoded images by resolved absolute URL.
    pub store: ImageStore,
    /// Document URL for resolving relative references.
    pub base_url: String,
    /// Decoded-byte budget for this render; see
    /// [`MAX_DECODED_BYTES`].
    pub decoded_cap: usize,
    decoded_bytes: usize,
    /// Live form state for paint (M3-55): the renderer's
    /// edited values/focus ride along with the images.
    pub forms: spiral_paint::FormState,
}

impl Default for RenderImages {
    fn default() -> Self {
        Self {
            sizes: HashMap::new(),
            store: ImageStore::new(),
            base_url: String::new(),
            decoded_cap: MAX_DECODED_BYTES,
            decoded_bytes: 0,
            forms: spiral_paint::FormState::default(),
        }
    }
}

impl RenderImages {
    /// Store one decoded image under its (resolved URL,
    /// integrity) key if the decoded-byte budget allows;
    /// returns whether it was stored. Re-inserting a
    /// stored key replaces it without double-charging.
    pub fn insert_image(
        &mut self,
        url: String,
        integrity: String,
        image: spiral_paint::PaintImage,
    ) -> bool {
        let key = (url, integrity);
        let replaced = self.store.get(&key).map_or(0, |old| old.rgba.len());
        let net = image.rgba.len().saturating_sub(replaced);
        if self.decoded_bytes + net > self.decoded_cap {
            return false;
        }
        self.decoded_bytes += net;
        self.store.insert(key, image);
        true
    }

    /// Decoded bytes currently retained.
    #[must_use]
    pub fn decoded_bytes(&self) -> usize {
        self.decoded_bytes
    }
}

/// Per-page budget for web-font fetches (M3-69, ADR 0054):
/// initialised from the shared subresource loader's limits
/// ([`SubresourceLimits`]) so a font face is bounded by
/// the same count, byte and time numbers as a stylesheet
/// or image, but accounted separately until the loader
/// grows a font kind (M3-131). Bytes are charged as they
/// arrive, including bodies a later judgement refuses.
#[derive(Debug, Clone)]
pub struct WebFontFetchBudget {
    limits: SubresourceLimits,
    fetches_used: usize,
    bytes_used: usize,
    started: Option<Instant>,
}

impl WebFontFetchBudget {
    /// A budget enforcing `limits` (the renderer passes
    /// its loader's limits).
    #[must_use]
    pub fn from_limits(limits: SubresourceLimits) -> Self {
        Self {
            limits,
            fetches_used: 0,
            bytes_used: 0,
            started: None,
        }
    }

    /// The limits this budget enforces.
    #[must_use]
    pub fn limits(&self) -> SubresourceLimits {
        self.limits
    }
}

/// Why a web-font fetch was refused. Every variant is a
/// skip-this-candidate outcome: the renderer tries the
/// next `src` candidate, then the bundled faces.
#[derive(Debug, Error)]
pub enum WebFontFetchRefusal {
    /// The per-page fetch count is exhausted.
    #[error("web font fetch limit ({0} per page) reached")]
    FetchCountLimit(usize),
    /// The per-page total byte budget is exhausted.
    #[error("web font byte limit ({0} bytes per page) reached")]
    TotalByteLimit(usize),
    /// One response body exceeded the per-fetch cap.
    #[error("web font body exceeds the {0}-byte per-fetch cap")]
    PerFetchByteLimit(usize),
    /// The page's time budget ran out before this fetch.
    #[error("web font time budget exhausted")]
    TimeLimit,
    /// The fetch itself failed (dial, TLS, or a policy
    /// refusal inside the client: CSP `font-src` per hop,
    /// mixed content, filter, broker egress), or a
    /// mid-body error.
    #[error("web font fetch failed: {0}")]
    FetchFailed(String),
    /// The response status was not 2xx.
    #[error("web font answered status {0}")]
    HttpStatus(u16),
    /// `nosniff` was set but no font content type was
    /// declared.
    #[error("web font refused: nosniff without a font content type")]
    Nosniff,
    /// The body's hash does not match the declared
    /// integrity.
    #[error("web font failed its integrity check")]
    IntegrityFailed,
    /// The bytes do not parse as an sfnt font (WOFF and
    /// WOFF2 payloads land here until M3-128).
    #[error("web font bytes do not parse as a font")]
    InvalidFont,
    /// A `data:` URL whose header or payload is malformed
    /// (not base64 where declared, bad percent escapes).
    #[error("web font data URL is malformed")]
    InvalidDataUrl,
}

/// Fetch one web font through `client` (with the document
/// `SecurityContext` installed, as the renderer installs
/// per navigation), judging it as a font: CSP fetch kind
/// `Font` (`font-src` chain) per hop, mixed content and
/// the rest of the document policy inside the client,
/// then status, `nosniff` font-type enforcement, the
/// budget's size/time/count accounting and SRI here, and
/// finally an sfnt parse check. `integrity` is the
/// referring declaration's integrity value, if any
/// (`@font-face` declares none today; the parameter keeps
/// the judgement where a future descriptor needs it).
pub async fn fetch_web_font<R: Resolver>(
    client: &Client<R>,
    budget: &mut WebFontFetchBudget,
    url: &str,
    integrity: Option<&str>,
) -> Result<Vec<u8>, WebFontFetchRefusal> {
    if budget.fetches_used >= budget.limits.max_fetches {
        return Err(WebFontFetchRefusal::FetchCountLimit(
            budget.limits.max_fetches,
        ));
    }
    if budget.bytes_used >= budget.limits.max_total_bytes {
        return Err(WebFontFetchRefusal::TotalByteLimit(
            budget.limits.max_total_bytes,
        ));
    }
    let total_remaining = budget.limits.max_total_bytes - budget.bytes_used;
    let started = *budget.started.get_or_insert_with(Instant::now);
    let remaining = budget
        .limits
        .time_budget
        .checked_sub(started.elapsed())
        .filter(|left| !left.is_zero())
        .ok_or(WebFontFetchRefusal::TimeLimit)?;
    budget.fetches_used += 1;
    let body = tokio::time::timeout(
        remaining,
        fetch_web_font_within(
            client,
            url,
            budget.limits.max_bytes_per_fetch,
            budget.limits.max_total_bytes,
            total_remaining,
            &mut budget.bytes_used,
        ),
    )
    .await
    .map_err(|_| WebFontFetchRefusal::TimeLimit)??;
    if let Some(integrity) = integrity.filter(|value| !value.trim().is_empty()) {
        if !sri_matches(integrity, &body) {
            return Err(WebFontFetchRefusal::IntegrityFailed);
        }
    }
    if !spiral_gyre::fonts::is_valid_font_bytes(&body) {
        return Err(WebFontFetchRefusal::InvalidFont);
    }
    Ok(body)
}

/// Decode one `data:` URL web font (M3-69, ADR 0054) under
/// the same budget as a network fetch: the count, byte and
/// time gates are charged identically, so an inline font
/// cannot spend more page resources than a fetched one.
/// The caller judges the document CSP (`font-src` verdict
/// for the `data:` URL) before calling, as the client's
/// per-hop judgement does for network URLs. A `;base64`
/// payload decodes forgivingly (whitespace removed,
/// missing padding supplied); any other payload is
/// percent-decoded. Malformed payloads refuse by name.
pub fn decode_data_font(
    budget: &mut WebFontFetchBudget,
    reference: &str,
) -> Result<Vec<u8>, WebFontFetchRefusal> {
    if budget.fetches_used >= budget.limits.max_fetches {
        return Err(WebFontFetchRefusal::FetchCountLimit(
            budget.limits.max_fetches,
        ));
    }
    if budget.bytes_used >= budget.limits.max_total_bytes {
        return Err(WebFontFetchRefusal::TotalByteLimit(
            budget.limits.max_total_bytes,
        ));
    }
    let total_remaining = budget.limits.max_total_bytes - budget.bytes_used;
    let started = *budget.started.get_or_insert_with(Instant::now);
    budget
        .limits
        .time_budget
        .checked_sub(started.elapsed())
        .filter(|left| !left.is_zero())
        .ok_or(WebFontFetchRefusal::TimeLimit)?;
    budget.fetches_used += 1;
    let trimmed = reference.trim();
    let Some(rest) = trimmed
        .get(..5)
        .filter(|prefix| prefix.eq_ignore_ascii_case("data:"))
        .map(|_| &trimmed[5..])
    else {
        return Err(WebFontFetchRefusal::InvalidDataUrl);
    };
    let Some((header, payload)) = rest.split_once(',') else {
        return Err(WebFontFetchRefusal::InvalidDataUrl);
    };
    let is_base64 = header
        .split(';')
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));
    let decoded = if is_base64 {
        base64_decode_forgiving(payload)
    } else {
        percent_decode(payload)
    }
    .ok_or(WebFontFetchRefusal::InvalidDataUrl)?;
    budget.bytes_used += decoded.len();
    if decoded.len() > budget.limits.max_bytes_per_fetch.min(total_remaining) {
        return Err(if total_remaining <= budget.limits.max_bytes_per_fetch {
            WebFontFetchRefusal::TotalByteLimit(budget.limits.max_total_bytes)
        } else {
            WebFontFetchRefusal::PerFetchByteLimit(budget.limits.max_bytes_per_fetch)
        });
    }
    if !spiral_gyre::fonts::is_valid_font_bytes(&decoded) {
        return Err(WebFontFetchRefusal::InvalidFont);
    }
    Ok(decoded)
}

/// Forgiving base64 decode (the WHATWG `atob` shape):
/// ASCII whitespace is removed, trailing padding may be
/// missing, and anything else malformed is `None`. A small
/// strict decoder lives here because `spiral-browser` has
/// no base64 dependency of its own; it is a codec, not a
/// cryptographic primitive, and its tests pin the RFC 4648
/// vectors and the rejection cases.
fn base64_decode_forgiving(text: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some(u32::from(byte - b'A')),
            b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut body: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    while body.last() == Some(&b'=') {
        body.pop();
    }
    if body.len() % 4 == 1 {
        return None;
    }
    let mut values = Vec::with_capacity(body.len());
    for &byte in &body {
        values.push(value(byte)?);
    }
    let mut out = Vec::with_capacity(values.len() * 3 / 4 + 3);
    for chunk in values.chunks(4) {
        match chunk {
            [a, b, c, d] => {
                out.push(((a << 2) | (b >> 4)) as u8);
                out.push(((b << 4) | (c >> 2)) as u8);
                out.push(((c << 6) | d) as u8);
            }
            [a, b, c] => {
                out.push(((a << 2) | (b >> 4)) as u8);
                out.push(((b << 4) | (c >> 2)) as u8);
            }
            [a, b] => {
                out.push(((a << 2) | (b >> 4)) as u8);
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Percent-decode a `data:` URL payload (`%XX` escapes;
/// `+` is a literal plus here, as in data URLs).
fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = *bytes.get(i + 1)?;
            let lo = *bytes.get(i + 2)?;
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            out.push((hex(hi)? << 4) | hex(lo)?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

async fn fetch_web_font_within<R: Resolver>(
    client: &Client<R>,
    url: &str,
    max_bytes_per_fetch: usize,
    max_total_bytes: usize,
    total_remaining: usize,
    charged: &mut usize,
) -> Result<Vec<u8>, WebFontFetchRefusal> {
    let mut response: StreamingResponse = client
        .get_streaming_for_kind(url, CspFetchKind::Font)
        .await
        .map_err(|err| WebFontFetchRefusal::FetchFailed(err.to_string()))?;
    let status = response.status();
    if !(200..300).contains(&status) {
        return Err(WebFontFetchRefusal::HttpStatus(status));
    }
    let headers = response.headers().clone();
    let essence = headers.get("content-type").map(|value| {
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
    if nosniff {
        let declared_font = essence.as_deref().is_some_and(is_font_mime);
        if !declared_font {
            return Err(WebFontFetchRefusal::Nosniff);
        }
    }
    let mut body: Vec<u8> = Vec::new();
    loop {
        let chunk = response
            .next_chunk()
            .await
            .map_err(|err| WebFontFetchRefusal::FetchFailed(err.to_string()))?;
        let Some(chunk) = chunk else { break };
        *charged += chunk.len();
        if body.len() + chunk.len() > max_bytes_per_fetch.min(total_remaining) {
            return Err(if total_remaining <= max_bytes_per_fetch {
                WebFontFetchRefusal::TotalByteLimit(max_total_bytes)
            } else {
                WebFontFetchRefusal::PerFetchByteLimit(max_bytes_per_fetch)
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn is_font_mime(essence: &str) -> bool {
    essence.starts_with("font/")
        || essence.starts_with("application/font-")
        || essence.starts_with("application/x-font-")
}

/// Render an already-parsed DOM with a caller-supplied
/// author stylesheet and decoded page images (M3-52): the
/// renderer's path, where `<img>` elements size from their
/// loaded images and paint their pixels, and
/// `background-image` layers draw from the same store.
pub fn render_dom_frame_with_images(
    dom: &spiral_dom::Dom,
    stylesheet: &spiral_fmt::Stylesheet,
    images: &RenderImages,
) -> SliceResult<spiral_render::SoftwareRenderer> {
    Ok(render_dom_core(dom, stylesheet, images)?.0)
}

/// One rendered frame plus the display-list op count that produced
/// it (the count is a logging/observable property of the PNG path).
fn render_html_core(
    html: &str,
    _url: &str,
) -> SliceResult<(spiral_render::SoftwareRenderer, usize)> {
    let dom = spiral_fmt::parse_html(html)
        .map_err(|e| SliceError::Parse(format!("HTML parse failed for {html:?}: {e}")))?;
    render_dom_core(
        &dom,
        &spiral_fmt::Stylesheet::default(),
        &RenderImages::default(),
    )
}

fn render_dom_core(
    dom: &spiral_dom::Dom,
    stylesheet: &spiral_fmt::Stylesheet,
    images: &RenderImages,
) -> SliceResult<(spiral_render::SoftwareRenderer, usize)> {
    let (vw, vh) = TabState::DEFAULT_VIEWPORT;
    let rendered = render_dom_core_view(
        dom,
        stylesheet,
        images,
        &PageView {
            width: vw,
            height: vh,
            scroll_y: 0.0,
            scale: 1.0,
            fragment: None,
        },
    )?;
    Ok((rendered.renderer, rendered.op_count))
}

/// The viewport a [`render_dom_frame_view`] call paints:
/// logical-pixel size, desired scroll offset, display
/// scale factor, and an optional URL fragment to scroll
/// to instead of `scroll_y` (M3-53).
#[derive(Debug, Clone)]
pub struct PageView {
    /// Viewport width in logical pixels.
    pub width: f32,
    /// Viewport height in logical pixels.
    pub height: f32,
    /// Desired vertical scroll offset in logical pixels.
    pub scroll_y: f32,
    /// Device pixels per logical pixel.
    pub scale: f32,
    /// Fragment (`#name`) to scroll into view on this
    /// render, when the address carried one.
    pub fragment: Option<String>,
}

impl Default for PageView {
    fn default() -> Self {
        let (width, height) = TabState::DEFAULT_VIEWPORT;
        Self {
            width,
            height,
            scroll_y: 0.0,
            scale: 1.0,
            fragment: None,
        }
    }
}

/// One painted viewport slice plus the facts the shell
/// needs around it (M3-53): the full page height, the
/// scroll offset actually painted (clamped), and the
/// layout tree (retained by the renderer so find can
/// scroll to a match without relayout bookkeeping).
pub struct RenderedFrame {
    /// The painted viewport-sized framebuffer.
    pub renderer: spiral_render::SoftwareRenderer,
    /// Full laid-out page height in logical pixels.
    pub page_height: f32,
    /// Scroll offset (logical pixels) painted.
    pub scroll_y: f32,
    /// Display-list op count behind the frame.
    pub op_count: usize,
    /// The layout tree the frame was painted from.
    pub layout: spiral_gyre::LayoutNode,
}

/// Render `dom` into one viewport slice (M3-53): layout
/// at the logical viewport size, paint only the rows
/// the scroll offset shows, rasterised at the display
/// scale. The frame is bounded by the protocol frame
/// limits however tall the page is (the painted height
/// never exceeds them, and the effective scale shrinks
/// to fit the byte cap).
pub fn render_dom_frame_view(
    dom: &spiral_dom::Dom,
    stylesheet: &spiral_fmt::Stylesheet,
    images: &RenderImages,
    view: &PageView,
) -> SliceResult<RenderedFrame> {
    render_dom_core_view(dom, stylesheet, images, view)
}

fn render_dom_core_view(
    dom: &spiral_dom::Dom,
    stylesheet: &spiral_fmt::Stylesheet,
    images: &RenderImages,
    view: &PageView,
) -> SliceResult<RenderedFrame> {
    let sane = |value: f32, fallback: f32| {
        if value.is_finite() && value > 0.0 {
            value
        } else {
            fallback
        }
    };
    let (default_w, default_h) = TabState::DEFAULT_VIEWPORT;
    let vw = sane(view.width, default_w);
    let vh = sane(view.height, default_h);
    let scale = sane(view.scale, 1.0);
    let engine = LayoutEngine::new(vw, vh);
    let layout = engine
        .layout_with_image_sizes(dom, stylesheet, &images.sizes)
        .map_err(SliceError::Layout)?;

    let page_height = layout_page_height(&layout);
    let desired = match &view.fragment {
        Some(fragment) => find_fragment_y(dom, &layout, fragment).unwrap_or(view.scroll_y),
        None => view.scroll_y,
    };
    let max_scroll = (page_height - vh).max(0.0);
    let scroll_y = if desired.is_finite() {
        desired.clamp(0.0, max_scroll)
    } else {
        0.0
    };

    let paint = PaintEngine::new();
    let list = paint
        .paint_with_images_and_forms(
            dom,
            &layout,
            stylesheet,
            &images.base_url,
            &images.store,
            &images.forms,
        )
        .map_err(SliceError::Paint)?;
    let op_count = list.ops.len();

    // Device-pixel frame size, bounded by the protocol
    // frame limits however large the viewport or scale
    // is asked for (M3-53 goal 5).
    let mut dev_w = ((vw * scale).round() as u32).clamp(1, spiral_core::MAX_FRAME_DIMENSION);
    let mut dev_h = ((vh * scale).round() as u32).clamp(1, spiral_core::MAX_FRAME_DIMENSION);
    let bytes = (dev_w as usize)
        .checked_mul(dev_h as usize)
        .and_then(|px| px.checked_mul(4))
        .unwrap_or(usize::MAX);
    if bytes > spiral_core::MAX_FRAME_RGBA_LEN {
        let shrink = (spiral_core::MAX_FRAME_RGBA_LEN as f64 / bytes as f64).sqrt();
        dev_w = (((dev_w as f64) * shrink) as u32).max(1);
        dev_h = (((dev_h as f64) * shrink) as u32).max(1);
    }
    let sx = dev_w as f32 / vw;
    let sy = dev_h as f32 / vh;

    // Paint the visible slice: one outer transform maps
    // page coordinates to device pixels at the scroll
    // offset. Skipped when it would be the identity, so
    // the default (slice/fixture) path stays pixel-equal
    // to a direct render.
    let list = if scroll_y == 0.0 && sx == 1.0 && sy == 1.0 {
        list
    } else {
        DisplayList {
            ops: vec![RenderOp::Transform {
                matrix: [sx, 0.0, 0.0, sy, 0.0, -sy * scroll_y],
                ops: list.ops,
            }],
        }
    };

    let bg = spiral_core::Color {
        r: 255,
        g: 255,
        b: 255,
        a: 1.0,
    };
    // Single-shot render: a fresh tile cache and a fully
    // dirty viewport. Every tile rasterises through the
    // same filtered-sublist path a retained frame reuses.
    let mut cache = TileCache::new(TileCache::DEFAULT_TILE_SIZE, TileCache::DEFAULT_CAPACITY)
        .map_err(SliceError::Renderer)?;
    let mut dirty = DirtyRegion::new();
    dirty.mark(PaintRect::new(0.0, 0.0, dev_w as f32, dev_h as f32));
    let renderer = cache
        .render(&list, dev_w, dev_h, [bg.r, bg.g, bg.b, 255], &dirty)
        .map_err(SliceError::Renderer)?;
    Ok(RenderedFrame {
        renderer,
        page_height,
        scroll_y,
        op_count,
        layout,
    })
}

/// The bottom edge of the laid-out page in logical
/// pixels: the lowest box bottom over the whole tree.
#[must_use]
pub fn layout_page_height(root: &spiral_gyre::LayoutNode) -> f32 {
    fn bottom(node: &spiral_gyre::LayoutNode) -> f32 {
        let model = &node.box_model;
        let own = model.content.y
            + model.content.height
            + model.padding.bottom
            + model.border.bottom
            + model.margin.bottom;
        node.children.iter().map(bottom).fold(own, f32::max)
    }
    bottom(root).max(0.0)
}

/// The layout `y` of `node_id`'s content box top, if the
/// node was laid out.
#[must_use]
pub fn layout_node_y(root: &spiral_gyre::LayoutNode, node_id: spiral_dom::NodeId) -> Option<f32> {
    if root.node_id == node_id {
        return Some(root.box_model.content.y);
    }
    root.children
        .iter()
        .find_map(|child| layout_node_y(child, node_id))
}

/// The scroll offset putting the `#fragment` target's
/// top at the viewport top: the element with a matching
/// `id` (else an `<a name>`), at its border-box top.
fn find_fragment_y(
    dom: &spiral_dom::Dom,
    layout: &spiral_gyre::LayoutNode,
    fragment: &str,
) -> Option<f32> {
    if fragment.is_empty() {
        return None;
    }
    let mut by_name = None;
    for (id, _depth) in dom.descendants(dom.root) {
        if dom.get_attribute(id, "id") == Some(fragment) {
            return layout_node_y(layout, id);
        }
        if by_name.is_none() && dom.get_attribute(id, "name") == Some(fragment) {
            by_name = Some(id);
        }
    }
    by_name.and_then(|id| layout_node_y(layout, id))
}

/// Parse and render `html` and PNG-encode the framebuffer. The
/// fetch-free core for headless callers; see [`render_html_frame`].
pub fn render_html(html: &str, url: &str) -> SliceResult<SliceOutput> {
    let (renderer, op_count) = render_html_core(html, url)?;
    let png = encode_png(&renderer).map_err(SliceError::Png)?;
    Ok(SliceOutput {
        op_count,
        png,
        status: 200,
    })
}

/// Render `url` and write the PNG to `path`, creating parent
/// directories as needed. Returns the path written.
pub async fn fetch_render_and_write(url: &str, path: impl AsRef<Path>) -> SliceResult<PathBuf> {
    let output = fetch_and_render(url).await?;
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(SliceError::Io)?;
        }
    }
    std::fs::write(path, &output.png).map_err(SliceError::Io)?;
    info!(
        "slice rendered {url} -> {} ({} bytes, {} ops)",
        path.display(),
        output.png.len(),
        output.op_count
    );
    Ok(path.to_path_buf())
}

/// Default config helper for the slice binary/tests.
#[must_use]
pub fn slice_config() -> BrowserConfig {
    BrowserConfig::default()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn styled_background_reaches_the_pixels() {
        // End-to-end style glue: an author background on
        // <body> must survive parse → layout → paint →
        // tile render into the PNG pixels.
        let output = render_html(
            "<body style=\"background-color: #ff0000\"><p>Hi</p></body>",
            "http://fixture/",
        )
        .expect("render styled page");
        let decoded = spiral_imagedecoder::ImageDecoder::new()
            .decode(&output.png)
            .expect("PNG decodes");
        let has_red = decoded
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[0] == 255 && px[1] == 0 && px[2] == 0);
        assert!(has_red, "expected red background pixels in the render");
    }

    #[test]
    fn slice_config_defaults() {
        let cfg = slice_config();
        assert_eq!(cfg.homepage, "about:blank");
    }

    #[test]
    fn decoded_byte_cap_refuses_further_images() {
        fn image(bytes: usize) -> spiral_paint::PaintImage {
            spiral_paint::PaintImage {
                width: 1,
                height: 1,
                rgba: std::sync::Arc::from(vec![0u8; bytes]),
            }
        }
        let mut images = RenderImages {
            decoded_cap: 10,
            ..Default::default()
        };
        assert!(images.insert_image("http://x/a.png".to_string(), String::new(), image(8)));
        assert_eq!(images.decoded_bytes(), 8);
        // A second distinct image crosses the cap: refused
        // and not retained.
        assert!(!images.insert_image("http://x/b.png".to_string(), String::new(), image(8)));
        assert_eq!(images.store.len(), 1);
        assert_eq!(images.decoded_bytes(), 8);
        // Replacing a stored key charges only the growth.
        assert!(images.insert_image("http://x/a.png".to_string(), String::new(), image(10)));
        assert_eq!(images.decoded_bytes(), 10);
    }

    /// One-shot loopback server for the web-font fetch
    /// tests (M3-69): answers every connection with the
    /// same status/headers/body. Returns its port.
    fn serve_font_once(status: &str, headers: &str, body: &[u8]) -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let head = format!(
            "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        let body = body.to_vec();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        port
    }

    fn font_client() -> Client<DnsResolver> {
        let mut resolver = DnsResolver::new();
        resolver.init().expect("resolver");
        Client::new(resolver)
    }

    #[tokio::test]
    async fn a_web_font_loads_through_the_budget() {
        let bytes = spiral_gyre::TextFont::default().face_bytes();
        let port = serve_font_once("200 OK", "content-type: font/ttf\r\n", bytes);
        let mut budget = WebFontFetchBudget::from_limits(SubresourceLimits::default());
        let loaded = fetch_web_font(
            &font_client(),
            &mut budget,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await
        .expect("font loads");
        assert_eq!(loaded.as_slice(), bytes);
    }

    #[tokio::test]
    async fn font_fetch_refusals_name_their_budget() {
        let bytes = spiral_gyre::TextFont::default().face_bytes();
        // Per-fetch byte cap.
        let port = serve_font_once("200 OK", "content-type: font/ttf\r\n", bytes);
        let limits = SubresourceLimits {
            max_bytes_per_fetch: 16,
            ..SubresourceLimits::default()
        };
        let mut budget = WebFontFetchBudget::from_limits(limits);
        let refused = fetch_web_font(
            &font_client(),
            &mut budget,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(refused, Err(WebFontFetchRefusal::PerFetchByteLimit(16))),
            "got {refused:?}"
        );
        // Fetch-count cap.
        let mut budget = WebFontFetchBudget::from_limits(SubresourceLimits {
            max_fetches: 0,
            ..SubresourceLimits::default()
        });
        let refused = fetch_web_font(
            &font_client(),
            &mut budget,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(refused, Err(WebFontFetchRefusal::FetchCountLimit(0))),
            "got {refused:?}"
        );
        // Zero time budget refuses before any fetch.
        let mut budget = WebFontFetchBudget::from_limits(SubresourceLimits {
            time_budget: Duration::ZERO,
            ..SubresourceLimits::default()
        });
        let refused = fetch_web_font(
            &font_client(),
            &mut budget,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(refused, Err(WebFontFetchRefusal::TimeLimit)),
            "got {refused:?}"
        );
    }

    #[tokio::test]
    async fn nosniff_and_invalid_bytes_refuse_fonts() {
        let bytes = spiral_gyre::TextFont::default().face_bytes();
        let port = serve_font_once(
            "200 OK",
            "content-type: text/html\r\nx-content-type-options: nosniff\r\n",
            bytes,
        );
        let mut budget = WebFontFetchBudget::from_limits(SubresourceLimits::default());
        let refused = fetch_web_font(
            &font_client(),
            &mut budget,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(refused, Err(WebFontFetchRefusal::Nosniff)),
            "got {refused:?}"
        );
        let port = serve_font_once("200 OK", "content-type: font/ttf\r\n", b"not a font");
        let mut budget = WebFontFetchBudget::from_limits(SubresourceLimits::default());
        let refused = fetch_web_font(
            &font_client(),
            &mut budget,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(refused, Err(WebFontFetchRefusal::InvalidFont)),
            "got {refused:?}: non-sfnt payloads refuse by name"
        );
    }

    /// Test-only standard base64 encoder (the decoder's
    /// mirror for fixtures; RFC 4648 alphabet with padding).
    fn base64_encode_for_test(data: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            out.push(ALPHABET[(b[0] >> 2) as usize] as char);
            out.push(ALPHABET[(((b[0] & 0x3) << 4) | (b[1] >> 4)) as usize] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[(((b[1] & 0xF) << 2) | (b[2] >> 6)) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[(b[2] & 0x3F) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    #[test]
    fn data_url_fonts_decode_under_the_same_budget() {
        let bytes = spiral_gyre::TextFont::default().face_bytes();
        // RFC 4648 vectors pin the decoder independently
        // of the encoder used to build the fixture below.
        assert_eq!(base64_decode_forgiving(""), Some(Vec::new()));
        assert_eq!(base64_decode_forgiving("Zg=="), Some(b"f".to_vec()));
        assert_eq!(base64_decode_forgiving("Zm8="), Some(b"fo".to_vec()));
        assert_eq!(base64_decode_forgiving("Zm9v"), Some(b"foo".to_vec()));
        assert_eq!(base64_decode_forgiving("Zm9vYg=="), Some(b"foob".to_vec()));
        assert_eq!(
            base64_decode_forgiving(" Zm9v\nYmFy "),
            Some(b"foobar".to_vec()),
            "whitespace is forgiven"
        );
        assert_eq!(base64_decode_forgiving("Z"), None, "length 1 mod 4 refuses");
        assert_eq!(base64_decode_forgiving("Zm9v!"), None);
        assert_eq!(
            base64_decode_forgiving("Zg==Zg=="),
            None,
            "interior padding refuses"
        );

        let encoded = base64_encode_for_test(bytes);
        let mut budget = WebFontFetchBudget::from_limits(SubresourceLimits::default());
        let decoded = decode_data_font(&mut budget, &format!("data:font/ttf;base64,{encoded}"))
            .expect("inline font decodes");
        assert_eq!(decoded.as_slice(), bytes);

        // The per-fetch cap refuses an oversized inline
        // font by the same name as a fetched one.
        let mut budget = WebFontFetchBudget::from_limits(SubresourceLimits {
            max_bytes_per_fetch: 16,
            ..SubresourceLimits::default()
        });
        let refused = decode_data_font(&mut budget, &format!("data:font/ttf;base64,{encoded}"));
        assert!(
            matches!(refused, Err(WebFontFetchRefusal::PerFetchByteLimit(16))),
            "got {refused:?}"
        );
        // Malformed payloads refuse by name, never decode
        // to something the registry would then accept.
        let mut budget = WebFontFetchBudget::from_limits(SubresourceLimits::default());
        assert!(matches!(
            decode_data_font(&mut budget, "data:font/ttf;base64,%%%"),
            Err(WebFontFetchRefusal::InvalidDataUrl)
        ));
        assert!(matches!(
            decode_data_font(&mut budget, "data:font/ttf;base64"),
            Err(WebFontFetchRefusal::InvalidDataUrl)
        ));
        // Percent-encoded non-font bytes decode, then the
        // sfnt check refuses them.
        assert!(matches!(
            decode_data_font(&mut budget, "data:font/ttf,not%20a%20font"),
            Err(WebFontFetchRefusal::InvalidFont)
        ));
        assert!(matches!(
            decode_data_font(&mut budget, "data:font/ttf,bad%zz"),
            Err(WebFontFetchRefusal::InvalidDataUrl)
        ));
    }
}
