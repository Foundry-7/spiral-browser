//! Spiral Browser — Gyre Layout Engine
//!
//! Gyre is Spiral's custom layout engine. It computes the box
//! model with block, inline, flex, and grid formatting, floats
//! with block formatting contexts, and static/relative/absolute/
//! fixed/sticky positioning. Gyre is fully in-house — no Taffy,
//! no Servo layout code.

pub mod block;
pub mod box_model;
pub mod flex;
/// Bundled outline fonts (M3-57, ADR 0047): embedded
/// Noto faces, the resolved [`TextFont`] descriptor,
/// and shaped measurement over the faces drawn.
pub mod fonts;
pub mod grid;
pub mod inline;
pub mod measure;
pub mod style;
/// Text processing (M2-12): NFC normalisation, East Asian Width,
/// UAX #14 line-break segmentation, UAX #9 bidi levels, and
/// harfrust shaping with script-aware font fallback.
pub mod text;
mod woff;

use spiral_core::Result;
use spiral_dom::{Dom, NodeId};

/// The stylesheet type layout resolves against,
/// re-exported so paint (which already depends on
/// Gyre) can name it without a direct `spiral-fmt`
/// edge of its own.
pub use spiral_fmt::Stylesheet;

pub use box_model::{BoxModel, EdgeSizes, LayoutDimensions};
pub use fonts::{GenericFamily, TextFont};
pub use measure::{
    control_kind, initial_control_value, is_form_control, select_options, selected_option_value,
    ControlKind,
};
pub use style::{
    css_color, without_inline_style_attributes, BorderSide, CascadeStylesheets, ResolvedStyle,
    StyleCache,
};

/// Layout node.
#[derive(Debug, Clone)]
pub struct LayoutNode {
    pub node_id: NodeId,
    pub box_model: BoxModel,
    pub children: Vec<LayoutNode>,
    /// A text node's lines, in order; empty for every other node.
    pub lines: Vec<TextLine>,
}

/// Text to draw in one go: one line of a text node, or part of one
/// where justification spreads its words.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLine {
    /// Left edge of the first character.
    pub x: f32,
    /// Top of the font-size-high band centred in the line.
    pub y: f32,
    /// Font size the text was measured at, in pixels.
    pub font_size: f32,
    /// Resolved font the text was measured in (M3-57):
    /// paint carries it to the rasteriser so the face
    /// drawn is the face measured.
    pub font: TextFont,
    /// The text, with its whitespace collapsed.
    pub text: String,
}

/// Layout engine.
pub struct LayoutEngine {
    /// Viewport width.
    pub viewport_width: f32,
    /// Viewport height.
    pub viewport_height: f32,
}

impl LayoutEngine {
    /// Create a new layout engine.
    pub fn new(viewport_width: f32, viewport_height: f32) -> Self {
        Self {
            viewport_width,
            viewport_height,
        }
    }

    /// Compute layout for the DOM tree.
    pub fn layout(&self, dom: &Dom, stylesheet: &Stylesheet) -> Result<LayoutNode> {
        let no_images = std::collections::HashMap::new();
        self.layout_with_image_sizes(dom, stylesheet, &no_images)
    }

