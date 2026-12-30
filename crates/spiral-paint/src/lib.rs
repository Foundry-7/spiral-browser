//! Spiral Browser — Paint Engine
//!
//! Display-list construction for the Spiral Browser (M2-14).
//!
//! [`PaintEngine`] walks a Gyre layout tree alongside the DOM
//! and its stylesheet, emitting a retained [`DisplayList`]:
//! for each element, its background (when `background-color`
//! resolves to a non-transparent colour), its border strips
//! (sized from the used border widths, coloured from
//! `border-*-color` or the text colour for `currentColor`),
//! and — for text nodes — a [`RenderOp::DrawText`] at the
//! position Gyre computed, in the inherited text colour and
//! font size. An element with `opacity` below 1 wraps its
//! subtree in a `PushLayer`/`PopLayer` pair.
//!
//! Painting order follows CSS stacking within each
//! element's subtree (M3-78): negative `z-index`
//! positioned children first (ascending), then in-flow
//! content in tree order, then positioned `z-index:
//! auto`/0 (and opacity-grouped) children in tree
//! order, then positive `z-index` ascending. An
//! element's background and borders paint before its
//! children. This is a per-subtree ordering, not the
//! full CSS2.1 Appendix E algorithm across
//! non-stacking-context ancestors (recorded subset:
//! a negative-`z-index` descendant still paints above
//! a non-stacking ancestor's background). An element
//! whose `overflow` is not `visible` on either axis
//! clips its descendants' painting to its padding
//! box (M3-13; CSS Overflow 3 computes a `visible`
//! axis paired with a non-visible one to `auto`, so
//! either axis suppressing `visible` clips both).
//! `fixed` descendants escape that clip (M3-78):
//! the spec clips them only when the clipping box
//! establishes their containing block, and no
//! containing-block-establishing feature (transform
//! and kin) is modelled by Gyre layout yet, so a
//! fixed subtree always paints outside overflow
//! clips from its ancestors. Escaping a clip does
//! not escape an ancestor's opacity group: escaped
//! painting is wrapped back in each crossed
//! `PushLayer`/`PopLayer` pair.
//!
//! The retained list supports the tiled renderer above the
//! software rasteriser: [`RenderOp::bounds`] gives each
//! op's covered rectangle, [`DisplayList::sublist_for_rect`]
//! filters a list to the ops intersecting a tile (keeping
//! `Clip`/`Transform` structure and layer pairs intact),
//! [`DisplayList::diff_bounds`] reports the region that
//! changed since a previous list, and [`DirtyRegion`]
//! accumulates invalidation rectangles between frames.

pub mod forms;

pub use forms::FormState;
pub use spiral_core::Color;

use spiral_core::Result;
use spiral_dom::{Dom, Node};
use spiral_gyre::{css_color, BorderSide, LayoutNode, ResolvedStyle, Stylesheet};

/// Render operations for the display list.
#[derive(Debug, Clone, PartialEq)]
pub enum RenderOp {
    /// Fill a rectangle with a color.
    FillRect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
    },
    /// Stroke a rectangle with a color and width.
    StrokeRect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
        stroke_width: f32,
    },
    /// Draw text at a position, in the resolved bundled
    /// font layout measured it in (M3-57).
    DrawText {
        x: f32,
        y: f32,
        text: String,
        font_size: f32,
        font: spiral_gyre::TextFont,
        color: Color,
    },
    /// Draw an image. Pixel data is shared (`Arc`) so
    /// many elements referencing one decoded image do not
    /// each clone its buffer into the display list
    /// (M3-52 review round 1).
    DrawImage {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        data: std::sync::Arc<[u8]>,
        img_width: u32,
        img_height: u32,
    },
    /// Clip to a rectangle.
    Clip {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        ops: Vec<RenderOp>,
    },
    /// Apply a transform.
    Transform {
        matrix: [f32; 6],
        ops: Vec<RenderOp>,
    },
    /// Push a new layer with opacity.
    PushLayer { opacity: f32 },
    /// Pop the current layer.
    PopLayer,
}

impl RenderOp {
    /// The rectangle this op can paint into, or `None`
    /// when it paints nothing by itself (`PushLayer` /
    /// `PopLayer`, empty scopes, degenerate geometry).
    ///
    /// Bounds are conservative where the paint engine
    /// cannot know exact coverage: text assumes every
    /// byte advances a full `font_size`, covers the
    /// face's ascent-plus-descent extent (outline ink
    /// reaches past the 1em band in both directions;
    /// M3-57 review round 1) plus italic-overhang slack,
    /// and strokes expand by half their width, matching
    /// how the renderer draws them centred on the path.
    #[must_use]
    pub fn bounds(&self) -> Option<PaintRect> {
        fn non_empty(rect: PaintRect) -> Option<PaintRect> {
            if rect.is_empty() {
                None
            } else {
                Some(rect)
            }
        }
        fn union_of(ops: &[RenderOp]) -> Option<PaintRect> {
            let mut acc: Option<PaintRect> = None;
            for op in ops {
                if let Some(b) = op.bounds() {
                    acc = Some(match acc {
                        None => b,
                        Some(prev) => prev.union(b),
                    });
                }
            }
            acc
        }
        match self {
            RenderOp::FillRect {
                x,
                y,
                width,
                height,
                ..
            } => non_empty(PaintRect::new(*x, *y, *width, *height)),
            RenderOp::StrokeRect {
                x,
                y,
                width,
                height,
                stroke_width,
                ..
            } => {
                let half = (stroke_width.max(0.0)) * 0.5;
                non_empty(PaintRect::new(
                    x - half,
                    y - half,
                    width + stroke_width.max(0.0),
                    height + stroke_width.max(0.0),
                ))
            }
            RenderOp::DrawText {
                x,
                y,
                text,
                font_size,
                font,
                ..
            } => {
                let size = font_size.max(0.0);
                // Extents of the faces that shape this run
                // (M3-69 review fix): a `unicode-range`-gated
                // web face that shaped nothing contributes
                // nothing, so bounds never shrink to a face
                // the run does not use.
                let (ascent, descent) = spiral_gyre::fonts::ascent_descent_for_run_em(text, *font);
                // Width: a full em per byte (an
                // overestimate for narrow glyphs and
                // multi-byte chars), plus 1.25em of left
                // slack for negative left bearings (J/j
                // and italic faces ink left of the pen;
                // round 2) and half an em of right
                // overhang. Height: the face's ascent +
                // descent extent with 0.35em above and
                // 0.25em below slack (some glyphs ink
                // past the nominal descent at large
                // sizes; round 2) — bounds must contain
                // every inked pixel or tile filtering
                // clips ink at tile edges.
                let left_slack = size * 1.25;
                non_empty(PaintRect::new(
                    *x - left_slack,
                    *y - size * 0.35,
                    text.len() as f32 * size + size * 0.5 + left_slack + 1.0,
                    (ascent + descent) * size + size * 0.6 + 1.0,
                ))
            }
            RenderOp::DrawImage {
                x,
                y,
                width,
                height,
                ..
            } => non_empty(PaintRect::new(*x, *y, *width, *height)),
            RenderOp::Clip {
                x,
                y,
                width,
                height,
                ops,
            } => union_of(ops)
                .and_then(|inner| inner.intersection(PaintRect::new(*x, *y, *width, *height)))
                .and_then(non_empty),
            RenderOp::Transform { matrix, ops } => union_of(ops).and_then(|inner| {
                let [a, b, c, d, e, f] = *matrix;
                let corners = [
                    (inner.x, inner.y),
                    (inner.right(), inner.y),
                    (inner.x, inner.bottom()),
                    (inner.right(), inner.bottom()),
                ];
                let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
                let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
                for (cx, cy) in corners {
                    let px = a * cx + c * cy + e;
                    let py = b * cx + d * cy + f;
                    if !px.is_finite() || !py.is_finite() {
                        return None;
                    }
                    min_x = min_x.min(px);
                    min_y = min_y.min(py);
                    max_x = max_x.max(px);
                    max_y = max_y.max(py);
                }
                non_empty(PaintRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
            }),
            RenderOp::PushLayer { .. } | RenderOp::PopLayer => None,
        }
    }
}

/// Retained display list: the ops a frame paints, kept
/// between frames so the tile cache can diff and
/// invalidate against the previous frame's list.
#[derive(Debug, Clone)]
pub struct DisplayList {
    pub ops: Vec<RenderOp>,
}

impl DisplayList {
    /// Wrap ops in a retained display list.
    #[must_use]
    pub fn new(ops: Vec<RenderOp>) -> Self {
        Self { ops }
    }

    /// Whether the list carries no ops.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Union of every op's bounds, or `None` when no op
    /// paints anything.
    #[must_use]
    pub fn bounds(&self) -> Option<PaintRect> {
        let mut acc: Option<PaintRect> = None;
        for op in &self.ops {
            if let Some(b) = op.bounds() {
                acc = Some(match acc {
                    None => b,
                    Some(prev) => prev.union(b),
                });
            }
        }
        acc
    }

