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

use log::info;
use thiserror::Error;

use spiral_core::{BrowserConfig, Resolver, Url};
use spiral_gyre::LayoutEngine;
use spiral_net::DnsResolver;
use spiral_network::document_type::{disposition, document_type, DocumentType, SNIFF_LEN};
use spiral_network::policy::{CspFetchKind, ResponseSecurityHeaders};
use spiral_network::{document_security_context, Client, StreamingResponse};
use spiral_paint::{DirtyRegion, DisplayList, ImageStore, PaintEngine, PaintRect, RenderOp};
use spiral_render::{encode_png, TileCache};

use crate::subresource::{SubresourceLoader, SubresourceRefusal};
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

    let mut response = client
        .get_streaming(url)
        .await
        .map_err(SliceError::Network)?;
    let status = response.status();
    if !(200..300).contains(&status) {
        return Err(SliceError::BadStatus(status, url.to_string()));
    }
    let final_url = response.final_url().to_string();
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();

    let document = read_document(&mut response)
        .await
        .map_err(|err| match err {
            DocumentError::Network(err) => SliceError::Network(err),
            DocumentError::Parse(detail) => SliceError::Parse(detail),
            DocumentError::Empty(status) => SliceError::BadStatus(status, url.to_string()),
            DocumentError::File { .. } => SliceError::NotAPage(url.to_string()),
        })?;
    let dom = document.dom;
    let document_url = Url::parse(if final_url.is_empty() {
        url
    } else {
        &final_url
    })
    .map_err(|err| SliceError::Parse(err.to_string()))?;
    let bundle = ResponseSecurityHeaders::collect(&headers);
    let meta = spiral_fmt::extract_meta_policies(&dom);
    let context = document_security_context(
        &document_url,
        &bundle,
        &meta.csp_policies,
        meta.referrer_policy.as_deref(),
    );
    let headers = context.document_headers.clone();
    client.set_security_context(Some(context));
    let inline_styles_allowed = inline_style_attributes_allowed(Some(&headers));

    let mut loader = SubresourceLoader::default();
    let mut font_faces = Vec::new();
    let stylesheet = collect_page_stylesheet(
        &dom,
        &document_url,
        &client,
        &mut loader,
        Some(&headers),
        &mut font_faces,
    )
    .await;
    let images = load_page_images_from_dom(
        &client,
        &mut loader,
        &dom,
        &document_url,
        &stylesheet,
        inline_styles_allowed,
    )
    .await;
    let (renderer, op_count) = render_dom_core(&dom, &stylesheet, &images)?;
    Ok(SliceOutput {
        png: encode_png(&renderer).map_err(SliceError::Png)?,
        status,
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
/// [`render_html_frame`]. The page's inline `<style>` blocks
/// are collected and applied as the renderer does (M3-64).
pub fn render_dom_frame(dom: &spiral_dom::Dom) -> SliceResult<spiral_render::SoftwareRenderer> {
    let stylesheet = collect_inline_page_stylesheet(dom, None, None);
    render_dom_frame_with_images(dom, &stylesheet, &RenderImages::default())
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
    /// Whether the document policy allows inline `style`
    /// attributes (M3-64): false suppresses the inline-style
    /// tranche for this render without mutating the DOM.
    pub inline_styles_allowed: bool,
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
            inline_styles_allowed: true,
        }
    }
}

