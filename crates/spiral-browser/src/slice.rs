//! M1-03 vertical slice — real fetch to rendered PNG.
//!
//! The slice pipeline, in order:
//!
//! 1. **Fetch** — [`spiral_network::Client`] performs a real HTTP/1.1
//!    exchange over TCP (the default `spiral_filter::Filter` policy is
//!    installed on the client via the core `FilterHook`, so known
//!    trackers are blocked before any dialling).
//! 2. **Parse** — the response body is decoded as UTF-8 (lossily) and
//!    parsed with [`spiral_fmt::parse_html`].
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

use std::path::{Path, PathBuf};

use log::info;
use thiserror::Error;

use spiral_core::BrowserConfig;
use spiral_gyre::LayoutEngine;
use spiral_net::DnsResolver;
use spiral_network::Client;
use spiral_paint::{DirtyRegion, PaintEngine, PaintRect};
use spiral_render::{encode_png, TileCache};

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

    let html = String::from_utf8_lossy(&response.body).into_owned();
    render_html(&html, url)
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
    Ok(render_dom_core(dom)?.0)
}

/// One rendered frame plus the display-list op count that produced
/// it (the count is a logging/observable property of the PNG path).
fn render_html_core(
    html: &str,
    _url: &str,
) -> SliceResult<(spiral_render::SoftwareRenderer, usize)> {
    let dom = spiral_fmt::parse_html(html)
        .map_err(|e| SliceError::Parse(format!("HTML parse failed for {html:?}: {e}")))?;
    render_dom_core(&dom)
}

fn render_dom_core(dom: &spiral_dom::Dom) -> SliceResult<(spiral_render::SoftwareRenderer, usize)> {
    let stylesheet = spiral_fmt::Stylesheet { rules: Vec::new() };
    let (vw, vh) = TabState::DEFAULT_VIEWPORT;
    let engine = LayoutEngine::new(vw, vh);
    let layout = engine
        .layout(dom, &stylesheet)
        .map_err(SliceError::Layout)?;

    let paint = PaintEngine::new();
    let list = paint
        .paint(dom, &layout, &stylesheet)
        .map_err(SliceError::Paint)?;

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
    dirty.mark(PaintRect::new(0.0, 0.0, vw, vh));
    let renderer = cache
        .render(&list, vw as u32, vh as u32, [bg.r, bg.g, bg.b, 255], &dirty)
        .map_err(SliceError::Renderer)?;
    Ok((renderer, list.ops.len()))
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
}
