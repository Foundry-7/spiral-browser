//! Phase 1 "Hello World" display list builder.
//!
//! M2-14: the page content is a real (if tiny) document —
//! a logo placeholder box, the centred headline and an
//! accent rule — laid out by Gyre and painted by
//! `spiral_paint::PaintEngine`, replacing the hand-placed
//! op list this module used to build. Two things remain
//! shell-owned rather than document content, by design:
//! the canvas background fill (the viewport the document
//! paints onto) and the status strip along the bottom
//! (browser chrome showing the active tab, anchored to
//! the viewport). The logo image op is positioned from
//! the placeholder box Gyre laid out.

use spiral_core::Color;
use spiral_dom::{Dom, NodeId};
use spiral_gyre::{LayoutEngine, LayoutNode, Stylesheet};
use spiral_paint::{DisplayList, PaintEngine, RenderOp};

use crate::tab::TabState;
use crate::theme::BrowserTheme;

/// Default headline shown in the Phase 1 hello-world page.
pub const HELLO_HEADLINE: &str = "Hello, Spiral!";

const LOGO_SIZE: f32 = 160.0;
const HEADLINE_FONT_SIZE: f32 = 64.0;

/// Build the hello-world display list for `tab`, themed with `theme`.
#[must_use]
pub fn build_hello_display_list(tab: &TabState, theme: &BrowserTheme) -> DisplayList {
    let w = tab.viewport_width;
    let h = tab.viewport_height;

    // Shell canvas: the viewport background the document
    // paints onto.
    let mut ops = vec![RenderOp::FillRect {
        x: 0.0,
        y: 0.0,
        width: w,
        height: h,
        color: theme.bg_primary,
    }];

    match hello_document(tab, theme) {
        Some((dom, logo_id)) => {
            let stylesheet = Stylesheet { rules: Vec::new() };
            let engine = LayoutEngine::new(w, h);
            match engine.layout(&dom, &stylesheet) {
                Ok(layout) => {
                    match PaintEngine::new().paint(&dom, &layout, &stylesheet) {
                        Ok(list) => ops.extend(list.ops),
                        Err(e) => {
                            log::warn!("hello page paint failed, canvas only: {e}");
                        }
                    }
                    if let Some(logo_box) = find_layout_node(&layout, logo_id) {
                        push_logo(&mut ops, logo_box, is_dark_surface(theme.bg_primary));
                    }
                }
                Err(e) => {
                    log::warn!("hello page layout failed, canvas only: {e}");
                }
            }
        }
        None => {
            log::warn!("hello document construction failed, canvas only");
        }
    }

    // Shell chrome: the status strip is viewport-anchored
    // browser UI, not document content.
    let status_text = format!("{} - {}", tab.title, tab.url);
    let status_size: f32 = 16.0;
    let status_y = h - status_size - 8.0;
    ops.push(RenderOp::FillRect {
        x: 0.0,
        y: status_y - 6.0,
        width: w,
        height: status_size + 12.0,
        color: theme.bg_secondary,
    });
    ops.push(RenderOp::DrawText {
        x: 8.0,
        y: status_y,
        text: status_text,
        font_size: status_size,
        font: spiral_gyre::TextFont::default(),
        color: theme.text_secondary,
    });

    DisplayList { ops }
}

fn hex(color: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
}

/// The hello document: `body > logo box + headline +
/// accent rule`, returning the DOM and the logo box's
/// node id. `None` when a DOM operation unexpectedly
/// fails (the caller then paints the canvas only).
fn hello_document(tab: &TabState, theme: &BrowserTheme) -> Option<(Dom, NodeId)> {
    let mut dom = Dom::new();
    let root = dom.root;
    let html = dom.create_element("html");
    dom.append_child(root, html).ok()?;
    let body = dom.create_element("body");
    dom.append_child(html, body).ok()?;

    // Vertically centre the logo + headline block, as
    // the hand-built list did: content height is the
    // logo, a gap, the headline and the accent rule.
    let content_h = LOGO_SIZE + 24.0 + HEADLINE_FONT_SIZE + 4.0 + 3.0;
    let padding_top = ((tab.viewport_height - content_h) * 0.5).max(20.0);
    dom.set_attribute(
        body,
        "style",
        &format!(
            "background-color: {}; color: {}; text-align: center; padding-top: {:.0}px",
            hex(theme.bg_primary),
            hex(theme.text_primary),
            padding_top,
        ),
    )
    .ok()?;

    let logo = dom.create_element("div");
    dom.append_child(body, logo).ok()?;
    dom.set_attribute(
        logo,
        "style",
        &format!(
            "width: {:.0}px; height: {:.0}px; margin-left: auto; margin-right: auto",
            LOGO_SIZE, LOGO_SIZE
        ),
    )
    .ok()?;

    let headline = dom.create_element("h1");
    dom.append_child(body, headline).ok()?;
    dom.set_attribute(
        headline,
        "style",
        &format!("font-size: {:.0}px; margin-top: 24px", HEADLINE_FONT_SIZE),
    )
    .ok()?;
    let headline_text = dom.create_text(HELLO_HEADLINE);
    dom.append_child(headline, headline_text).ok()?;

    let accent = dom.create_element("div");
    dom.append_child(body, accent).ok()?;
    dom.set_attribute(
        accent,
        "style",
        &format!(
            "width: 320px; height: 3px; background-color: {}; \
             margin-left: auto; margin-right: auto; margin-top: 4px",
            hex(theme.accent)
        ),
    )
    .ok()?;

    Some((dom, logo))
}

fn find_layout_node(node: &LayoutNode, node_id: NodeId) -> Option<&LayoutNode> {
    if node.node_id == node_id {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_layout_node(child, node_id))
}