impl RenderImages {
    /// Render-images state for one document (M3-64): the
    /// document URL relative references resolve against and
    /// whether the document policy allows inline style
    /// attributes.
    #[must_use]
    pub fn for_document(base_url: &str, inline_styles_allowed: bool) -> Self {
        Self {
            base_url: base_url.to_string(),
            inline_styles_allowed,
            ..Self::default()
        }
    }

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

/// Why a web-font candidate was refused (M3-69, ADR 0054).
/// Every variant is a skip-this-candidate outcome: the
/// renderer tries the next `src` candidate, then the
/// bundled faces. Fetch-side refusals are the shared
/// subresource loader's (one whole-page budget for
/// stylesheets, images and fonts alike); the two
/// variants below name judgements only the font path
/// makes.
#[derive(Debug, Error)]
pub enum WebFontRefusal {
    /// The shared loader refused the fetch (count, byte
    /// and time caps, status, `nosniff`, integrity, or a
    /// policy refusal inside the client).
    #[error(transparent)]
    Loader(#[from] SubresourceRefusal),
    /// The bytes do not parse as an sfnt font (WOFF and
    /// WOFF2 payloads land here until M3-128).
    #[error("web font bytes do not parse as a font")]
    InvalidFont,
    /// A `data:` URL whose header or payload is malformed
    /// (not base64 where declared, bad percent escapes).
    #[error("web font data URL is malformed")]
    InvalidDataUrl,
}

/// Fetch one web font through the shared subresource
/// `loader` (M3-69, ADR 0054): CSP fetch kind `Font`
/// (`font-src` chain) per hop, mixed content and the rest
/// of the document policy inside the client's fetch, then
/// the loader's status/`nosniff`/SRI judgements and its
/// count/byte/time accounting — the same whole-page budget
/// stylesheets and images spend from — and finally an
/// sfnt parse check here. `client` carries the document
/// `SecurityContext` as the renderer installs per
/// navigation. `integrity` is the referring declaration's
/// integrity value, if any (`@font-face` declares none
/// today; the parameter keeps the judgement where a
/// future descriptor needs it).
pub async fn fetch_web_font<R: Resolver>(
    client: &Client<R>,
    loader: &mut SubresourceLoader,
    url: &str,
    integrity: Option<&str>,
) -> Result<Vec<u8>, WebFontRefusal> {
    let loaded = loader.fetch_font(client, url, integrity).await?;
    if !spiral_gyre::fonts::is_valid_font_bytes(&loaded.body) {
        return Err(WebFontRefusal::InvalidFont);
    }
    Ok(loaded.body)
}

/// Decode one `data:` URL web font (M3-69, ADR 0054)
/// under the shared loader's budget: after decoding, the
/// byte length is charged through
/// [`SubresourceLoader::charge_data_font`](crate::subresource::SubresourceLoader::charge_data_font),
/// whose count, time and byte gates are the same ones a
/// fetched font spends, so an inline font cannot spend
/// more page resources than a fetched one. A malformed
/// payload refuses before any charge. The caller judges
/// the document CSP (`font-src` verdict for the `data:`
/// URL) before calling, as the client's per-hop judgement
/// does for network URLs. A `;base64` payload decodes
/// forgivingly (whitespace removed, missing padding
/// supplied); any other payload is percent-decoded.
pub fn decode_data_font(
    loader: &mut SubresourceLoader,
    reference: &str,
) -> Result<Vec<u8>, WebFontRefusal> {
    let trimmed = reference.trim();
    let Some(rest) = trimmed
        .get(..5)
        .filter(|prefix| prefix.eq_ignore_ascii_case("data:"))
        .map(|_| &trimmed[5..])
    else {
        return Err(WebFontRefusal::InvalidDataUrl);
    };
    let Some((header, payload)) = rest.split_once(',') else {
        return Err(WebFontRefusal::InvalidDataUrl);
    };
    let is_base64 = header
        .split(';')
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));
    let decoded = if is_base64 {
        base64_decode_forgiving(payload)
    } else {
        percent_decode(payload)
    }
    .ok_or(WebFontRefusal::InvalidDataUrl)?;
    loader.charge_data_font(decoded.len())?;
    if !spiral_gyre::fonts::is_valid_font_bytes(&decoded) {
        return Err(WebFontRefusal::InvalidFont);
    }
    Ok(decoded)
}