    /// The sub-list painting into `rect`: leaf ops whose
    /// bounds intersect `rect`, with `Clip`/`Transform`
    /// scopes kept (their children filtered) whenever
    /// anything inside them survives. `PushLayer` and
    /// `PopLayer` are always kept as a pair-preserving
    /// sequence, because dropping one side would break
    /// layer compositing in the rasteriser; the ops
    /// between them are still filtered individually.
    ///
    /// This is the tile rasteriser's input: filtering is
    /// conservative (bounds overestimate where noted on
    /// [`RenderOp::bounds`]), so a filtered tile renders
    /// pixel-identically to the same region of the full
    /// list.
    #[must_use]
    pub fn sublist_for_rect(&self, rect: PaintRect) -> DisplayList {
        DisplayList {
            ops: filter_ops(&self.ops, rect),
        }
    }

    /// Bounds of the region that differs from `previous`:
    /// the union of both lists' op bounds from the first
    /// differing op onward (a prefix diff — ops before
    /// the first difference are identical and cannot
    /// have changed the picture). `None` when the lists
    /// are identical or the differing ops paint nothing.
    #[must_use]
    pub fn diff_bounds(&self, previous: &DisplayList) -> Option<PaintRect> {
        let mut split = 0;
        while split < self.ops.len()
            && split < previous.ops.len()
            && self.ops[split] == previous.ops[split]
        {
            split += 1;
        }
        if split == self.ops.len() && split == previous.ops.len() {
            return None;
        }
        let mut acc: Option<PaintRect> = None;
        for op in self.ops[split..].iter().chain(&previous.ops[split..]) {
            if let Some(b) = op.bounds() {
                acc = Some(match acc {
                    None => b,
                    Some(prev) => prev.union(b),
                });
            }
        }
        acc
    }
}

/// Map `rect` from transformed space back into a
/// `Transform` op's child space: the axis-aligned
/// bounding box of the inverse-mapped corners, or
/// `None` for a singular/non-finite matrix.
fn inverse_transformed_rect(rect: PaintRect, matrix: [f32; 6]) -> Option<PaintRect> {
    let [a, b, c, d, e, f] = matrix;
    let det = a * d - b * c;
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let corners = [
        (rect.x, rect.y),
        (rect.right(), rect.y),
        (rect.x, rect.bottom()),
        (rect.right(), rect.bottom()),
    ];
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for (px, py) in corners {
        let dx = px - e;
        let dy = py - f;
        let cx = (d * dx - c * dy) / det;
        let cy = (-b * dx + a * dy) / det;
        if !cx.is_finite() || !cy.is_finite() {
            return None;
        }
        min_x = min_x.min(cx);
        min_y = min_y.min(cy);
        max_x = max_x.max(cx);
        max_y = max_y.max(cy);
    }
    Some(PaintRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
}

fn filter_ops(ops: &[RenderOp], rect: PaintRect) -> Vec<RenderOp> {
    let mut out = Vec::new();
    for op in ops {
        match op {
            RenderOp::PushLayer { .. } | RenderOp::PopLayer => out.push(op.clone()),
            RenderOp::Clip {
                x,
                y,
                width,
                height,
                ops: inner,
            } => {
                let kept = filter_ops(inner, rect);
                if !kept.is_empty() {
                    out.push(RenderOp::Clip {
                        x: *x,
                        y: *y,
                        width: *width,
                        height: *height,
                        ops: kept,
                    });
                }
            }
            RenderOp::Transform { matrix, ops: inner } => {
                // Children live in the transformed
                // space: test them against the tile
                // rect mapped back through the inverse
                // transform (its axis-aligned bounding
                // box, a conservative overestimate).
                // A singular matrix keeps every child.
                let kept = match inverse_transformed_rect(rect, *matrix) {
                    Some(child_rect) => filter_ops(inner, child_rect),
                    None => inner.clone(),
                };
                if !kept.is_empty() {
                    out.push(RenderOp::Transform {
                        matrix: *matrix,
                        ops: kept,
                    });
                }
            }
            leaf => {
                if leaf.bounds().is_some_and(|b| b.intersects(rect)) {
                    out.push(leaf.clone());
                }
            }
        }
    }
    out
}

/// Axis-aligned rectangle in paint coordinates (logical
/// pixels, origin at the viewport's top-left).
///
/// Construction normalises negative sizes (swapping the
/// origin corner, mirroring how the software rasteriser
/// fills between two corners) and collapses non-finite
/// geometry to the empty rectangle, so downstream
/// intersection and union tests never see NaN poison.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaintRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PaintRect {
    /// Normalised rectangle from origin and size.
    #[must_use]
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
            return Self {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            };
        }
        let (x, width) = if width < 0.0 {
            (x + width, -width)
        } else {
            (x, width)
        };
        let (y, height) = if height < 0.0 {
            (y + height, -height)
        } else {
            (y, height)
        };
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether the rectangle covers no area.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    /// Right edge (`x + width`).
    #[must_use]
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// Bottom edge (`y + height`).
    #[must_use]
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Whether the two rectangles overlap with positive
    /// area (edge-touching does not count).
    #[must_use]
    pub fn intersects(&self, other: PaintRect) -> bool {
        self.intersection(other).is_some()
    }

    /// The overlapping region, or `None` when the
    /// rectangles touch at most at an edge.
    #[must_use]
    pub fn intersection(&self, other: PaintRect) -> Option<PaintRect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= x || bottom <= y {
            None
        } else {
            Some(PaintRect::new(x, y, right - x, bottom - y))
        }
    }

    /// Smallest rectangle covering both inputs. The
    /// union with an empty rectangle is the other input.
    #[must_use]
    pub fn union(&self, other: PaintRect) -> PaintRect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        PaintRect::new(x, y, right - x, bottom - y)
    }
}

/// Accumulates dirty rectangles between frames.
///
/// Callers mark the regions they know changed (or the
/// [`DisplayList::diff_bounds`] of the new list against
/// the retained one) and hand the region to the tile
/// cache, which re-rasters only tiles intersecting it.
#[derive(Debug, Clone, Default)]
pub struct DirtyRegion {
    rects: Vec<PaintRect>,
}

impl DirtyRegion {
    /// An empty region: nothing dirty.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark a rectangle dirty. Empty rectangles are
    /// ignored.
    pub fn mark(&mut self, rect: PaintRect) {
        if !rect.is_empty() {
            self.rects.push(rect);
        }
    }

    /// The marked rectangles, in marking order.
    #[must_use]
    pub fn rects(&self) -> &[PaintRect] {
        &self.rects
    }

    /// Whether nothing is marked dirty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// Drop every mark (e.g. after the cache consumed
    /// the region).
    pub fn clear(&mut self) {
        self.rects.clear();
    }

    /// Take the marked rectangles, leaving the region
    /// empty.
    pub fn take(&mut self) -> Vec<PaintRect> {
        std::mem::take(&mut self.rects)
    }

    /// Whether any marked rectangle intersects `rect`.
    #[must_use]
    pub fn intersects(&self, rect: PaintRect) -> bool {
        self.rects.iter().any(|r| r.intersects(rect))
    }

    /// Union of every marked rectangle, or `None` when
    /// nothing is dirty.
    #[must_use]
    pub fn bounds(&self) -> Option<PaintRect> {
        let mut acc: Option<PaintRect> = None;
        for rect in &self.rects {
            acc = Some(match acc {
                None => *rect,
                Some(prev) => prev.union(*rect),
            });
        }
        acc
    }
}

/// Inherited text style threaded down the paint walk:
/// text nodes carry no style of their own, so colour
/// comes from the nearest styled ancestor. Layout records
/// the font size with each line.
#[derive(Debug, Clone, Copy, Default)]
struct TextStyle {
    color: Option<Color>,
    font: Option<spiral_gyre::TextFont>,
}

/// Painting produced by one subtree, split at the
/// overflow-clip boundary (M3-78): `ops` are subject
/// to clipping by ancestors, `escaped` are `fixed`
/// subtrees that paint outside any ancestor clip
/// (see the module docs). The split propagates up
/// until the top-level list, where `escaped` appends
/// after `ops` — fixed boxes therefore paint after
/// in-flow content of the root stacking context.
/// Crossing an opacity layer wraps `escaped` in a
/// fresh `PushLayer`/`PopLayer` pair for that layer,
/// so ancestor transparency still applies; the
/// wrapped ops keep escaping clips above the layer
/// element (group compositing with the layer
/// element's own painting is the recorded
/// per-subtree subset owned by M3-113).
#[derive(Debug, Default)]
struct PaintOut {
    ops: Vec<RenderOp>,
    escaped: Vec<RenderOp>,
}

impl PaintOut {
    fn empty() -> Self {
        Self::default()
    }

    /// Fold this subtree's whole painting into
    /// `escaped` (a `fixed` box boundary).
    fn escaped_all(mut self) -> Self {
        let mut escaped = std::mem::take(&mut self.ops);
        escaped.extend(self.escaped);
        Self {
            ops: Vec::new(),
            escaped,
        }
    }
}

/// A node's children in stacking paint order (M3-78):
/// negative `z-index` first (ascending), then in-flow
/// content, then positioned/`z-index: auto` and
/// opacity-grouped boxes, then positive `z-index`
/// (ascending). The sort is stable, so tree order
/// breaks ties within a layer. `z-index` applies to
/// positioned boxes and to flex/grid items (whose
/// parent's display is `flex`/`grid`); elsewhere it
/// is ignored, per spec.
fn ordered_children<'a>(
    dom: &Dom,
    node: &'a LayoutNode,
    parent_is_flex_or_grid: bool,
    style_cache: &mut spiral_gyre::StyleCache<'_>,
) -> Vec<&'a LayoutNode> {
    let mut children: Vec<&LayoutNode> = node.children.iter().collect();
    children.sort_by_cached_key(|child| {
        child_paint_key(dom, child, parent_is_flex_or_grid, style_cache)
    });
    children
}

