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
//! 4. **Paint** — [`spiral_paint::PaintEngine`] builds a display list
//!    from the layout tree, then [`build_text_ops`] walks the DOM and
//!    appends text runs at their layout positions (the paint engine
//!    currently emits backgrounds only; text is the slice's bridge).
//! 5. **Render** — `SoftwareRenderer` rasterises the display list and
//!    the PNG bytes are returned (and written to disk by the caller).
//!
//! JavaScript execution is out of scope (Vortex binds in M2); the
//! slice proves fetch/parse/layout/paint/render with real bytes.

use std::path::{Path, PathBuf};

use log::info;
use thiserror::Error;

use spiral_core::BrowserConfig;
use spiral_dom::{Dom, Node};
use spiral_gyre::LayoutEngine;
use spiral_net::DnsResolver;
use spiral_network::Client;
use spiral_paint::{PaintEngine, RenderOp};
use spiral_render::{encode_png, SoftwareRenderer};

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

/// Parse and render `html` (the slice URL is used only for logging).
///
/// This is the fetch-free core of [`fetch_and_render`], exercised
/// directly by the integration tests so layout/paint/render behaviour
/// is proven without a server.
pub fn render_html(html: &str, _url: &str) -> SliceResult<SliceOutput> {
    let dom = spiral_fmt::parse_html(html)
        .map_err(|e| SliceError::Parse(format!("HTML parse failed for {html:?}: {e}")))?;

    let stylesheet = spiral_fmt::Stylesheet { rules: Vec::new() };
    let (vw, vh) = TabState::DEFAULT_VIEWPORT;
    let engine = LayoutEngine::new(vw, vh);
    let layout = engine
        .layout(&dom, &stylesheet)
        .map_err(SliceError::Layout)?;

    let paint = PaintEngine::new();
    let mut list = paint.paint(&layout).map_err(SliceError::Paint)?;
    build_text_ops(&dom, &layout, &mut list.ops);

    let bg = spiral_core::Color {
        r: 255,
        g: 255,
        b: 255,
        a: 1.0,
    };
    let mut renderer = SoftwareRenderer::new(vw as u32, vh as u32, [bg.r, bg.g, bg.b, 255])
        .map_err(SliceError::Renderer)?;
    renderer.draw(&list).map_err(SliceError::Renderer)?;
    let png = encode_png(&renderer).map_err(SliceError::Png)?;

    Ok(SliceOutput {
        op_count: list.ops.len(),
        png,
        status: 200,
    })
}

/// Walk the layout tree alongside the DOM and append a `DrawText` op
/// for every text node, at the position Gyre computed for it.
///
/// `spiral_paint::PaintEngine` emits backgrounds from layout boxes;
/// the slice adds the text runs here so fetched content is visible in
/// the PNG. Text nodes render in the default text colour at 16px.
fn build_text_ops(dom: &Dom, layout: &spiral_gyre::LayoutNode, ops: &mut Vec<RenderOp>) {
    let _ = dom;
    collect_text_ops(dom, layout, ops);
}

fn collect_text_ops(dom: &Dom, layout: &spiral_gyre::LayoutNode, ops: &mut Vec<RenderOp>) {
    if let Some(Node::Text(text)) = dom.get_node(layout.node_id) {
        let content = text.content.trim();
        if !content.is_empty() {
            ops.push(RenderOp::DrawText {
                x: layout.box_model.content.x,
                y: layout.box_model.content.y,
                text: content.to_string(),
                font_size: 16.0,
                color: spiral_core::Color::BLACK,
            });
        }
    }
    for child in &layout.children {
        collect_text_ops(dom, child, ops);
    }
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
    fn build_text_ops_emits_text_for_text_nodes() {
        let dom = spiral_fmt::parse_html("<p>Hello slice</p>").expect("parse");
        let stylesheet = spiral_fmt::Stylesheet { rules: Vec::new() };
        let engine = LayoutEngine::new(800.0, 600.0);
        let layout = engine.layout(&dom, &stylesheet).expect("layout");
        let mut ops = Vec::new();
        build_text_ops(&dom, &layout, &mut ops);
        assert!(!ops.is_empty(), "text nodes must produce DrawText ops");
        let has_text = ops.iter().any(
            |op| matches!(op, RenderOp::DrawText { text, .. } if text.contains("Hello slice")),
        );
        assert!(
            has_text,
            "expected DrawText carrying the page text, got {ops:?}"
        );
    }

    #[test]
    fn slice_config_defaults() {
        let cfg = slice_config();
        assert_eq!(cfg.homepage, "about:blank");
    }
}