/// Forgiving base64 decode (the WHATWG `atob` shape):
/// ASCII whitespace is removed, trailing padding may be
/// missing, and anything else malformed is `None`. A small
/// decoder lives here because `spiral-browser` has no
/// base64 dependency of its own; it is a codec, not a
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
    url: &str,
) -> SliceResult<(spiral_render::SoftwareRenderer, usize)> {
    let dom = spiral_fmt::parse_html(html)
        .map_err(|e| SliceError::Parse(format!("HTML parse failed for {html:?}: {e}")))?;
    let base = Url::parse(url).ok();
    let stylesheet = collect_inline_page_stylesheet(&dom, base.as_ref(), None);
    render_dom_core(&dom, &stylesheet, &RenderImages::default())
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
    let filtered_dom;
    let style_dom = if images.inline_styles_allowed {
        dom
    } else {
        filtered_dom = spiral_gyre::without_inline_style_attributes(dom);
        &filtered_dom
    };
    let engine = LayoutEngine::new(vw, vh);
    let layout = engine
        .layout_with_image_sizes(style_dom, stylesheet, &images.sizes)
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
            style_dom,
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

/// Whether the document policy allows inline `style` attributes
/// (M3-64): the `style-src-attr` → `style-src` → `default-src`
/// chain through the `StyleAttr` inline verdict. No document
/// headers (a trusted browser-process surface) means allowed.
#[must_use]
pub fn inline_style_attributes_allowed(headers: Option<&ResponseSecurityHeaders>) -> bool {
    headers.is_none_or(|headers| {
        headers
            .csp_allows_inline(CspFetchKind::StyleAttr, b"", None)
            .is_allowed()
    })
}

/// Raw text of an element's text children, untrimmed (shared by
/// the page script and page style collectors).
pub fn collect_element_text(dom: &spiral_dom::Dom, id: spiral_dom::NodeId, out: &mut String) {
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

/// One author stylesheet source queued for the cascade, in
/// document order (M3-50, M3-51, shared by every render path
/// since M3-64): an inline `<style>` block (raw text and
/// `nonce`; the document CSP inline verdict is taken when the
/// sheet is assembled) or an external `<link rel="stylesheet">`
/// (resolved URL and `integrity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StylesheetItem {
    /// An inline `<style>` block.
    Inline {
        /// Raw CSS text of the block.
        text: String,
        /// The block's `nonce` attribute, if any.
        nonce: Option<String>,
    },
    /// A `<link rel="stylesheet">` reference.
    Linked {
        /// Resolved absolute URL of the linked sheet.
        url: String,
        /// The link's `integrity` attribute, if any.
        integrity: Option<String>,
    },
}

/// Queue the document's `<style>` elements and stylesheet links
/// in document order (M3-50; links since M3-51; shared by every
/// render path since M3-64). Only CSS applies: a present `type`
/// other than `text/css` is skipped, and a `media` attribute Gyre
/// has no context to evaluate (anything beyond a bare
/// `all`/`screen` token) does not apply. A link applies only
/// when its `rel` token list contains `stylesheet`, it is not
/// `disabled`, and its `href` resolves against `base`.
#[must_use]
pub fn collect_stylesheet_items(dom: &spiral_dom::Dom, base: Option<&Url>) -> Vec<StylesheetItem> {
    let mut items = Vec::new();
    collect_stylesheet_items_into(dom, dom.root, base, &mut items);
    items
}

fn collect_stylesheet_items_into(
    dom: &spiral_dom::Dom,
    id: spiral_dom::NodeId,
    base: Option<&Url>,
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
                match base {
                    Some(base) => {
                        let href = href.unwrap_or_default();
                        match Url::parse_with_base(href, base) {
                            Ok(resolved) => out.push(StylesheetItem::Linked {
                                url: resolved.as_str().to_string(),
                                integrity: dom
                                    .get_attribute(child, "integrity")
                                    .map(str::to_string),
                            }),
                            Err(err) => {
                                eprintln!(
                                    "spiral-browser: unresolvable stylesheet href {href:?}: {err}"
                                );
                            }
                        }
                    }
                    None => {
                        eprintln!(
                            "spiral-browser: stylesheet link skipped: no base URL to resolve against"
                        );
                    }
                }
            }
        }
        collect_stylesheet_items_into(dom, child, base, out);
    }
}