    /// Compute layout with natural sizes for loaded
    /// `<img>` elements (M3-52): keys are element node ids,
    /// values are natural pixel dimensions. Images not in
    /// the map (failed or not yet loaded) size from CSS,
    /// attributes and `alt` text instead.
    pub fn layout_with_image_sizes(
        &self,
        dom: &Dom,
        stylesheet: &Stylesheet,
        image_sizes: &std::collections::HashMap<spiral_dom::NodeId, (u32, u32)>,
    ) -> Result<LayoutNode> {
        // Evaluate @media/@supports against the viewport
        // (M3-13): the filtered sheet is what layout
        // resolves against for this pass. The caller's
        // sheet is untouched (paint and hit-testing keep
        // resolving against it directly; see the M3-13
        // Result for that recorded subset).
        let media = style::MediaContext::from_viewport(self.viewport_width, self.viewport_height);
        let filtered;
        let active_stylesheet = if style::rules_contain_conditional(&stylesheet.rules) {
            filtered = Stylesheet {
                rules: style::evaluate_conditional_rules(&stylesheet.rules, &media),
            };
            &filtered
        } else {
            stylesheet
        };
        let ctx = block::LayoutCtx {
            viewport: LayoutDimensions {
                x: 0.0,
                y: 0.0,
                width: self.viewport_width,
                height: self.viewport_height,
            },
            image_sizes,
            style_cache: std::rc::Rc::new(std::cell::RefCell::new(style::OwnedStyleCache::new(
                active_stylesheet,
            ))),
        };
        let mut placed = block::layout_root(&ctx, dom, dom.root, 0.0, 0.0, self.viewport_width)?;
        let pending = std::mem::take(&mut placed.pending);
        let mut root = placed.node;
        let remaining = block::resolve_viewport_pending(&ctx, dom, &mut root, pending)?;
        if !remaining.is_empty() {
            return Err(spiral_core::Error::Layout(format!(
                "{} out-of-flow boxes could not be resolved against a containing block",
                remaining.len()
            )));
        }
        Ok(root)
    }

    /// Resize the viewport.
    pub fn resize(&mut self, width: f32, height: f32) {
        self.viewport_width = width;
        self.viewport_height = height;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_dom::Dom;

    #[test]
    fn test_layout_empty_dom() {
        let dom = Dom::new();
        let stylesheet = Stylesheet { rules: Vec::new() };
        let engine = LayoutEngine::new(800.0, 600.0);
        let layout = engine.layout(&dom, &stylesheet).unwrap();
        assert_eq!(layout.box_model.content.width, 800.0);
    }

    #[test]
    fn test_layout_element() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let stylesheet = Stylesheet { rules: Vec::new() };
        let engine = LayoutEngine::new(800.0, 600.0);
        let layout = engine.layout(&dom, &stylesheet).unwrap();
        assert_eq!(layout.children.len(), 1);
    }

    #[test]
    fn test_layout_text() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let text = dom.create_text("Hello World");
        dom.append_child(div, text).unwrap();
        let stylesheet = Stylesheet { rules: Vec::new() };
        let engine = LayoutEngine::new(800.0, 600.0);
        let layout = engine.layout(&dom, &stylesheet).unwrap();
        assert_eq!(layout.children[0].children.len(), 1);
    }

    #[test]
    fn test_resize() {
        let mut engine = LayoutEngine::new(800.0, 600.0);
        engine.resize(1024.0, 768.0);
        assert_eq!(engine.viewport_width, 1024.0);
        assert_eq!(engine.viewport_height, 768.0);
    }

    #[test]
    fn test_layout_evaluates_media_against_viewport() {
        // M3-13: LayoutEngine bakes @media/@supports
        // against its viewport before laying out, so the
        // same sheet lays out differently at different
        // viewport widths.
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let stylesheet = spiral_fmt::parse_css(
            "@media (min-width: 600px) { div { width: 123px; } } \
             @supports (display: flex) { div { height: 45px; } }",
        )
        .expect("css parse");
        let wide = LayoutEngine::new(1024.0, 768.0);
        let layout = wide.layout(&dom, &stylesheet).unwrap();
        assert_eq!(layout.children[0].box_model.content.width, 123.0);
        assert_eq!(layout.children[0].box_model.content.height, 45.0);
        let narrow = LayoutEngine::new(320.0, 768.0);
        let layout = narrow.layout(&dom, &stylesheet).unwrap();
        assert_eq!(layout.children[0].box_model.content.width, 320.0);
        // @supports holds at any width, so the height
        // still applies.
        assert_eq!(layout.children[0].box_model.content.height, 45.0);
    }
}