fn child_paint_key(
    dom: &Dom,
    child: &LayoutNode,
    parent_is_flex_or_grid: bool,
    style_cache: &mut spiral_gyre::StyleCache<'_>,
) -> (u8, i32) {
    let Some(Node::Element(_)) = dom.get_node(child.node_id) else {
        // Text and anonymous content paint in-flow.
        return (1, 0);
    };
    let style = style_cache.resolve(dom, child.node_id);
    let positioned = matches!(
        style.position.as_str(),
        "relative" | "absolute" | "fixed" | "sticky"
    );
    let z = if positioned || parent_is_flex_or_grid {
        style.z_index
    } else {
        None
    };
    match z {
        Some(level) if level < 0 => (0, level),
        Some(level) if level > 0 => (3, level),
        // Stack level 0: positioned `z-index: auto`/0
        // boxes, flex/grid items with `z-index: 0`
        // (`z` is `Some(0)` here), and opacity-created
        // stacking contexts.
        _ if positioned || z.is_some() || style.opacity < 1.0 => (2, 0),
        _ => (1, 0),
    }
}

/// One decoded page image available to paint (M3-52):
/// straight-alpha RGBA pixels at natural size.
#[derive(Debug, Clone, PartialEq)]
pub struct PaintImage {
    /// Natural width in pixels.
    pub width: u32,
    /// Natural height in pixels.
    pub height: u32,
    /// Straight-alpha RGBA bytes, row-major, shared so
    /// repeated references to one image stay one buffer.
    pub rgba: std::sync::Arc<[u8]>,
}

/// Images available to one paint pass, keyed by (resolved
/// absolute URL, the referring element's `integrity`
/// attribute verbatim, `""` for CSS backgrounds): the
/// caller (renderer) resolves `<img src>` and CSS
/// `background-image` references against the document URL
/// before fetching, and paint resolves the same way against
/// the document base it is given. Keying by integrity too
/// keeps a bad-integrity element from drawing an image
/// another element fetched cleanly (review round 2).
pub type ImageStore = std::collections::HashMap<(String, String), PaintImage>;

/// Paint engine that builds display lists from layout trees.
pub struct PaintEngine;

impl PaintEngine {
    /// Create a new paint engine.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Build a retained display list from a layout tree,
    /// the DOM it was laid out from, and the stylesheet
    /// the layout resolved against.
    ///
    /// The walk never fails on well-formed input today
    /// (layout errors surface from Gyre, not paint); the
    /// `Result` keeps the original seam for future
    /// fallible paint inputs such as image decoding.
    pub fn paint(
        &self,
        dom: &Dom,
        layout: &LayoutNode,
        stylesheet: &Stylesheet,
    ) -> Result<DisplayList> {
        self.paint_with_images(dom, layout, stylesheet, "", &ImageStore::new())
    }

    /// Like [`Self::paint`], with decoded page images
    /// available for `<img>` content and CSS
    /// `background-image` (M3-52). `base_url` is the
    /// document URL relative references resolve against;
    /// `images` is keyed by resolved absolute URL. With an
    /// empty store this paints exactly as [`Self::paint`]
    /// (alt text still draws for `<img>`).
    pub fn paint_with_images(
        &self,
        dom: &Dom,
        layout: &LayoutNode,
        stylesheet: &Stylesheet,
        base_url: &str,
        images: &ImageStore,
    ) -> Result<DisplayList> {
        self.paint_with_images_and_forms(
            dom,
            layout,
            stylesheet,
            base_url,
            images,
            &FormState::default(),
        )
    }

    /// Like [`Self::paint_with_images`], with live form
    /// state (M3-55): edited values, checkedness,
    /// selections, focus and caret for form controls.
    /// The default state paints initial DOM values with
    /// nothing focused.
    pub fn paint_with_images_and_forms(
        &self,
        dom: &Dom,
        layout: &LayoutNode,
        stylesheet: &Stylesheet,
        base_url: &str,
        images: &ImageStore,
        forms: &FormState,
    ) -> Result<DisplayList> {
        // One memoised resolver for the whole pass (M3-86):
        // paint re-resolves every element once here, and
        // the cache folds each ancestor chain once instead
        // of once per element.
        let mut style_cache = spiral_gyre::StyleCache::new(stylesheet);
        let painted = self.paint_node(
            dom,
            layout,
            TextStyle::default(),
            base_url,
            images,
            forms,
            &mut style_cache,
        );
        let mut ops = painted.ops;
        ops.extend(painted.escaped);
        Ok(DisplayList { ops })
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_node(
        &self,
        dom: &Dom,
        node: &LayoutNode,
        inherited: TextStyle,
        base_url: &str,
        images: &ImageStore,
        forms: &FormState,
        style_cache: &mut spiral_gyre::StyleCache<'_>,
    ) -> PaintOut {
        match dom.get_node(node.node_id) {
            Some(Node::Text(_)) => {
                let color = inherited.color.unwrap_or(Color::BLACK);
                if color.a <= 0.0 {
                    return PaintOut::empty();
                }
                PaintOut {
                    ops: node
                        .lines
                        .iter()
                        .map(|line| RenderOp::DrawText {
                            x: line.x,
                            y: line.y,
                            text: line.text.clone(),
                            font_size: line.font_size,
                            // The element walk's resolved font is
                            // authoritative (it folds the cascade
                            // through styled ancestors); the line's
                            // measured font covers text with no
                            // styled ancestor.
                            font: inherited.font.unwrap_or(line.font),
                            color,
                        })
                        .collect(),
                    escaped: Vec::new(),
                }
            }
            Some(Node::Element(_)) => {
                let style = style_cache.resolve(dom, node.node_id);
                if style.display == "none" {
                    return PaintOut::empty();
                }
                let own_color = style.color.as_ref().and_then(css_color);
                let text_color = own_color.or(inherited.color);
                let effective = text_color.unwrap_or(Color::BLACK);
                let layer = style.opacity < 1.0;
                let mut ops: Vec<RenderOp> = Vec::new();
                let mut escaped: Vec<RenderOp> = Vec::new();
                if layer {
                    ops.push(RenderOp::PushLayer {
                        opacity: style.opacity,
                    });
                }
                self.paint_background(&node.box_model, &style, &mut ops);
                self.paint_background_image(&node.box_model, &style, base_url, images, &mut ops);
                self.paint_borders(&node.box_model, &style, effective, &mut ops);
                self.paint_replaced_content(
                    dom, node, &style, effective, base_url, images, &mut ops,
                );
                self.paint_form_control(dom, node, &style, effective, forms, &mut ops);
                let child_style = TextStyle {
                    color: text_color,
                    font: Some(style.text_font()),
                };
                // Input/select/textarea contents are painted
                // by paint_form_control from live state, never
                // as laid-out children (M3-55).
                let skip_children = dom.get_tag(node.node_id).is_some_and(|tag| {
                    ["input", "select", "textarea"]
                        .iter()
                        .any(|t| tag.eq_ignore_ascii_case(t))
                });
                if !skip_children {
                    // Overflow clipping (M3-13): when
                    // either axis is not `visible`, the
                    // computed value of the other axis
                    // also clips (CSS Overflow 3: a
                    // `visible` axis paired with a
                    // non-visible one computes to
                    // `auto`), so descendants paint
                    // into a `Clip` at the padding box.
                    // `fixed` descendants escape the
                    // clip instead (M3-78; see the
                    // module docs): their painting
                    // propagates up in `escaped`.
                    let clips = style.overflow_x != "visible" || style.overflow_y != "visible";
                    let container_is_flex_or_grid = matches!(
                        style.display.as_str(),
                        "flex" | "inline-flex" | "grid" | "inline-grid"
                    );
                    let mut clip_inner: Vec<RenderOp> = Vec::new();
                    for child in ordered_children(dom, node, container_is_flex_or_grid, style_cache)
                    {
                        let child_out = self.paint_node(
                            dom,
                            child,
                            child_style,
                            base_url,
                            images,
                            forms,
                            style_cache,
                        );
                        if clips {
                            clip_inner.extend(child_out.ops);
                        } else {
                            ops.extend(child_out.ops);
                        }
                        escaped.extend(child_out.escaped);
                    }
                    if clips && !clip_inner.is_empty() {
                        let bm = &node.box_model;
                        let rect = PaintRect::new(
                            bm.content.x - bm.padding.left,
                            bm.content.y - bm.padding.top,
                            bm.content.width + bm.padding.left + bm.padding.right,
                            bm.content.height + bm.padding.top + bm.padding.bottom,
                        );
                        // An empty padding box can show nothing:
                        // skip the descendants entirely rather than
                        // emitting a zero-area Clip (a fractional
                        // origin would rasterise to a 1px sliver).
                        // Escaped (fixed) descendants still paint.
                        if !rect.is_empty() {
                            ops.push(RenderOp::Clip {
                                x: rect.x,
                                y: rect.y,
                                width: rect.width,
                                height: rect.height,
                                ops: clip_inner,
                            });
                        }
                    }
                }
                if layer && !escaped.is_empty() {
                    // Fixed descendants escape overflow
                    // clips, but not this opacity group:
                    // wrap their escaped painting in this
                    // layer so ancestor transparency still
                    // applies. The wrapped ops keep their
                    // `escaped` status, so clips above this
                    // element still do not clip them.
                    let mut wrapped = Vec::with_capacity(escaped.len() + 2);
                    wrapped.push(RenderOp::PushLayer {
                        opacity: style.opacity,
                    });
                    wrapped.extend(escaped);
                    wrapped.push(RenderOp::PopLayer);
                    escaped = wrapped;
                }
                if layer {
                    ops.push(RenderOp::PopLayer);
                }
                let out = PaintOut { ops, escaped };
                if style.position == "fixed" {
                    out.escaped_all()
                } else {
                    out
                }
            }
            _ => {
                // Document, comment and unresolvable
                // nodes paint nothing themselves; their
                // laid-out children still paint.
                let mut out = PaintOut::empty();
                for child in ordered_children(dom, node, false, style_cache) {
                    let child_out = self.paint_node(
                        dom,
                        child,
                        inherited,
                        base_url,
                        images,
                        forms,
                        style_cache,
                    );
                    out.ops.extend(child_out.ops);
                    out.escaped.extend(child_out.escaped);
                }
                out
            }
        }
    }

    fn paint_background(
        &self,
        bm: &spiral_gyre::BoxModel,
        style: &ResolvedStyle,
        ops: &mut Vec<RenderOp>,
    ) {
        let Some(color) = style.background_color.as_ref().and_then(css_color) else {
            return;
        };
        if color.a <= 0.0 {
            return;
        }
        let rect = border_box(bm);
        if rect.is_empty() {
            return;
        }
        ops.push(RenderOp::FillRect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            color,
        });
    }