fn css_type_applies(dom: &spiral_dom::Dom, id: spiral_dom::NodeId) -> bool {
    let ty = dom
        .get_attribute(id, "type")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    ty.is_empty() || ty == "text/css"
}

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

struct SheetFrame {
    chunks: std::collections::VecDeque<String>,
    base: Url,
    depth: usize,
    seen_non_import: bool,
}

fn sheet_frame(text: &str, base: Url, depth: usize) -> SheetFrame {
    SheetFrame {
        chunks: split_css_rules(text).into(),
        base,
        depth,
        seen_non_import: false,
    }
}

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

fn decode_loaded_stylesheet(loaded: &crate::subresource::LoadedSubresource) -> String {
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

async fn drain_sheet_frames<R: Resolver>(
    stack: &mut Vec<SheetFrame>,
    loader: &mut SubresourceLoader,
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
                eprintln!("spiral-browser: @import after other rules ignored: {chunk:?}");
                continue;
            }
            if raw_url.is_empty() {
                eprintln!("spiral-browser: @import with an empty URL ignored");
                continue;
            }
            if !style_media_applies(Some(&media)) {
                continue;
            }
            if depth + 1 > loader.limits().max_import_depth {
                eprintln!(
                    "spiral-browser: @import {raw_url:?} exceeds the import depth limit; skipped"
                );
                continue;
            }
            let resolved = match Url::parse_with_base(&raw_url, &base) {
                Ok(resolved) => resolved,
                Err(err) => {
                    eprintln!("spiral-browser: unresolvable @import {raw_url:?}: {err}");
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
                    eprintln!("spiral-browser: @import {resolved} skipped: {refusal}");
                }
            }
            continue;
        }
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
                    eprintln!("spiral-browser: @font-face rule skipped, not parseable");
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
                eprintln!("spiral-browser: style rule skipped, not parseable: {err}");
            }
        }
    }
}

fn inline_block_allowed(
    headers: Option<&ResponseSecurityHeaders>,
    text: &str,
    nonce: Option<&str>,
) -> bool {
    let Some(headers) = headers else {
        return true;
    };
    let verdict = headers.csp_allows_inline(CspFetchKind::StyleElem, text.as_bytes(), nonce);
    if verdict.is_allowed() {
        return true;
    }
    eprintln!("spiral-browser: style block blocked by CSP ({verdict:?})");
    false
}

fn append_inline_rules(sheet: &mut spiral_fmt::Stylesheet, text: &str, base: Option<&Url>) {
    for chunk in split_css_rules(text) {
        let trimmed = chunk.trim();
        if trimmed.is_empty() {
            continue;
        }
        if strip_leading_css_comments(trimmed)
            .to_ascii_lowercase()
            .starts_with("@charset")
        {
            continue;
        }
        let stripped = strip_leading_css_comments(trimmed);
        let is_font_face = stripped
            .get(..10)
            .is_some_and(|head| head.eq_ignore_ascii_case("@font-face"))
            && stripped
                .get(10..)
                .is_some_and(|after| after.starts_with(|c: char| c.is_whitespace() || c == '{'));
        if is_font_face {
            continue;
        }
        match spiral_fmt::parse_css(trimmed) {
            Ok(mut parsed) => {
                if let Some(base) = base {
                    absolutise_background_urls(&mut parsed.rules, base);
                }
                sheet.rules.extend(parsed.rules);
            }
            Err(err) => {
                eprintln!("spiral-browser: style rule skipped, not parseable: {err}");
            }
        }
    }
}