/// Sheet-white mark for dark surfaces (`logo.png`).
const LOGO_SHEET: &[u8] = include_bytes!("../../../resources/icons/logo.png");
/// Ink mark for light surfaces.
const LOGO_INK: &[u8] = include_bytes!("../../../resources/icons/logo-ink.png");

/// Whether `bg` reads as a dark surface (BT.601 luma below mid-grey).
/// The hello logo is drawn in a surface-contrasting ink: sheet-white
/// on dark surfaces, ink on light ones.
fn is_dark_surface(bg: Color) -> bool {
    let luma =
        (0.299 * f32::from(bg.r) + 0.587 * f32::from(bg.g) + 0.114 * f32::from(bg.b)) / 255.0;
    luma < 0.5
}

fn push_logo(ops: &mut Vec<RenderOp>, logo_box: &LayoutNode, dark_surface: bool) {
    let logo_bytes = if dark_surface { LOGO_SHEET } else { LOGO_INK };
    let decoder = spiral_imagedecoder::ImageDecoder::new();
    match decoder.decode(logo_bytes) {
        Ok(decoded) => {
            ops.push(RenderOp::DrawImage {
                x: logo_box.box_model.content.x,
                y: logo_box.box_model.content.y,
                width: LOGO_SIZE,
                height: LOGO_SIZE,
                data: decoded.data.into(),
                img_width: decoded.width,
                img_height: decoded.height,
            });
        }
        Err(e) => {
            log::warn!("hello logo decode failed, skipping logo: {e:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_core::{AccentColor, BrowserConfig, TabId};
    use spiral_paint::RenderOp as PaintOp;
    use spiral_theme::ThemeEngine;

    fn theme() -> BrowserTheme {
        theme_with_dark_mode(false)
    }

    fn theme_with_dark_mode(dark_mode: bool) -> BrowserTheme {
        let cfg = BrowserConfig {
            homepage: "https://example.com/".to_string(),
            proxy: None,
            font_size: 16.0,
            accent_color: AccentColor::Indigo,
            dark_mode,
            tab_position: spiral_core::TabPosition::Left,
            auto_hide_chrome: false,
            sandbox_renderer: false,
        };
        let engine = ThemeEngine::new(&cfg);
        BrowserTheme::from_engine(&engine)
    }

    #[test]
    fn background_fills_viewport() {
        let tab = TabState::new(TabId(0), "https://example.com/");
        let list = build_hello_display_list(&tab, &theme());
        match &list.ops[0] {
            PaintOp::FillRect {
                x,
                y,
                width,
                height,
                ..
            } => {
                assert_eq!(*x, 0.0);
                assert_eq!(*y, 0.0);
                assert_eq!(*width, tab.viewport_width);
                assert_eq!(*height, tab.viewport_height);
            }
            other => panic!("expected FillRect, got {other:?}"),
        }
    }

    #[test]
    fn headline_comes_from_layout_at_display_size() {
        let tab = TabState::new(TabId(0), "https://example.com/");
        let list = build_hello_display_list(&tab, &theme());
        assert!(
            list.ops.iter().any(|op| matches!(
                op,
                PaintOp::DrawText { text, font_size, .. }
                    if text == HELLO_HEADLINE && *font_size == 64.0
            )),
            "expected a Gyre-painted headline DrawText, got {:?}",
            list.ops
        );
    }

    #[test]
    fn logo_and_accent_rule_are_present() {
        let tab = TabState::new(TabId(0), "https://example.com/");
        let list = build_hello_display_list(&tab, &theme());
        assert!(
            list.ops
                .iter()
                .any(|op| matches!(op, PaintOp::DrawImage { .. })),
            "expected the logo DrawImage op, got {:?}",
            list.ops
        );
        assert!(
            list.ops.iter().any(|op| matches!(
                op,
                PaintOp::FillRect { height, .. } if *height == 3.0
            )),
            "expected the accent rule fill, got {:?}",
            list.ops
        );
    }

    #[test]
    fn logo_variant_matches_theme_surface() {
        assert!(!is_dark_surface(theme_with_dark_mode(false).bg_primary));
        assert!(is_dark_surface(theme_with_dark_mode(true).bg_primary));

        let decoder = spiral_imagedecoder::ImageDecoder::new();
        let ink = decoder.decode(LOGO_INK).expect("ink logo decodes");
        let sheet = decoder.decode(LOGO_SHEET).expect("sheet logo decodes");
        assert_ne!(ink.data, sheet.data, "the two logo variants must differ");

        let tab = TabState::new(TabId(0), "https://example.com/");
        let image_data = |dark_mode: bool| {
            let list = build_hello_display_list(&tab, &theme_with_dark_mode(dark_mode));
            list.ops
                .iter()
                .find_map(|op| match op {
                    PaintOp::DrawImage { data, .. } => Some(data.clone()),
                    _ => None,
                })
                .expect("logo DrawImage op")
        };
        assert_eq!(
            image_data(false),
            ink.data.into(),
            "light theme must draw the ink logo"
        );
        assert_eq!(
            image_data(true),
            sheet.data.into(),
            "dark theme must draw the sheet logo"
        );
    }

    #[test]
    fn status_includes_url_and_title() {
        let tab = TabState::new(TabId(0), "https://example.com/path");
        let list = build_hello_display_list(&tab, &theme());
        let mut found_status = false;
        for op in &list.ops {
            if let PaintOp::DrawText { text, .. } = op {
                if text.contains("example.com") && text.contains("https://example.com/path") {
                    found_status = true;
                }
            }
        }
        assert!(
            found_status,
            "expected status text containing both title and URL"
        );
    }
}