    /// `background-image` (M3-52): one tile at natural
    /// size from the padding-box origin, clipped to the
    /// padding box. Repeat/size/position land with M3-13.
    fn paint_background_image(
        &self,
        bm: &spiral_gyre::BoxModel,
        style: &ResolvedStyle,
        base_url: &str,
        images: &ImageStore,
        ops: &mut Vec<RenderOp>,
    ) {
        let Some(raw) = style.background_image.as_deref() else {
            return;
        };
        let Some(image) = resolve_paint_image(raw, base_url, images, "") else {
            return;
        };
        if image.width == 0 || image.height == 0 {
            return;
        }
        let rect = PaintRect::new(
            bm.content.x - bm.padding.left,
            bm.content.y - bm.padding.top,
            bm.content.width + bm.padding.left + bm.padding.right,
            bm.content.height + bm.padding.top + bm.padding.bottom,
        );
        if rect.is_empty() {
            return;
        }
        ops.push(RenderOp::Clip {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            ops: vec![RenderOp::DrawImage {
                x: rect.x,
                y: rect.y,
                width: image.width as f32,
                height: image.height as f32,
                data: image.rgba.clone(),
                img_width: image.width,
                img_height: image.height,
            }],
        });
    }

    /// Replaced `<img>` content (M3-52): the image scaled
    /// into the content box, or its `alt` text when no
    /// image is available for its `src`.
    #[allow(clippy::too_many_arguments)]
    fn paint_replaced_content(
        &self,
        dom: &Dom,
        node: &LayoutNode,
        style: &ResolvedStyle,
        effective: Color,
        base_url: &str,
        images: &ImageStore,
        ops: &mut Vec<RenderOp>,
    ) {
        if !dom
            .get_tag(node.node_id)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("img"))
        {
            return;
        }
        let content = node.box_model.content;
        let src = dom.get_attribute(node.node_id, "src").unwrap_or_default();
        let integrity = dom
            .get_attribute(node.node_id, "integrity")
            .unwrap_or_default();
        if let Some(image) = resolve_paint_image(src, base_url, images, integrity) {
            if content.width > 0.0 && content.height > 0.0 {
                ops.push(RenderOp::DrawImage {
                    x: content.x,
                    y: content.y,
                    width: content.width,
                    height: content.height,
                    data: image.rgba.clone(),
                    img_width: image.width,
                    img_height: image.height,
                });
            }
            return;
        }
        let alt = dom.get_attribute(node.node_id, "alt").unwrap_or_default();
        if !alt.trim().is_empty() && effective.a > 0.0 {
            ops.push(RenderOp::DrawText {
                x: content.x,
                y: content.y,
                text: alt.to_string(),
                font_size: style.font_size_px(),
                font: style.text_font(),
                color: effective,
            });
        }
    }

    /// Form controls (M3-55): fields draw their live
    /// [`FormState`] value (passwords masked), checkboxes
    /// and radios their checkedness, selects their
    /// selected label, textareas wrapped lines, input
    /// buttons their labels, and the focused control a
    /// focus ring. `<button>` labels come from its
    /// laid-out children as ordinary text.
    #[inline(never)]
    fn paint_form_control(
        &self,
        dom: &Dom,
        node: &LayoutNode,
        style: &ResolvedStyle,
        effective: Color,
        forms: &FormState,
        ops: &mut Vec<RenderOp>,
    ) {
        let Some(kind) = spiral_gyre::control_kind(dom, node.node_id) else {
            return;
        };
        if kind == spiral_gyre::ControlKind::Hidden {
            return;
        }
        let bm = &node.box_model;
        let rect = border_box(bm);
        if rect.is_empty() {
            return;
        }
        let font = style.text_font();
        let font_size = style.font_size_px();
        let focused = forms.focused == Some(node.node_id);
        let is_input = dom
            .get_tag(node.node_id)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("input"));
        // Opaque surface when the author gave none (the
        // usual field look); author borders/backgrounds
        // were already painted by the generic steps.
        let style_bg = style
            .background_color
            .as_ref()
            .and_then(css_color)
            .filter(|c| c.a > 0.0);
        if style_bg.is_none() {
            let bg = if matches!(
                kind,
                spiral_gyre::ControlKind::Submit | spiral_gyre::ControlKind::Button
            ) {
                Color {
                    r: 239,
                    g: 239,
                    b: 239,
                    a: 1.0,
                }
            } else {
                Color {
                    r: 255,
                    g: 255,
                    b: 255,
                    a: 1.0,
                }
            };
            ops.push(RenderOp::FillRect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                color: bg,
            });
        }
        if bm.border.top <= 0.0
            && bm.border.right <= 0.0
            && bm.border.bottom <= 0.0
            && bm.border.left <= 0.0
        {
            ops.push(RenderOp::StrokeRect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                color: Color {
                    r: 118,
                    g: 118,
                    b: 118,
                    a: 1.0,
                },
                stroke_width: 1.0,
            });
        }
        let content = bm.content;
        let text_y = content.y + ((content.height - font_size) / 2.0).max(0.0);
        let draw_text = |ops: &mut Vec<RenderOp>, x: f32, y: f32, text: &str, size: f32| {
            if !text.is_empty() && effective.a > 0.0 {
                ops.push(RenderOp::DrawText {
                    x,
                    y,
                    text: text.to_string(),
                    font_size: size,
                    font,
                    color: effective,
                });
            }
        };
        match kind {
            spiral_gyre::ControlKind::Text | spiral_gyre::ControlKind::Password => {
                let value = forms.value(dom, node.node_id);
                let display = if kind == spiral_gyre::ControlKind::Password {
                    "•".repeat(value.chars().count())
                } else {
                    value.chars().filter(|c| *c != '\n' && *c != '\r').collect()
                };
                draw_text(ops, content.x, text_y, &display, font_size);
                if focused {
                    let prefix: String = display.chars().take(forms.caret).collect();
                    let caret_x =
                        content.x + spiral_gyre::fonts::shaped_width_px(&prefix, font, font_size);
                    ops.push(RenderOp::FillRect {
                        x: caret_x,
                        y: text_y,
                        width: (font_size * 0.08).max(1.0),
                        height: font_size,
                        color: effective,
                    });
                }
            }
            spiral_gyre::ControlKind::Textarea => {
                let value = forms.value(dom, node.node_id);
                let line_height = font_size * 1.25;
                let lines = wrap_control_lines(&value, font, font_size, content.width);
                let visible = ((content.height / line_height).floor() as usize).max(1);
                for (row, line) in lines.iter().take(visible).enumerate() {
                    // Suppress the line the caret sits on
                    // past the visible rows (subset: no
                    // textarea scrolling).
                    draw_text(
                        ops,
                        content.x,
                        content.y + row as f32 * line_height + (line_height - font_size) / 2.0,
                        line,
                        font_size,
                    );
                }
                if focused {
                    let caret = caret_line_offset(
                        &value,
                        forms.caret,
                        font,
                        font_size,
                        content.width,
                        visible,
                    );
                    if let Some((row, offset)) = caret {
                        let row_y =
                            content.y + row as f32 * line_height + (line_height - font_size) / 2.0;
                        ops.push(RenderOp::FillRect {
                            x: content.x + offset,
                            y: row_y,
                            width: (font_size * 0.08).max(1.0),
                            height: font_size,
                            color: effective,
                        });
                    }
                }
            }
            spiral_gyre::ControlKind::Checkbox => {
                if forms.is_checked(dom, node.node_id) {
                    let tick = "×";
                    let tick_w = spiral_gyre::fonts::shaped_width_px(tick, font, font_size);
                    draw_text(
                        ops,
                        rect.x + (rect.width - tick_w) / 2.0,
                        rect.y + (rect.height - font_size) / 2.0,
                        tick,
                        font_size,
                    );
                }
            }
            spiral_gyre::ControlKind::Radio => {
                let ring_size = font_size * 1.3;
                let ring_w = spiral_gyre::fonts::shaped_width_px("○", font, ring_size);
                draw_text(
                    ops,
                    rect.x + (rect.width - ring_w) / 2.0,
                    rect.y + (rect.height - ring_size) / 2.0,
                    "○",
                    ring_size,
                );
                if forms.is_checked(dom, node.node_id) {
                    let dot_size = font_size * 0.7;
                    let dot_w = spiral_gyre::fonts::shaped_width_px("●", font, dot_size);
                    draw_text(
                        ops,
                        rect.x + (rect.width - dot_w) / 2.0,
                        rect.y + (rect.height - dot_size) / 2.0,
                        "●",
                        dot_size,
                    );
                }
            }
            spiral_gyre::ControlKind::Select => {
                let label = forms.selected_label(dom, node.node_id);
                draw_text(ops, content.x, text_y, &label, font_size);
                let arrow_w = spiral_gyre::fonts::shaped_width_px("▾", font, font_size);
                draw_text(
                    ops,
                    rect.x + rect.width - arrow_w - 2.0,
                    text_y,
                    "▾",
                    font_size,
                );
            }
            spiral_gyre::ControlKind::Submit | spiral_gyre::ControlKind::Button => {
                // Input buttons carry their label in `value`;
                // `<button>` labels paint as ordinary children.
                if is_input {
                    let mut label = forms.value(dom, node.node_id);
                    if label.is_empty() && kind == spiral_gyre::ControlKind::Submit {
                        label = "Submit".to_string();
                    }
                    let label_w = spiral_gyre::fonts::shaped_width_px(&label, font, font_size);
                    draw_text(
                        ops,
                        rect.x + ((rect.width - label_w) / 2.0).max(0.0),
                        text_y,
                        &label,
                        font_size,
                    );
                }
            }
            spiral_gyre::ControlKind::Hidden => {}
        }
        if focused {
            ops.push(RenderOp::StrokeRect {
                x: rect.x - 2.0,
                y: rect.y - 2.0,
                width: rect.width + 4.0,
                height: rect.height + 4.0,
                color: Color {
                    r: 0,
                    g: 90,
                    b: 200,
                    a: 1.0,
                },
                stroke_width: 2.0,
            });
        }
    }

    fn paint_borders(
        &self,
        bm: &spiral_gyre::BoxModel,
        style: &ResolvedStyle,
        current_color: Color,
        ops: &mut Vec<RenderOp>,
    ) {
        let border = bm.border;
        if border.top <= 0.0 && border.right <= 0.0 && border.bottom <= 0.0 && border.left <= 0.0 {
            return;
        }
        let bb = border_box(bm);
        if bb.is_empty() {
            return;
        }
        let strip =
            |side: BorderSide, x: f32, y: f32, width: f32, height: f32, ops: &mut Vec<RenderOp>| {
                let color = style
                    .border_color(side)
                    .as_ref()
                    .and_then(css_color)
                    .filter(|c| c.a > 0.0)
                    .unwrap_or(current_color);
                if color.a <= 0.0 || width <= 0.0 || height <= 0.0 {
                    return;
                }
                ops.push(RenderOp::FillRect {
                    x,
                    y,
                    width,
                    height,
                    color,
                });
            };
        strip(BorderSide::Top, bb.x, bb.y, bb.width, border.top, ops);
        strip(
            BorderSide::Bottom,
            bb.x,
            bb.bottom() - border.bottom,
            bb.width,
            border.bottom,
            ops,
        );
        strip(
            BorderSide::Left,
            bb.x,
            bb.y + border.top,
            border.left,
            bb.height - border.top - border.bottom,
            ops,
        );
        strip(
            BorderSide::Right,
            bb.right() - border.right,
            bb.y + border.top,
            border.right,
            bb.height - border.top - border.bottom,
            ops,
        );
    }
}