/// Collect the page's inline `<style>` blocks into an author
/// stylesheet without network access (M3-64): the path for
/// fetch-free renders and synchronous callers. `<link>` sheets
/// are skipped because there is no loader here; the renderer,
/// PNG slice and trusted refresh use [`collect_page_stylesheet`].
#[must_use]
pub fn collect_inline_page_stylesheet(
    dom: &spiral_dom::Dom,
    base: Option<&Url>,
    headers: Option<&ResponseSecurityHeaders>,
) -> spiral_fmt::Stylesheet {
    let mut sheet = spiral_fmt::Stylesheet::default();
    for item in collect_stylesheet_items(dom, base) {
        if let StylesheetItem::Inline { text, nonce } = item {
            if inline_block_allowed(headers, &text, nonce.as_deref()) {
                append_inline_rules(&mut sheet, &text, base);
            }
        }
    }
    sheet
}

/// Collect the page's author stylesheet (M3-50, M3-51, shared
/// with every render path since M3-64): every `<style>` block
/// and linked sheet in document order, resolving `@import`s,
/// absolutising sheet-relative background URLs, and collecting
/// `@font-face` descriptor sources into `font_faces`. Inline
/// blocks are judged by `headers` under the `style-src-elem`
/// chain when a document policy is supplied; linked sheets and
/// imports are judged per hop inside `client` by the installed
/// document `SecurityContext`, and every fetch spends from the
/// shared `loader` budget. Rules are parsed one at a time so a
/// construct the parser rejects is skipped alone.
pub async fn collect_page_stylesheet<R: Resolver>(
    dom: &spiral_dom::Dom,
    document: &Url,
    client: &Client<R>,
    loader: &mut SubresourceLoader,
    headers: Option<&ResponseSecurityHeaders>,
    font_faces: &mut Vec<(spiral_gyre::fonts::FontFaceSource, Url)>,
) -> spiral_fmt::Stylesheet {
    let mut sheet = spiral_fmt::Stylesheet::default();
    for item in collect_stylesheet_items(dom, Some(document)) {
        let mut stack: Vec<SheetFrame> = Vec::new();
        match item {
            StylesheetItem::Inline { text, nonce } => {
                if !inline_block_allowed(headers, &text, nonce.as_deref()) {
                    continue;
                }
                stack.push(sheet_frame(&text, document.clone(), 0));
            }
            StylesheetItem::Linked { url, integrity } => {
                match loader
                    .fetch_stylesheet(client, &url, integrity.as_deref())
                    .await
                {
                    Ok(loaded) => {
                        let text = decode_loaded_stylesheet(&loaded);
                        let base =
                            Url::parse(&loaded.final_url).unwrap_or_else(|_| document.clone());
                        stack.push(sheet_frame(&text, base, 0));
                    }
                    Err(refusal) => {
                        eprintln!("spiral-browser: stylesheet {url} skipped: {refusal}");
                        continue;
                    }
                }
            }
        }
        drain_sheet_frames(&mut stack, loader, client, &mut sheet, font_faces).await;
    }
    sheet
}

/// Fetch and decode one page image through the shared resource
/// loader and `spiral-imagedecoder` (M3-52, M3-64): the single
/// fetch/decode step shared by the renderer and the browser
/// paths, so CSP `img-src`, SRI, content type, limits and the
/// decoder's dimension gates all apply identically. Failures are
/// returned as their display text for the caller to log; the
/// image is skipped and rendering carries on.
///
/// # Errors
///
/// The loader's refusal or the decoder's error, as text.
pub async fn load_decoded_image<R: Resolver>(
    client: &Client<R>,
    loader: &mut SubresourceLoader,
    url: &str,
    integrity: Option<&str>,
) -> Result<spiral_paint::PaintImage, String> {
    let loaded = loader
        .fetch_image(client, url, integrity)
        .await
        .map_err(|refusal| refusal.to_string())?;
    let image = spiral_imagedecoder::ImageDecoder::new()
        .decode(&loaded.body)
        .map_err(|err| err.to_string())?;
    Ok(spiral_paint::PaintImage {
        width: image.width,
        height: image.height,
        rgba: std::sync::Arc::from(image.data),
    })
}

struct ImageRef {
    node: Option<spiral_dom::NodeId>,
    url: String,
    integrity: Option<String>,
}

fn collect_slice_image_refs(
    dom: &spiral_dom::Dom,
    document: &Url,
    stylesheet: &spiral_fmt::Stylesheet,
) -> Vec<ImageRef> {
    let mut refs = Vec::new();
    let mut stack = vec![(dom.root, false)];
    while let Some((id, hidden)) = stack.pop() {
        let mut child_hidden = hidden;
        if let Some(tag) = dom.get_tag(id) {
            if tag.eq_ignore_ascii_case("img") {
                let src = dom
                    .get_attribute(id, "src")
                    .map(str::trim)
                    .filter(|src| !src.is_empty());
                if let Some(src) = src {
                    match Url::parse_with_base(src, document) {
                        Ok(resolved) => refs.push(ImageRef {
                            node: Some(id),
                            url: resolved.as_str().to_string(),
                            integrity: dom.get_attribute(id, "integrity").map(str::to_string),
                        }),
                        Err(err) => {
                            eprintln!("spiral-browser: unresolvable img src {src:?}: {err}");
                        }
                    }
                }
            }
            if !hidden {
                let style = spiral_gyre::ResolvedStyle::resolve(dom, id, stylesheet);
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
                        Ok(resolved) => refs.push(ImageRef {
                            node: None,
                            url: resolved.as_str().to_string(),
                            integrity: None,
                        }),
                        Err(err) => {
                            eprintln!(
                                "spiral-browser: unresolvable background-image {raw:?}: {err}"
                            );
                        }
                    }
                }
            }
        }
        for child in dom.get_children(id).unwrap_or_default().into_iter().rev() {
            stack.push((child, child_hidden));
        }
    }
    refs
}