/// Look up a page image by resolving a possibly-relative
/// reference against the document base URL — the same
/// resolution the fetcher applied, so keys match.
fn resolve_paint_image<'a>(
    raw: &str,
    base_url: &str,
    images: &'a ImageStore,
    integrity: &str,
) -> Option<&'a PaintImage> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let resolved = match spiral_core::Url::parse(base_url) {
        Ok(base) => spiral_core::Url::parse_with_base(raw, &base).ok()?,
        Err(_) => spiral_core::Url::parse(raw).ok()?,
    };
    images.get(&(resolved.as_str(), integrity.to_string()))
}

/// Greedy word wrap for `<textarea>` painting (M3-55):
/// shaped widths from Gyre's bundled faces, paragraphs
/// split on `\n`, runs of whitespace collapsed to single
/// spaces (the layout engine's collapsing subset).
fn wrap_control_lines(
    text: &str,
    font: spiral_gyre::TextFont,
    font_size: f32,
    width: f32,
) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let words: Vec<&str> = paragraph.split_whitespace().collect();
        if words.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        for word in words {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if !current.is_empty()
                && spiral_gyre::fonts::shaped_width_px(&candidate, font, font_size) > width
            {
                lines.push(current);
                current = word.to_string();
            } else {
                current = candidate;
            }
        }
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Caret (row, x offset) for `caret` (a char index) in a
/// wrapped textarea value, if the caret's row is visible.
fn caret_line_offset(
    value: &str,
    caret: usize,
    font: spiral_gyre::TextFont,
    font_size: f32,
    width: f32,
    visible_rows: usize,
) -> Option<(usize, f32)> {
    let byte = value
        .char_indices()
        .nth(caret)
        .map(|(index, _)| index)
        .unwrap_or(value.len());
    let lines = wrap_control_lines(&value[..byte], font, font_size, width);
    let row = lines.len() - 1;
    if row >= visible_rows {
        return None;
    }
    let offset = spiral_gyre::fonts::shaped_width_px(&lines[row], font, font_size);
    Some((row, offset))
}

/// Border box of a laid-out box: the content box grown
/// by padding and borders. Backgrounds paint to this
/// rectangle (the CSS default `background-clip:
/// border-box`), and border strips cover its edges.
fn border_box(bm: &spiral_gyre::BoxModel) -> PaintRect {
    PaintRect::new(
        bm.content.x - bm.padding.left - bm.border.left,
        bm.content.y - bm.padding.top - bm.border.top,
        bm.content.width + bm.padding.left + bm.padding.right + bm.border.left + bm.border.right,
        bm.content.height + bm.padding.top + bm.padding.bottom + bm.border.top + bm.border.bottom,
    )
}