/// Collect, fetch and decode the page's `<img>` and CSS
/// `background-image` resources for a render pass (M3-52, shared
/// by the slice and trusted refresh since M3-64). Each distinct
/// `(URL, integrity)` fetches once through the shared loader and
/// decoder; failures log and skip. When the document policy
/// refuses inline style attributes, background resolution uses
/// the filtered DOM view so a blocked `style="background-image:…"`
/// cannot fetch.
pub async fn load_page_images_from_dom<R: Resolver>(
    client: &Client<R>,
    loader: &mut SubresourceLoader,
    dom: &spiral_dom::Dom,
    document: &Url,
    stylesheet: &spiral_fmt::Stylesheet,
    inline_styles_allowed: bool,
) -> RenderImages {
    let mut images = RenderImages::for_document(&document.as_str(), inline_styles_allowed);
    let filtered;
    let style_dom = if inline_styles_allowed {
        dom
    } else {
        filtered = spiral_gyre::without_inline_style_attributes(dom);
        &filtered
    };
    let references = collect_slice_image_refs(style_dom, document, stylesheet);
    let mut decoded: HashMap<(String, String), Option<spiral_paint::PaintImage>> = HashMap::new();
    for reference in references {
        let url = reference.url.clone();
        let cache_key = (url.clone(), reference.integrity.clone().unwrap_or_default());
        if !decoded.contains_key(&cache_key) {
            match load_decoded_image(client, loader, &url, reference.integrity.as_deref()).await {
                Ok(image) => {
                    if images.insert_image(url.clone(), cache_key.1.clone(), image.clone()) {
                        decoded.insert(cache_key.clone(), Some(image));
                    } else {
                        eprintln!("spiral-browser: image {url} skipped: decoded byte cap reached");
                        decoded.insert(cache_key.clone(), None);
                    }
                }
                Err(detail) => {
                    eprintln!("spiral-browser: image {url} skipped: {detail}");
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::subresource::SubresourceLimits;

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
    fn inline_style_verdict_follows_the_style_src_attr_chain() {
        let bundle = |policy: &str| {
            ResponseSecurityHeaders::collect(&[(
                "content-security-policy".to_string(),
                policy.to_string(),
            )])
        };
        assert!(inline_style_attributes_allowed(None));
        assert!(inline_style_attributes_allowed(Some(
            &ResponseSecurityHeaders::default()
        )));
        assert!(
            !inline_style_attributes_allowed(Some(&bundle("style-src 'none'"))),
            "style-src is the fallback for style-src-attr"
        );
        assert!(
            inline_style_attributes_allowed(Some(&bundle(
                "style-src 'none'; style-src-attr 'unsafe-inline'"
            ))),
            "style-src-attr wins over style-src"
        );
        assert!(
            !inline_style_attributes_allowed(Some(&bundle(
                "style-src 'unsafe-inline'; style-src-attr 'none'"
            ))),
            "a refusing style-src-attr blocks the attribute"
        );
        assert!(
            !inline_style_attributes_allowed(Some(&bundle("default-src 'none'"))),
            "default-src is the last fallback"
        );
        assert!(
            !inline_style_attributes_allowed(Some(&bundle("style-src 'nonce-xyz'"))),
            "a nonce-only style-src does not authorise style attributes"
        );
        assert!(
            inline_style_attributes_allowed(Some(&bundle("style-src-elem 'none'"))),
            "style-src-elem does not govern style attributes"
        );
    }

    #[test]
    fn stylesheet_item_collection_agrees_on_order_type_and_media() {
        let html = "<html><head>\
            <style media=\"screen\">a{color:red}</style>\
            <style media=\"print\">b{color:red}</style>\
            <style type=\"text/plain\">c{color:red}</style>\
            <link rel=\"alternate stylesheet\" href=\"/alt.css\">\
            <link rel=\"stylesheet\" href=\"/site.css\" integrity=\"sha256-x\">\
            <style>d{color:red}</style></head><body></body></html>";
        let dom = spiral_fmt::parse_html(html).expect("parse");
        let base = Url::parse("http://fixture.example/page").expect("base");
        let items = collect_stylesheet_items(&dom, Some(&base));
        assert_eq!(
            items,
            vec![
                StylesheetItem::Inline {
                    text: "a{color:red}".to_string(),
                    nonce: None,
                },
                StylesheetItem::Linked {
                    url: "http://fixture.example/site.css".to_string(),
                    integrity: Some("sha256-x".to_string()),
                },
                StylesheetItem::Inline {
                    text: "d{color:red}".to_string(),
                    nonce: None,
                },
            ]
        );
        let no_base = collect_stylesheet_items(&dom, None);
        assert!(
            no_base
                .iter()
                .all(|item| matches!(item, StylesheetItem::Inline { .. })),
            "without a base URL links are skipped, not guessed"
        );
    }

    #[test]
    fn inline_page_stylesheet_skips_unparseable_rules_alone() {
        let html = "<html><head><style>\
            @font-face { font-family: X; src: url(x.woff2); } \
            body { background-color: #ff0000; } \
            @keyframes fade { 0% { opacity: 0; } }</style></head>\
            <body></body></html>";
        let dom = spiral_fmt::parse_html(html).expect("parse");
        let base = Url::parse("http://fixture.example/").expect("base");
        let sheet = collect_inline_page_stylesheet(&dom, Some(&base), None);
        assert_eq!(sheet.rules.len(), 1, "the supported rule survives alone");
        let body = dom
            .descendants_by_tag(dom.root, "body")
            .into_iter()
            .next()
            .expect("body");
        let style = spiral_gyre::ResolvedStyle::resolve(&dom, body, &sheet);
        assert!(
            style.background_color.is_some(),
            "the surviving rule reaches the cascade"
        );
    }

    #[test]
    fn render_images_for_document_carries_base_and_inline_policy() {
        let images = RenderImages::for_document("http://example.test/a/", false);
        assert_eq!(images.base_url, "http://example.test/a/");
        assert!(!images.inline_styles_allowed);
        assert!(images.store.is_empty());
        assert!(images.sizes.is_empty());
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
    async fn a_web_font_loads_through_the_loader() {
        let bytes = spiral_gyre::TextFont::default().face_bytes();
        let port = serve_font_once("200 OK", "content-type: font/ttf\r\n", bytes);
        let mut loader = SubresourceLoader::default();
        let loaded = fetch_web_font(
            &font_client(),
            &mut loader,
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
        // Per-fetch byte cap (named by the shared loader).
        let port = serve_font_once("200 OK", "content-type: font/ttf\r\n", bytes);
        let limits = SubresourceLimits {
            max_bytes_per_fetch: 16,
            ..SubresourceLimits::default()
        };
        let mut loader = SubresourceLoader::new(limits);
        let refused = fetch_web_font(
            &font_client(),
            &mut loader,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(
                refused,
                Err(WebFontRefusal::Loader(
                    SubresourceRefusal::PerFetchByteLimit(16)
                ))
            ),
            "got {refused:?}"
        );
        // Fetch-count cap.
        let mut loader = SubresourceLoader::new(SubresourceLimits {
            max_fetches: 0,
            ..SubresourceLimits::default()
        });
        let refused = fetch_web_font(
            &font_client(),
            &mut loader,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(
                refused,
                Err(WebFontRefusal::Loader(SubresourceRefusal::FetchCountLimit(
                    0
                )))
            ),
            "got {refused:?}"
        );
        // Zero time budget refuses before any fetch.
        let mut loader = SubresourceLoader::new(SubresourceLimits {
            time_budget: Duration::ZERO,
            ..SubresourceLimits::default()
        });
        let refused = fetch_web_font(
            &font_client(),
            &mut loader,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(
                refused,
                Err(WebFontRefusal::Loader(SubresourceRefusal::TimeLimit))
            ),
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
        let mut loader = SubresourceLoader::default();
        let refused = fetch_web_font(
            &font_client(),
            &mut loader,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(
                refused,
                Err(WebFontRefusal::Loader(SubresourceRefusal::Nosniff))
            ),
            "got {refused:?}"
        );
        let port = serve_font_once("200 OK", "content-type: font/ttf\r\n", b"not a font");
        let mut loader = SubresourceLoader::default();
        let refused = fetch_web_font(
            &font_client(),
            &mut loader,
            &format!("http://127.0.0.1:{port}/face.ttf"),
            None,
        )
        .await;
        assert!(
            matches!(refused, Err(WebFontRefusal::InvalidFont)),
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
        let mut loader = SubresourceLoader::default();
        let decoded = decode_data_font(&mut loader, &format!("data:font/ttf;base64,{encoded}"))
            .expect("inline font decodes");
        assert_eq!(decoded.as_slice(), bytes);

        // The per-fetch cap refuses an oversized inline
        // font by the same name as a fetched one.
        let mut loader = SubresourceLoader::new(SubresourceLimits {
            max_bytes_per_fetch: 16,
            ..SubresourceLimits::default()
        });
        let refused = decode_data_font(&mut loader, &format!("data:font/ttf;base64,{encoded}"));
        assert!(
            matches!(
                refused,
                Err(WebFontRefusal::Loader(
                    SubresourceRefusal::PerFetchByteLimit(16)
                ))
            ),
            "got {refused:?}"
        );
        // Malformed payloads refuse by name, never decode
        // to something the registry would then accept.
        let mut loader = SubresourceLoader::default();
        assert!(matches!(
            decode_data_font(&mut loader, "data:font/ttf;base64,%%%"),
            Err(WebFontRefusal::InvalidDataUrl)
        ));
        assert!(matches!(
            decode_data_font(&mut loader, "data:font/ttf;base64"),
            Err(WebFontRefusal::InvalidDataUrl)
        ));
        // Percent-encoded non-font bytes decode, then the
        // sfnt check refuses them.
        assert!(matches!(
            decode_data_font(&mut loader, "data:font/ttf,not%20a%20font"),
            Err(WebFontRefusal::InvalidFont)
        ));
        assert!(matches!(
            decode_data_font(&mut loader, "data:font/ttf,bad%zz"),
            Err(WebFontRefusal::InvalidDataUrl)
        ));
    }
}