impl Default for PaintEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_gyre::{BoxModel, EdgeSizes, LayoutDimensions, LayoutEngine, TextLine};

    fn dims(x: f32, y: f32, width: f32, height: f32) -> LayoutDimensions {
        LayoutDimensions {
            x,
            y,
            width,
            height,
        }
    }

    fn edges(all: f32) -> EdgeSizes {
        EdgeSizes {
            top: all,
            right: all,
            bottom: all,
            left: all,
        }
    }

    /// DOM `div(style) > text(content)` plus a matching
    /// hand-laid-out layout tree, for paint tests that
    /// do not need Gyre itself. Returns the layout root.
    fn styled_tree(
        style_attr: &str,
        text: &str,
        div_box: BoxModel,
        text_box: BoxModel,
    ) -> (Dom, LayoutNode, Stylesheet) {
        let mut dom = Dom::new();
        let root = dom.root;
        let div = dom.create_element("div");
        dom.append_child(root, div).unwrap();
        if !style_attr.is_empty() {
            dom.set_attribute(div, "style", style_attr).unwrap();
        }
        let text_id = dom.create_text(text);
        dom.append_child(div, text_id).unwrap();
        let layout = LayoutNode {
            node_id: root,
            box_model: BoxModel::default(),
            children: vec![LayoutNode {
                node_id: div,
                box_model: div_box,
                children: vec![LayoutNode {
                    node_id: text_id,
                    lines: (!text.is_empty())
                        .then(|| TextLine {
                            x: text_box.content.x,
                            y: text_box.content.y,
                            font_size: 16.0,
                            font: spiral_gyre::TextFont::default(),
                            text: text.to_string(),
                        })
                        .into_iter()
                        .collect(),
                    box_model: text_box,
                    children: Vec::new(),
                }],
                lines: Vec::new(),
            }],
            lines: Vec::new(),
        };
        (dom, layout, Stylesheet { rules: Vec::new() })
    }

    #[test]
    fn paint_empty_layout() {
        let dom = Dom::new();
        let layout = LayoutNode {
            node_id: dom.root,
            box_model: BoxModel::default(),
            children: Vec::new(),
            lines: Vec::new(),
        };
        let list = PaintEngine::new()
            .paint(&dom, &layout, &Stylesheet { rules: Vec::new() })
            .unwrap();
        assert!(list.ops.is_empty());
    }

    #[test]
    fn background_and_text_from_styles() {
        let (dom, layout, sheet) = styled_tree(
            "background-color: #ff0000; color: #0000ff; font-size: 20px",
            "Hi",
            BoxModel {
                content: dims(5.0, 6.0, 50.0, 20.0),
                padding: edges(2.0),
                border: edges(1.0),
                ..BoxModel::default()
            },
            BoxModel {
                content: dims(8.0, 9.0, 30.0, 20.0),
                ..BoxModel::default()
            },
        );
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        // Background covers the border box:
        // (5-2-1, 6-2-1) with size 50+4+2 x 20+4+2.
        assert_eq!(
            list.ops[0],
            RenderOp::FillRect {
                x: 2.0,
                y: 3.0,
                width: 56.0,
                height: 26.0,
                color: Color {
                    r: 255,
                    g: 0,
                    b: 0,
                    a: 1.0
                },
            }
        );
        // Border widths are 1 but no border colour was
        // declared, so strips use currentColor (blue).
        let blue_strips = list
            .ops
            .iter()
            .filter(|op| matches!(op, RenderOp::FillRect { color, .. } if color.b == 255))
            .count();
        assert_eq!(blue_strips, 4);
        // Text inherits the div's colour; its font size is layout's.
        assert_eq!(
            list.ops.last(),
            Some(&RenderOp::DrawText {
                x: 8.0,
                y: 9.0,
                text: "Hi".to_string(),
                font_size: 16.0,
                font: spiral_gyre::TextFont::default(),
                color: Color {
                    r: 0,
                    g: 0,
                    b: 255,
                    a: 1.0
                },
            })
        );
    }

    #[test]
    fn border_strips_use_shorthand_colour() {
        let (dom, layout, sheet) = styled_tree(
            "border: 3px solid #00ff00",
            "",
            BoxModel {
                content: dims(10.0, 10.0, 20.0, 20.0),
                border: edges(3.0),
                ..BoxModel::default()
            },
            BoxModel::default(),
        );
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        assert_eq!(list.ops.len(), 4);
        assert_eq!(
            list.ops[0],
            RenderOp::FillRect {
                x: 7.0,
                y: 7.0,
                width: 26.0,
                height: 3.0,
                color: Color {
                    r: 0,
                    g: 255,
                    b: 0,
                    a: 1.0
                },
            }
        );
        assert_eq!(
            list.ops[1],
            RenderOp::FillRect {
                x: 7.0,
                y: 30.0,
                width: 26.0,
                height: 3.0,
                color: Color {
                    r: 0,
                    g: 255,
                    b: 0,
                    a: 1.0
                },
            }
        );
    }

    #[test]
    fn border_defaults_to_text_colour() {
        let (dom, layout, sheet) = styled_tree(
            "color: #ff0000; border: 2px solid",
            "",
            BoxModel {
                content: dims(0.0, 0.0, 10.0, 10.0),
                border: edges(2.0),
                ..BoxModel::default()
            },
            BoxModel::default(),
        );
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        assert_eq!(list.ops.len(), 4);
        assert!(list.ops.iter().all(|op| matches!(
            op,
            RenderOp::FillRect { color, .. } if color.r == 255 && color.g == 0 && color.b == 0
        )));
    }

    #[test]
    fn opacity_wraps_subtree_in_layer() {
        let (dom, layout, sheet) = styled_tree(
            "opacity: 0.5",
            "Faded",
            BoxModel {
                content: dims(0.0, 0.0, 50.0, 20.0),
                ..BoxModel::default()
            },
            BoxModel {
                content: dims(0.0, 0.0, 50.0, 16.0),
                ..BoxModel::default()
            },
        );
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        assert_eq!(list.ops[0], RenderOp::PushLayer { opacity: 0.5 });
        assert_eq!(list.ops.last(), Some(&RenderOp::PopLayer));
        assert!(matches!(
            &list.ops[1],
            RenderOp::DrawText { text, .. } if text == "Faded"
        ));
    }

    #[test]
    fn overflow_clips_descendants_to_padding_box() {
        // Padding box of the div: content (10,10,50x20)
        // grown by 5px padding on every side, borders
        // excluded — (5, 5, 60x30).
        let (dom, layout, sheet) = styled_tree(
            "overflow: hidden",
            "Hi",
            BoxModel {
                content: dims(10.0, 10.0, 50.0, 20.0),
                padding: edges(5.0),
                border: edges(1.0),
                ..BoxModel::default()
            },
            BoxModel {
                content: dims(15.0, 15.0, 30.0, 20.0),
                ..BoxModel::default()
            },
        );
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        // Four border strips paint first (the 1px border
        // sits outside the clip rect); the text is inside.
        assert_eq!(list.ops.len(), 5);
        match &list.ops[4] {
            RenderOp::Clip {
                x,
                y,
                width,
                height,
                ops,
            } => {
                assert_eq!((*x, *y, *width, *height), (5.0, 5.0, 60.0, 30.0));
                assert_eq!(ops.len(), 1);
                assert!(matches!(
                    &ops[0],
                    RenderOp::DrawText { text, .. } if text == "Hi"
                ));
            }
            other => panic!("expected Clip, got {other:?}"),
        }
        // One axis suppressing `visible` clips both axes.
        let (dom, layout, sheet) = styled_tree(
            "overflow-x: hidden",
            "Hi",
            BoxModel {
                content: dims(10.0, 10.0, 50.0, 20.0),
                ..BoxModel::default()
            },
            BoxModel::default(),
        );
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        assert!(
            matches!(&list.ops[0], RenderOp::Clip { .. }),
            "overflow-x alone must clip: {:?}",
            list.ops
        );
        // Visible overflow paints descendants unclipped.
        let (dom, layout, sheet) = styled_tree(
            "",
            "Hi",
            BoxModel {
                content: dims(10.0, 10.0, 50.0, 20.0),
                ..BoxModel::default()
            },
            BoxModel {
                content: dims(15.0, 15.0, 30.0, 20.0),
                ..BoxModel::default()
            },
        );
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        assert!(list
            .ops
            .iter()
            .all(|op| !matches!(op, RenderOp::Clip { .. })));
        assert!(matches!(
            &list.ops[0],
            RenderOp::DrawText { text, .. } if text == "Hi"
        ));
    }

    #[test]
    fn overflow_empty_padding_box_clips_descendants() {
        // `width:0;height:0;overflow:hidden` with no
        // padding: the padding box is empty, so nothing
        // of the child paints — no unclipped extension
        // and no zero-area Clip (which a fractional
        // origin could rasterise as a 1px sliver).
        for origin in [(0.0, 0.0), (10.5, 3.25)] {
            let (dom, layout, sheet) = styled_tree(
                "overflow: hidden",
                "Hi",
                BoxModel {
                    content: dims(origin.0, origin.1, 0.0, 0.0),
                    ..BoxModel::default()
                },
                BoxModel {
                    content: dims(0.0, 0.0, 20.0, 20.0),
                    ..BoxModel::default()
                },
            );
            let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
            assert!(list.ops.is_empty(), "at {origin:?} got {:?}", list.ops);
        }
    }

    #[test]
    fn z_index_orders_positioned_children() {
        // Tree order: red (z 2), blue (z 1), green
        // in-flow, black (z -1). Paint order must be
        // black, green, blue, red (M3-78).
        let mut dom = Dom::new();
        let container = dom.create_element("div");
        dom.append_child(dom.root, container).unwrap();
        dom.set_attribute(
            container,
            "style",
            "position: relative; width: 100px; height: 100px",
        )
        .unwrap();
        for style in [
            "position: absolute; left: 0px; top: 0px; width: 20px; height: 20px; z-index: 2; background-color: #ff0000",
            "position: absolute; left: 0px; top: 0px; width: 20px; height: 20px; z-index: 1; background-color: #0000ff",
            "height: 5px; background-color: #00ff00",
            "position: absolute; left: 0px; top: 0px; width: 20px; height: 20px; z-index: -1; background-color: #000000",
        ] {
            let el = dom.create_element("div");
            dom.append_child(container, el).unwrap();
            dom.set_attribute(el, "style", style).unwrap();
        }
        let sheet = Stylesheet { rules: Vec::new() };
        let layout = LayoutEngine::new(800.0, 600.0)
            .layout(&dom, &sheet)
            .unwrap();
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        let colours: Vec<(u8, u8, u8)> = list
            .ops
            .iter()
            .filter_map(|op| match op {
                RenderOp::FillRect { color, .. } => Some((color.r, color.g, color.b)),
                _ => None,
            })
            .collect();
        assert_eq!(
            colours,
            vec![(0, 0, 0), (0, 255, 0), (0, 0, 255), (255, 0, 0)],
            "ops: {:?}",
            list.ops
        );
    }

    #[test]
    fn fixed_descendant_escapes_overflow_clip() {
        // A fixed box inside an overflow:hidden ancestor
        // paints unclipped (M3-78): its containing block
        // is the viewport, not the ancestor.
        fn red_fill_outside_clip(ops: &[RenderOp]) -> bool {
            ops.iter().any(|op| {
                matches!(op, RenderOp::FillRect { color, .. } if (color.r, color.g, color.b) == (255, 0, 0))
            })
        }
        fn red_fill_inside_clip(ops: &[RenderOp]) -> bool {
            ops.iter().any(|op| match op {
                RenderOp::Clip { ops: inner, .. } => {
                    red_fill_outside_clip(inner) || red_fill_inside_clip(inner)
                }
                RenderOp::Transform { ops: inner, .. } => red_fill_inside_clip(inner),
                _ => false,
            })
        }
        for wrap in [false, true] {
            let mut dom = Dom::new();
            let outer = dom.create_element("div");
            dom.append_child(dom.root, outer).unwrap();
            dom.set_attribute(
                outer,
                "style",
                "overflow: hidden; width: 10px; height: 10px",
            )
            .unwrap();
            let host = if wrap {
                let middle = dom.create_element("div");
                dom.append_child(outer, middle).unwrap();
                middle
            } else {
                outer
            };
            let fixed = dom.create_element("div");
            dom.append_child(host, fixed).unwrap();
            dom.set_attribute(
                fixed,
                "style",
                "position: fixed; left: 50px; top: 60px; width: 20px; height: 20px; background-color: #ff0000",
            )
            .unwrap();
            let sheet = Stylesheet { rules: Vec::new() };
            let layout = LayoutEngine::new(800.0, 600.0)
                .layout(&dom, &sheet)
                .unwrap();
            let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
            assert!(
                red_fill_outside_clip(&list.ops),
                "wrap={wrap}: fixed red must paint unclipped: {:?}",
                list.ops
            );
            assert!(
                !red_fill_inside_clip(&list.ops),
                "wrap={wrap}: fixed red must not sit in a Clip: {:?}",
                list.ops
            );
        }
    }

    #[test]
    fn fixed_descendant_stays_in_opacity_layer() {
        // Escaping an overflow clip must not escape an
        // ancestor opacity group (M3-78 review): the
        // fixed red fill paints between a
        // `PushLayer { 0.5 }` and its `PopLayer`, and
        // outside every `Clip`, in both layouts.
        fn scan(
            ops: &[RenderOp],
            layers: &mut Vec<f32>,
            in_clip: bool,
            found: &mut Vec<(Vec<f32>, bool)>,
        ) {
            for op in ops {
                match op {
                    RenderOp::PushLayer { opacity } => layers.push(*opacity),
                    RenderOp::PopLayer => {
                        layers.pop();
                    }
                    RenderOp::Clip { ops: inner, .. } => {
                        scan(inner, layers, true, found);
                    }
                    RenderOp::Transform { ops: inner, .. } => {
                        scan(inner, layers, in_clip, found);
                    }
                    RenderOp::FillRect { color, .. }
                        if (color.r, color.g, color.b) == (255, 0, 0) =>
                    {
                        found.push((layers.clone(), in_clip));
                    }
                    _ => {}
                }
            }
        }
        // (outer style, middle style): direct opacity
        // parent, and opacity inside a clipping ancestor.
        for (outer_style, middle_style) in [
            ("opacity: 0.5; width: 100px; height: 100px", None),
            (
                "overflow: hidden; width: 10px; height: 10px",
                Some("opacity: 0.5; width: 100px; height: 100px"),
            ),
        ] {
            let mut dom = Dom::new();
            let outer = dom.create_element("div");
            dom.append_child(dom.root, outer).unwrap();
            dom.set_attribute(outer, "style", outer_style).unwrap();
            let host = match middle_style {
                Some(style) => {
                    let middle = dom.create_element("div");
                    dom.append_child(outer, middle).unwrap();
                    dom.set_attribute(middle, "style", style).unwrap();
                    middle
                }
                None => outer,
            };
            let fixed = dom.create_element("div");
            dom.append_child(host, fixed).unwrap();
            dom.set_attribute(
                fixed,
                "style",
                "position: fixed; left: 10px; top: 10px; width: 20px; height: 20px; background-color: #ff0000",
            )
            .unwrap();
            let sheet = Stylesheet { rules: Vec::new() };
            let layout = LayoutEngine::new(800.0, 600.0)
                .layout(&dom, &sheet)
                .unwrap();
            let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
            let mut found = Vec::new();
            scan(&list.ops, &mut Vec::new(), false, &mut found);
            assert_eq!(
                found.len(),
                1,
                "outer={outer_style:?} middle={middle_style:?}: {:?}",
                list.ops
            );
            let (layers, in_clip) = &found[0];
            assert!(
                layers.contains(&0.5),
                "outer={outer_style:?} middle={middle_style:?}: red must sit \
                 inside the 0.5 layer, layers={layers:?}: {:?}",
                list.ops
            );
            assert!(
                !in_clip,
                "outer={outer_style:?} middle={middle_style:?}: red must \
                 escape overflow clips: {:?}",
                list.ops
            );
        }
    }

    #[test]
    fn grid_item_z_index_zero_paints_above_in_flow_sibling() {
        // A grid item with `z-index: 0` creates a
        // stack-level-0 context, so it paints above a
        // later in-flow sibling overlapping it even
        // though it comes first in tree order (M3-78
        // review).
        let mut dom = Dom::new();
        let container = dom.create_element("div");
        dom.append_child(dom.root, container).unwrap();
        dom.set_attribute(
            container,
            "style",
            "display: grid; grid-template-columns: 50px; grid-template-rows: 50px; width: 50px; height: 50px",
        )
        .unwrap();
        for style in [
            "grid-column-start: 1; grid-row-start: 1; background-color: #ff0000; z-index: 0",
            "grid-column-start: 1; grid-row-start: 1; background-color: #0000ff",
        ] {
            let el = dom.create_element("div");
            dom.append_child(container, el).unwrap();
            dom.set_attribute(el, "style", style).unwrap();
        }
        let sheet = Stylesheet { rules: Vec::new() };
        let layout = LayoutEngine::new(800.0, 600.0)
            .layout(&dom, &sheet)
            .unwrap();
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        let colours: Vec<(u8, u8, u8)> = list
            .ops
            .iter()
            .filter_map(|op| match op {
                RenderOp::FillRect { color, .. } => Some((color.r, color.g, color.b)),
                _ => None,
            })
            .filter(|c| *c == (255, 0, 0) || *c == (0, 0, 255))
            .collect();
        assert_eq!(
            colours,
            vec![(0, 0, 255), (255, 0, 0)],
            "in-flow blue must paint before the z-index: 0 red: {:?}",
            list.ops
        );
    }

    #[test]
    fn whitespace_only_text_is_skipped() {
        let (dom, _, sheet) = styled_tree("", "   ", BoxModel::default(), BoxModel::default());
        let layout = LayoutEngine::new(100.0, 100.0)
            .layout(&dom, &sheet)
            .unwrap();
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        assert!(list.ops.is_empty(), "got {:?}", list.ops);
    }

    #[test]
    fn display_none_subtree_is_skipped() {
        let (dom, layout, sheet) = styled_tree(
            "display: none",
            "Hidden",
            BoxModel {
                content: dims(0.0, 0.0, 50.0, 20.0),
                ..BoxModel::default()
            },
            BoxModel {
                content: dims(0.0, 0.0, 50.0, 16.0),
                ..BoxModel::default()
            },
        );
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        assert!(list.ops.is_empty(), "got {:?}", list.ops);
    }

    #[test]
    fn text_is_painted_line_by_line_as_laid_out() {
        let (dom, _, sheet) = styled_tree(
            "font-size: 20px",
            "  Hello\n  paint  ",
            BoxModel::default(),
            BoxModel::default(),
        );
        // 80px holds eight 10px columns, so each word has a line.
        let layout = LayoutEngine::new(80.0, 100.0).layout(&dom, &sheet).unwrap();
        let list = PaintEngine::new().paint(&dom, &layout, &sheet).unwrap();
        let line = |y: f32, text: &str| RenderOp::DrawText {
            x: 0.0,
            y,
            text: text.to_string(),
            font_size: 20.0,
            font: spiral_gyre::TextFont::default(),
            color: Color::BLACK,
        };
        assert_eq!(list.ops, [line(2.5, "Hello"), line(27.5, "paint")]);
    }

    #[test]
    fn paint_rect_normalises_and_rejects_non_finite() {
        let r = PaintRect::new(10.0, 10.0, -4.0, -2.0);
        assert_eq!((r.x, r.y, r.width, r.height), (6.0, 8.0, 4.0, 2.0));
        assert!(PaintRect::new(f32::NAN, 0.0, 5.0, 5.0).is_empty());
        assert!(PaintRect::new(0.0, 0.0, f32::INFINITY, 5.0).is_empty());
    }

    #[test]
    fn paint_rect_geometry() {
        let a = PaintRect::new(0.0, 0.0, 10.0, 10.0);
        let b = PaintRect::new(5.0, 5.0, 10.0, 10.0);
        assert!(a.intersects(b));
        assert_eq!(a.intersection(b), Some(PaintRect::new(5.0, 5.0, 5.0, 5.0)));
        assert_eq!(a.union(b), PaintRect::new(0.0, 0.0, 15.0, 15.0));
        // Edge-touching is not intersection.
        assert!(!a.intersects(PaintRect::new(10.0, 0.0, 5.0, 10.0)));
        // Union with empty is identity.
        assert_eq!(a.union(PaintRect::new(0.0, 0.0, 0.0, 0.0)), a);
    }

    fn fill(x: f32, y: f32, w: f32, h: f32, r: u8) -> RenderOp {
        RenderOp::FillRect {
            x,
            y,
            width: w,
            height: h,
            color: Color {
                r,
                g: 0,
                b: 0,
                a: 1.0,
            },
        }
    }

    #[test]
    fn op_bounds_cover_painters() {
        assert_eq!(
            fill(1.0, 2.0, 3.0, 4.0, 9).bounds(),
            Some(PaintRect::new(1.0, 2.0, 3.0, 4.0))
        );
        assert_eq!(fill(0.0, 0.0, 0.0, 4.0, 9).bounds(), None);
        let stroke = RenderOp::StrokeRect {
            x: 10.0,
            y: 10.0,
            width: 20.0,
            height: 10.0,
            color: Color::BLACK,
            stroke_width: 4.0,
        };
        assert_eq!(stroke.bounds(), Some(PaintRect::new(8.0, 8.0, 24.0, 14.0)));
        let text = RenderOp::DrawText {
            x: 0.0,
            y: 0.0,
            text: "abc".to_string(),
            font_size: 10.0,
            font: spiral_gyre::TextFont::default(),
            color: Color::BLACK,
        };
        let b = text.bounds().unwrap();
        assert!(b.width >= 3.0 * 6.0 / 7.0 * 10.0, "width {b:?}");
        // Outline extent (M3-57 review rounds 1-2): bounds
        // must cover ascent+descent past the 1em band and
        // negative left bearings, or tile filtering clips
        // descenders and J-hooks at tile boundaries.
        assert!(
            b.height > 12.0 && b.y < 0.0 && b.x < 0.0,
            "text bounds must exceed the old 1em box on every side: {b:?}"
        );
        // At 100px the mono bounds bottom must clear the
        // measured ink bottom of deep glyphs (Ģ/˰ ink to
        // ~121px at 100px in round 2's scan; old bounds
        // ended at 117.4).
        let deep = RenderOp::DrawText {
            x: 0.0,
            y: 0.0,
            text: "abc".to_string(),
            font_size: 100.0,
            font: spiral_gyre::TextFont {
                family: spiral_gyre::GenericFamily::Mono,
                ..spiral_gyre::TextFont::default()
            },
            color: Color::BLACK,
        };
        let db = deep.bounds().expect("deep text bounds");
        assert!(
            db.bottom() >= 122.0 && db.x <= -100.0,
            "100px mono bounds must cover ink extent and left bearings: {db:?}"
        );
        let moved = RenderOp::Transform {
            matrix: [1.0, 0.0, 0.0, 1.0, 100.0, 50.0],
            ops: vec![fill(0.0, 0.0, 10.0, 10.0, 1)],
        };
        assert_eq!(
            moved.bounds(),
            Some(PaintRect::new(100.0, 50.0, 10.0, 10.0))
        );
        assert_eq!(RenderOp::PushLayer { opacity: 1.0 }.bounds(), None);
        assert_eq!(RenderOp::PopLayer.bounds(), None);
    }

    #[test]
    fn display_list_bounds_union_ops() {
        let list = DisplayList::new(vec![
            fill(0.0, 0.0, 10.0, 10.0, 1),
            fill(20.0, 5.0, 10.0, 10.0, 2),
        ]);
        assert_eq!(list.bounds(), Some(PaintRect::new(0.0, 0.0, 30.0, 15.0)));
        assert!(DisplayList::new(Vec::new()).bounds().is_none());
        assert!(DisplayList::new(Vec::new()).is_empty());
    }

    #[test]
    fn sublist_filters_by_tile_and_keeps_layers() {
        let list = DisplayList::new(vec![
            fill(0.0, 0.0, 10.0, 10.0, 1),
            fill(100.0, 100.0, 10.0, 10.0, 2),
            RenderOp::PushLayer { opacity: 0.5 },
            fill(200.0, 200.0, 10.0, 10.0, 3),
            RenderOp::PopLayer,
            RenderOp::Clip {
                x: 0.0,
                y: 0.0,
                width: 50.0,
                height: 50.0,
                ops: vec![fill(300.0, 300.0, 10.0, 10.0, 4)],
            },
        ]);
        let tile = list.sublist_for_rect(PaintRect::new(0.0, 0.0, 50.0, 50.0));
        // Only the first fill paints into this tile; the
        // layer pair survives (its content is elsewhere),
        // and the clip drops because its only child is
        // outside the tile.
        assert_eq!(
            tile.ops,
            vec![
                fill(0.0, 0.0, 10.0, 10.0, 1),
                RenderOp::PushLayer { opacity: 0.5 },
                RenderOp::PopLayer,
            ]
        );
        let inner = list.sublist_for_rect(PaintRect::new(200.0, 200.0, 50.0, 50.0));
        assert!(inner
            .ops
            .iter()
            .any(|op| matches!(op, RenderOp::FillRect { x: 200.0, .. })));
    }

    #[test]
    fn sublist_filters_transform_children_in_child_space() {
        // Child paints at (0,0) in its own space; the
        // transform moves it to (100,100). A tile at
        // the destination must keep the child even
        // though the child-space rect misses the tile.
        let list = DisplayList::new(vec![RenderOp::Transform {
            matrix: [1.0, 0.0, 0.0, 1.0, 100.0, 100.0],
            ops: vec![fill(0.0, 0.0, 20.0, 20.0, 7)],
        }]);
        let kept = list.sublist_for_rect(PaintRect::new(110.0, 110.0, 10.0, 10.0));
        assert_eq!(kept.ops, list.ops);
        let dropped = list.sublist_for_rect(PaintRect::new(0.0, 0.0, 10.0, 10.0));
        assert!(dropped.ops.is_empty(), "got {:?}", dropped.ops);
    }

    #[test]
    fn diff_bounds_reports_changed_suffix() {
        let a = DisplayList::new(vec![
            fill(0.0, 0.0, 10.0, 10.0, 1),
            fill(20.0, 0.0, 10.0, 10.0, 2),
        ]);
        assert_eq!(a.diff_bounds(&a.clone()), None);
        let b = DisplayList::new(vec![
            fill(0.0, 0.0, 10.0, 10.0, 1),
            fill(20.0, 0.0, 10.0, 10.0, 9),
        ]);
        // The first op is identical, so only the changed
        // second op's bounds are dirty.
        assert_eq!(
            a.diff_bounds(&b),
            Some(PaintRect::new(20.0, 0.0, 10.0, 10.0))
        );
        // Appending ops dirties exactly the appended ops.
        let mut c = a.clone();
        c.ops.push(fill(100.0, 100.0, 5.0, 5.0, 3));
        assert_eq!(
            c.diff_bounds(&a),
            Some(PaintRect::new(100.0, 100.0, 5.0, 5.0))
        );
    }

    #[test]
    fn dirty_region_accumulates() {
        let mut region = DirtyRegion::new();
        assert!(region.is_empty());
        region.mark(PaintRect::new(0.0, 0.0, 0.0, 0.0));
        assert!(region.is_empty(), "empty rects must be ignored");
        region.mark(PaintRect::new(0.0, 0.0, 10.0, 10.0));
        region.mark(PaintRect::new(20.0, 20.0, 10.0, 10.0));
        assert!(region.intersects(PaintRect::new(5.0, 5.0, 2.0, 2.0)));
        assert!(!region.intersects(PaintRect::new(40.0, 40.0, 2.0, 2.0)));
        assert_eq!(region.bounds(), Some(PaintRect::new(0.0, 0.0, 30.0, 30.0)));
        let taken = region.take();
        assert_eq!(taken.len(), 2);
        assert!(region.is_empty());
        region.mark(PaintRect::new(1.0, 1.0, 1.0, 1.0));
        region.clear();
        assert!(region.is_empty());
    }

    #[test]
    fn img_paints_image_or_alt_text() {
        let mut dom = Dom::new();
        let body = dom.create_element("body");
        dom.append_child(dom.root, body).unwrap();
        let img = dom.create_element("img");
        dom.append_child(body, img).unwrap();
        dom.set_attribute(img, "src", "/red.png").unwrap();
        let img2 = dom.create_element("img");
        dom.append_child(body, img2).unwrap();
        dom.set_attribute(img2, "src", "/missing.png").unwrap();
        dom.set_attribute(img2, "alt", "Missing").unwrap();
        let sheet = Stylesheet { rules: Vec::new() };
        let mut sizes = std::collections::HashMap::new();
        sizes.insert(img, (8, 8));
        let layout = LayoutEngine::new(200.0, 100.0)
            .layout_with_image_sizes(&dom, &sheet, &sizes)
            .unwrap();
        let mut store = ImageStore::new();
        store.insert(
            ("http://x/red.png".to_string(), String::new()),
            PaintImage {
                width: 8,
                height: 8,
                rgba: std::sync::Arc::from([255, 0, 0, 255].repeat(64)),
            },
        );
        let list = PaintEngine::new()
            .paint_with_images(&dom, &layout, &sheet, "http://x/", &store)
            .unwrap();
        assert!(
            list.ops
                .iter()
                .any(|op| matches!(op, RenderOp::DrawImage { img_width: 8, .. })),
            "loaded image paints: {:?}",
            list.ops
        );
        assert!(
            list.ops
                .iter()
                .any(|op| matches!(op, RenderOp::DrawText { text, .. } if text == "Missing")),
            "missing image paints its alt text: {:?}",
            list.ops
        );
    }
}
