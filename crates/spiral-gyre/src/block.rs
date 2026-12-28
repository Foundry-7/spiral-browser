//! Block layout, floats, and positioning for the Gyre layout
//! engine.
//!
//! Layout is provisional-then-shift throughout: a caller lays a
//! subtree out at a provisional origin, reads its size and
//! effective margins, decides its final position, then shifts the
//! whole subtree by the delta. `Placed::shift` moves both the
//! layout nodes and the static positions of any not-yet-resolved
//! absolutely positioned descendants, so deferral stays correct
//! at every level.
//!
//! Absolutely positioned boxes whose containing block is an
//! ancestor are collected as `PendingAbspos` and bubble up to
//! that ancestor, which resolves them against its padding box
//! once its own height is final. `fixed` boxes and absolute
//! boxes with no positioned ancestor resolve against the
//! viewport rectangle at the top level.

use crate::box_model::{BoxModel, EdgeSizes, LayoutDimensions};
use crate::measure::{
    clamp_height, clamp_width, control_content_size, dimension_attr, horizontal_extras,
    is_img_element, max_content_width_with_cache, max_height_content, max_width_content,
    min_content_width_with_cache, min_height_content, min_width_content, non_auto_length,
    specified_content_height, specified_content_width,
};
use crate::style::ResolvedStyle;
use spiral_core::{Error, Result};
use spiral_dom::{Dom, Node, NodeId};
use spiral_fmt::{Stylesheet, Value};

/// Shared layout inputs threaded through every formatter.
#[derive(Debug, Clone)]
pub(crate) struct LayoutCtx<'a> {
    /// Viewport rectangle (also the initial containing block).
    pub viewport: LayoutDimensions,
    /// Natural pixel sizes of loaded `<img>` elements by
    /// node id (M3-52 replaced sizing); empty when the
    /// caller loaded no images.
    pub image_sizes: &'a std::collections::HashMap<NodeId, (u32, u32)>,
    /// Per-pass memoised style resolution against this
    /// pass's (media-filtered) author stylesheet
    /// (M3-86): interior-mutable because every formatter
    /// borrows the context immutably. The DOM is
    /// immutable for the pass, which the cache contract
    /// requires.
    pub style_cache: crate::style::StyleResolver,
}

impl<'a> LayoutCtx<'a> {
    /// Resolved style for `node_id` from this pass's cache.
    pub(crate) fn style(&self, dom: &Dom, node_id: NodeId) -> ResolvedStyle {
        self.style_cache.borrow_mut().resolve(dom, node_id)
    }
}

/// How a caller wants a box sized and how its margins behave.
#[derive(Debug, Clone, Default)]
pub(crate) struct Hint {
    /// Final content width decided by the caller (flex, grid,
    /// absolute positioning, …).
    pub forced_width: Option<f32>,
    /// Final content height decided by the caller.
    pub forced_height: Option<f32>,
    /// `width: auto` means shrink-to-fit instead of filling the
    /// containing block (floats, inline-level atoms, abspos).
    pub shrink_to_fit: bool,
    /// Blockify the box (`inline` → `block`, `inline-flex` →
    /// `flex`, …): flex/grid items, floats, abspos boxes.
    pub blockify: bool,
    /// Resolve `auto` side margins the block way (they absorb
    /// free space beside a definite width).
    pub auto_margins_block: bool,
    /// Parent/child margin collapsing through this box is blocked
    /// (flex/grid items, floats, abspos boxes, …).
    pub collapse_blocked: bool,
    /// Inherited grid tracks when this box is a `subgrid` child.
    pub subgrid: Option<SubgridInfo>,
}

/// Track sizes a `subgrid` box inherits from its parent grid
/// (the spanned tracks, in order).
#[derive(Debug, Clone)]
pub(crate) struct SubgridInfo {
    pub column_sizes: Vec<f32>,
    pub row_sizes: Vec<f32>,
}

/// Which rectangle an out-of-flow box positions against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContainingBlock {
    /// Padding box of this ancestor element.
    Ancestor(NodeId),
    /// The viewport rectangle (fixed boxes, and absolute boxes
    /// with no positioned ancestor).
    Viewport,
}

/// An absolutely positioned (or fixed) box awaiting its containing
/// block's final rectangle.
#[derive(Debug, Clone)]
pub(crate) struct PendingAbspos {
    /// The out-of-flow DOM node.
    pub node_id: NodeId,
    /// Its DOM parent (where the laid-out node is inserted).
    pub parent_id: NodeId,
    /// Static-position margin-edge origin, before relative shifts
    /// of ancestors (adjusted by every `Placed::shift`).
    pub static_x: f32,
    pub static_y: f32,
    pub cb: ContainingBlock,
}

/// A laid-out subtree plus its unresolved out-of-flow descendants.
#[derive(Debug, Clone)]
pub(crate) struct Placed {
    pub node: crate::LayoutNode,
    pub pending: Vec<PendingAbspos>,
}

impl Placed {
    #[must_use]
    pub(crate) fn new(node: crate::LayoutNode) -> Self {
        Self {
            node,
            pending: Vec::new(),
        }
    }

    /// Move the subtree and any pending static positions.
    pub(crate) fn shift(&mut self, dx: f32, dy: f32) {
        shift_subtree(&mut self.node, dx, dy);
        for pending in &mut self.pending {
            pending.static_x += dx;
            pending.static_y += dy;
        }
    }

    /// Move only the rendered nodes (relative positioning: the
    /// flow positions other boxes saw do not move).
    pub(crate) fn shift_node_only(&mut self, dx: f32, dy: f32) {
        shift_subtree(&mut self.node, dx, dy);
    }
}

/// Recursively offset every content-box origin in a layout tree.
pub(crate) fn shift_subtree(node: &mut crate::LayoutNode, dx: f32, dy: f32) {
    node.box_model.content.x += dx;
    node.box_model.content.y += dy;
    for line in &mut node.lines {
        line.x += dx;
        line.y += dy;
    }
    for child in &mut node.children {
        shift_subtree(child, dx, dy);
    }
}

/// Border-box size of a laid-out node.
#[must_use]
pub(crate) fn border_box_size(node: &crate::LayoutNode) -> (f32, f32) {
    let bm = &node.box_model;
    (
        bm.content.width + bm.padding.left + bm.padding.right + bm.border.left + bm.border.right,
        bm.content.height + bm.padding.top + bm.padding.bottom + bm.border.top + bm.border.bottom,
    )
}

/// Margin-box size of a laid-out node.
#[must_use]
pub(crate) fn outer_size(node: &crate::LayoutNode) -> (f32, f32) {
    let (w, h) = border_box_size(node);
    let bm = &node.box_model;
    (
        w + bm.margin.left + bm.margin.right,
        h + bm.margin.top + bm.margin.bottom,
    )
}

/// Which side a float sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FloatSide {
    Left,
    Right,
}

/// A placed float's margin box, in absolute coordinates.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FloatRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub side: FloatSide,
}

impl FloatRect {
    #[must_use]
    pub(crate) fn bottom(&self) -> f32 {
        self.y + self.height
    }

    #[must_use]
    pub(crate) fn right(&self) -> f32 {
        self.x + self.width
    }

    #[must_use]
    pub(crate) fn intersects_band(&self, top: f32, bottom: f32) -> bool {
        self.y < bottom && top < self.bottom()
    }
}

/// Absolute resolved geometry values for a layout node (legacy
/// public surface; see `resolve_box_geometry`).
#[derive(Debug, Clone, Copy)]
pub struct ResolvedBox {
    pub margin_top: f32,
    pub margin_right: f32,
    pub margin_bottom: f32,
    pub margin_left: f32,
    pub border_top: f32,
    pub border_right: f32,
    pub border_bottom: f32,
    pub border_left: f32,
    pub padding_top: f32,
    pub padding_right: f32,
    pub padding_bottom: f32,
    pub padding_left: f32,
    pub width: f32,
    pub height: Option<f32>,
}

/// Resolve float pixel length from CSS Value.
pub fn resolve_length(val: &Value, containing_width: f32) -> f32 {
    match val {
        Value::Length(px) => *px,
        Value::Number(num) => *num,
        Value::Percentage(pct) => (pct / 100.0) * containing_width,
        _ => 0.0,
    }
}

/// Resolved geometry for one box, before margin collapsing.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BoxGeom {
    pub margin_top: f32,
    pub margin_right: f32,
    pub margin_bottom: f32,
    pub margin_left: f32,
    pub border_top: f32,
    pub border_right: f32,
    pub border_bottom: f32,
    pub border_left: f32,
    pub padding_top: f32,
    pub padding_right: f32,
    pub padding_bottom: f32,
    pub padding_left: f32,
    pub content_width: f32,
    /// Specified (or forced) content height, clamped.
    pub specified_height: Option<f32>,
}

/// Resolve box geometry. `shrink_width` is the caller-measured
/// shrink-to-fit content width when the hint asked for it; pass
/// `None` for fill sizing. `containing_height` is `None` when the
/// containing block height is indefinite (percentage heights then
/// behave as `auto`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_geometry(
    style: &ResolvedStyle,
    containing_width: f32,
    containing_height: Option<f32>,
    forced_width: Option<f32>,
    forced_height: Option<f32>,
    shrink_width: Option<f32>,
    auto_margins_block: bool,
) -> BoxGeom {
    let border_top = resolve_length(&style.border_top_width, containing_width);
    let border_right = resolve_length(&style.border_right_width, containing_width);
    let border_bottom = resolve_length(&style.border_bottom_width, containing_width);
    let border_left = resolve_length(&style.border_left_width, containing_width);
    let padding_top = resolve_length(&style.padding_top, containing_width);
    let padding_right = resolve_length(&style.padding_right, containing_width);
    let padding_bottom = resolve_length(&style.padding_bottom, containing_width);
    let padding_left = resolve_length(&style.padding_left, containing_width);

    let margin_top = non_auto_length(&style.margin_top, containing_width);
    let margin_bottom = non_auto_length(&style.margin_bottom, containing_width);
    let ml_auto = is_auto_value(&style.margin_left);
    let mr_auto = is_auto_value(&style.margin_right);
    let ml_non_auto = non_auto_length(&style.margin_left, containing_width);
    let mr_non_auto = non_auto_length(&style.margin_right, containing_width);

    let extras_w = border_left + padding_left + padding_right + border_right;
    let specified_w = forced_width.or_else(|| specified_content_width(style, containing_width));
    let definite_w = specified_w.is_some() || shrink_width.is_some();
    let content_width = match specified_w {
        Some(width) => clamp_width(style, containing_width, width),
        None => match shrink_width {
            Some(width) => clamp_width(style, containing_width, width),
            None => {
                let fill = (containing_width - ml_non_auto - mr_non_auto - extras_w).max(0.0);
                clamp_width(style, containing_width, fill)
            }
        },
    };

    let (margin_left, margin_right) = if auto_margins_block && definite_w {
        let remaining = containing_width - content_width - extras_w - ml_non_auto - mr_non_auto;
        if ml_auto && mr_auto {
            let half = (remaining / 2.0).max(0.0);
            (half, half)
        } else if ml_auto {
            ((remaining - mr_non_auto).max(0.0), mr_non_auto)
        } else if mr_auto {
            (ml_non_auto, (remaining - ml_non_auto).max(0.0))
        } else {
            // Over-constrained (LTR): the right margin absorbs
            // the slack, matching the historical block behaviour.
            // `remaining` already excludes both specified margins,
            // so the used right margin is the specified one plus
            // the slack.
            (ml_non_auto, mr_non_auto + remaining)
        }
    } else {
        (ml_non_auto, mr_non_auto)
    };

    let specified_h = forced_height
        .or_else(|| specified_content_height(style, containing_width, containing_height))
        .map(|h| clamp_height(style, containing_width, containing_height, h));

    BoxGeom {
        margin_top,
        margin_right,
        margin_bottom,
        margin_left,
        border_top,
        border_right,
        border_bottom,
        border_left,
        padding_top,
        padding_right,
        padding_bottom,
        padding_left,
        content_width,
        specified_height: specified_h,
    }
}

fn is_auto_value(val: &Value) -> bool {
    matches!(val, Value::Keyword(kw) if kw.eq_ignore_ascii_case("auto"))
}

/// Resolve an inset/size offset (`top`, `left`, …): `None` for
/// `auto` or missing, percentages against `basis`.
#[must_use]
pub(crate) fn resolve_offset(val: &Option<Value>, basis: f32) -> Option<f32> {
    let val = val.as_ref()?;
    if is_auto_value(val) {
        return None;
    }
    Some(resolve_length(val, basis))
}

/// Legacy geometry resolution (CSS 2.1 §10.3.3): percentage
/// heights resolve against the containing *width*, as this
/// helper predates indefinite-height handling. Layout itself
/// uses `resolve_geometry` with a proper containing height.
pub fn resolve_box_geometry(style: &ResolvedStyle, containing_width: f32) -> ResolvedBox {
    let geom = resolve_geometry(
        style,
        containing_width,
        Some(containing_width),
        None,
        None,
        None,
        true,
    );
    ResolvedBox {
        margin_top: geom.margin_top,
        margin_right: geom.margin_right,
        margin_bottom: geom.margin_bottom,
        margin_left: geom.margin_left,
        border_top: geom.border_top,
        border_right: geom.border_right,
        border_bottom: geom.border_bottom,
        border_left: geom.border_left,
        padding_top: geom.padding_top,
        padding_right: geom.padding_right,
        padding_bottom: geom.padding_bottom,
        padding_left: geom.padding_left,
        width: geom.content_width,
        height: geom.specified_height,
    }
}

/// The display type a box formats its contents with, applying
/// blockification when `hint.blockify` is set.
#[must_use]
pub(crate) fn effective_display(style: &ResolvedStyle, hint: &Hint) -> String {
    if hint.blockify {
        match style.display.as_str() {
            "inline" | "inline-block" => "block".to_string(),
            "inline-flex" => "flex".to_string(),
            "inline-grid" => "grid".to_string(),
            other => other.to_string(),
        }
    } else {
        style.display.clone()
    }
}

/// Containing block for an out-of-flow box: the viewport for
/// `fixed`, else the nearest positioned ancestor, else the
/// viewport (initial containing block).
#[must_use]
pub(crate) fn containing_block_for(ctx: &LayoutCtx, dom: &Dom, node_id: NodeId) -> ContainingBlock {
    let style = ctx.style(dom, node_id);
    if style.position == "fixed" {
        return ContainingBlock::Viewport;
    }
    let mut cursor = dom.get_parent(node_id);
    while let Some(ancestor_id) = cursor {
        let ancestor_style = ctx.style(dom, ancestor_id);
        if ancestor_style.is_positioned() {
            return ContainingBlock::Ancestor(ancestor_id);
        }
        cursor = dom.get_parent(ancestor_id);
    }
    ContainingBlock::Viewport
}

/// Apply a `relative` box's visual offset to its laid-out subtree.
/// `sticky` boxes stay at their flow position in this static
/// layout pass: sticking depends on a scroll offset, which the
/// layout inputs do not carry.
pub(crate) fn apply_relative_shift(
    placed: &mut Placed,
    style: &ResolvedStyle,
    containing_width: f32,
    containing_height: Option<f32>,
) {
    if style.position != "relative" {
        return;
    }
    let dx = resolve_offset(&style.left, containing_width)
        .or_else(|| resolve_offset(&style.right, containing_width).map(|v| -v))
        .unwrap_or(0.0);
    let dy = {
        let top_indefinite_pct =
            containing_height.is_none() && matches!(&style.top, Some(Value::Percentage(_)));
        let bottom_indefinite_pct =
            containing_height.is_none() && matches!(&style.bottom, Some(Value::Percentage(_)));
        match resolve_offset(&style.top, containing_height.unwrap_or(0.0)) {
            Some(v) if !top_indefinite_pct => v,
            _ => match resolve_offset(&style.bottom, containing_height.unwrap_or(0.0)) {
                Some(v) if !bottom_indefinite_pct => -v,
                _ => 0.0,
            },
        }
    };
    if dx != 0.0 || dy != 0.0 {
        placed.shift_node_only(dx, dy);
    }
}

/// Lay out resolved absolute/fixed pendings whose containing
/// block matches `cb` against `rect`, inserting each into the
/// layout subtree under its DOM parent. Non-matching and newly
/// produced pendings are returned for the caller to bubble up.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_pending(
    ctx: &LayoutCtx,
    dom: &Dom,
    root: &mut crate::LayoutNode,
    pending: Vec<PendingAbspos>,
    cb: &ContainingBlock,
    rect: LayoutDimensions,
) -> Result<Vec<PendingAbspos>> {
    let mut remaining = Vec::new();
    for item in pending {
        let matches = match (&item.cb, cb) {
            (ContainingBlock::Ancestor(want), ContainingBlock::Ancestor(got)) => want == got,
            (ContainingBlock::Viewport, ContainingBlock::Viewport) => true,
            _ => false,
        };
        if !matches {
            remaining.push(item);
            continue;
        }
        let parent_id = item.parent_id;
        let mut placed = layout_abspos(ctx, dom, &item, rect)?;
        remaining.append(&mut placed.pending);
        insert_layout_node(dom, root, parent_id, placed.node);
    }
    Ok(remaining)
}

/// Insert `child` into the layout node for `parent_id`, keeping
/// DOM order among the parent's existing layout children. Falls
/// back to appending at the root when the parent layout node is
/// not in this tree (detached subtree), so the box stays
/// reachable for painting.
fn insert_layout_node(
    dom: &Dom,
    root: &mut crate::LayoutNode,
    parent_id: NodeId,
    child: crate::LayoutNode,
) {
    fn insert_into(
        dom: &Dom,
        node: &mut crate::LayoutNode,
        parent_id: NodeId,
        child: &mut Option<crate::LayoutNode>,
    ) -> bool {
        if node.node_id == parent_id {
            let Some(child_node) = child.take() else {
                return false;
            };
            let dom_children = dom.get_children(parent_id).unwrap_or_default();
            let insert_at = match dom_children.iter().position(|&id| id == child_node.node_id) {
                Some(pos) => node
                    .children
                    .iter()
                    .filter(|existing| {
                        dom_children
                            .iter()
                            .position(|&id| id == existing.node_id)
                            .is_some_and(|p| p < pos)
                    })
                    .count(),
                None => node.children.len(),
            };
            node.children.insert(insert_at, child_node);
            return true;
        }
        for existing in &mut node.children {
            if insert_into(dom, existing, parent_id, child) {
                return true;
            }
        }
        false
    }

    let mut child = Some(child);
    if !insert_into(dom, root, parent_id, &mut child) {
        log::warn!(
            "abspos parent {} not in layout tree; appending to root",
            parent_id
        );
        if let Some(child_node) = child.take() {
            root.children.push(child_node);
        }
    }
}

/// Lay out one abspos/fixed box against its containing-block rect.
fn layout_abspos(
    ctx: &LayoutCtx,
    dom: &Dom,
    pending: &PendingAbspos,
    cb_rect: LayoutDimensions,
) -> Result<Placed> {
    let node_id = pending.node_id;
    let style = ctx.style(dom, node_id);
    let cb_w = cb_rect.width;
    let cb_h = cb_rect.height;
    let left = resolve_offset(&style.left, cb_w);
    let right = resolve_offset(&style.right, cb_w);
    let top = resolve_offset(&style.top, cb_h);
    let bottom = resolve_offset(&style.bottom, cb_h);

    let (border_padding_w, margins_w) = horizontal_extras(&style, cb_w);
    let specified_w = specified_content_width(&style, cb_w);
    let content_width = match specified_w {
        Some(width) => clamp_width(&style, cb_w, width),
        None => match (left, right) {
            (Some(l), Some(r)) => clamp_width(
                &style,
                cb_w,
                (cb_w - l - r - margins_w - border_padding_w).max(0.0),
            ),
            _ => {
                let available = (cb_w
                    - left.unwrap_or(0.0)
                    - right.unwrap_or(0.0)
                    - margins_w
                    - border_padding_w)
                    .max(0.0);
                shrink_width(ctx, dom, node_id, style.clone(), available)
            }
        },
    };

    let forced_height = if specified_content_height(&style, cb_w, Some(cb_h)).is_none() {
        match (top, bottom) {
            (Some(t), Some(b)) => {
                let (border_padding_h, margins_h) = crate::measure::vertical_extras(&style, cb_w);
                Some(clamp_height(
                    &style,
                    cb_w,
                    Some(cb_h),
                    (cb_h - t - b - margins_h - border_padding_h).max(0.0),
                ))
            }
            _ => None,
        }
    } else {
        None
    };

    let hint = Hint {
        forced_width: Some(content_width),
        forced_height,
        blockify: true,
        collapse_blocked: true,
        ..Hint::default()
    };
    let provisional_x = cb_rect.x + left.unwrap_or(0.0);
    let mut placed = match dom.get_node(node_id) {
        Some(Node::Element(_)) => layout_box(
            ctx,
            dom,
            node_id,
            provisional_x,
            0.0,
            cb_w,
            Some(cb_h),
            &hint,
        )?,
        Some(Node::Text(_)) => layout_text_box(
            ctx,
            dom,
            node_id,
            provisional_x,
            0.0,
            content_width,
            Some(content_width),
        )?,
        _ => {
            return Err(Error::Layout(format!(
                "abspos child {} is not an element or text node",
                node_id
            )))
        }
    };

    let bm = placed.node.box_model;
    let (border_w, border_h) = border_box_size(&placed.node);
    let final_border_x = match left {
        Some(l) => cb_rect.x + l + bm.margin.left,
        None => match right {
            Some(r) => cb_rect.x + cb_w - r - bm.margin.right - border_w,
            None => pending.static_x + bm.margin.left,
        },
    };
    let final_border_y = match top {
        Some(t) => cb_rect.y + t + bm.margin.top,
        None => match bottom {
            Some(b) => cb_rect.y + cb_h - b - bm.margin.bottom - border_h,
            None => pending.static_y + bm.margin.top,
        },
    };
    let provisional_border_x = provisional_x + bm.margin.left;
    placed.shift(final_border_x - provisional_border_x, final_border_y - 0.0);
    Ok(placed)
}

/// Shrink-to-fit content width: the CSS formula
/// `min(max(min-content, available), max-content)`, clamped.
fn shrink_width(
    ctx: &LayoutCtx,
    dom: &Dom,
    node_id: NodeId,
    style: ResolvedStyle,
    available: f32,
) -> f32 {
    let max_c =
        max_content_width_with_cache(dom, &ctx.style_cache, node_id, available, ctx.image_sizes);
    let min_c =
        min_content_width_with_cache(dom, &ctx.style_cache, node_id, available, ctx.image_sizes);
    let upper = max_c.max(min_c);
    let width = available.clamp(min_c.min(upper), upper);
    clamp_width(&style, available, width)
}

// ---------------------------------------------------------------
// Block formatting
// ---------------------------------------------------------------

/// Outcome of formatting a block container's children.
pub(crate) struct BlockResult {
    pub nodes: Vec<crate::LayoutNode>,
    pub pending: Vec<PendingAbspos>,
    /// Absolute y of the last in-flow content's bottom border
    /// edge (or line-box bottom), before any bottom margin.
    pub content_bottom: f32,
    /// Effective bottom margin of the last in-flow block child.
    pub last_block_bottom_margin: f32,
    pub last_is_block: bool,
    /// Effective top margin of the first in-flow child when it is
    /// a block box; `None` when the first in-flow content is a
    /// line box (or there is none).
    pub first_block_margin_top: Option<f32>,
    pub floats_bottom: f32,
}

struct BlockFormatter<'a> {
    ctx: &'a LayoutCtx<'a>,
    dom: &'a Dom,
    container_id: NodeId,
    container_style: ResolvedStyle,
    content_x: f32,
    content_top: f32,
    content_width: f32,
    content_height: Option<f32>,
    collapse_through_top: bool,
    cursor: f32,
    prev_bottom_margin: f32,
    seen_inflow: bool,
    last_is_block: bool,
    first_block_margin_top: Option<f32>,
    last_block_bottom_margin: f32,
    floats: Vec<FloatRect>,
    nodes: Vec<crate::LayoutNode>,
    pending: Vec<PendingAbspos>,
    run: Vec<NodeId>,
}

impl<'a> BlockFormatter<'a> {
    fn clear_bottom(&self, clear: &str) -> f32 {
        let mut bottom = self.content_top;
        for float in &self.floats {
            let applies = match clear {
                "left" => float.side == FloatSide::Left,
                "right" => float.side == FloatSide::Right,
                "both" => true,
                _ => false,
            };
            if applies {
                bottom = bottom.max(float.bottom());
            }
        }
        bottom
    }

    fn segment(&self, top: f32, height: f32) -> (f32, f32) {
        let mut left = self.content_x;
        let mut right = self.content_x + self.content_width;
        for float in &self.floats {
            if float.intersects_band(top, top + height) {
                match float.side {
                    FloatSide::Left => left = left.max(float.right()),
                    FloatSide::Right => right = right.min(float.x),
                }
            }
        }
        (left, right.max(left))
    }

    fn flush_run(&mut self) -> Result<()> {
        if self.run.is_empty() {
            return Ok(());
        }
        let start_y = if self.seen_inflow && self.last_is_block {
            self.cursor + self.prev_bottom_margin
        } else {
            self.cursor
        };
        let input = crate::inline::InlineInput {
            ctx: self.ctx,
            dom: self.dom,
            container_id: self.container_id,
            child_ids: std::mem::take(&mut self.run),
            content_x: self.content_x,
            start_y,
            width: self.content_width,
            height: self.content_height,
            floats: &self.floats,
            container_style: &self.container_style,
        };
        let result = crate::inline::layout_inline_run(input)?;
        self.pending.extend(result.pending);
        self.nodes.extend(result.nodes);
        if result.has_content {
            self.cursor = start_y + result.height;
            self.seen_inflow = true;
            self.last_is_block = false;
            self.prev_bottom_margin = 0.0;
            self.last_block_bottom_margin = 0.0;
        }
        Ok(())
    }

    fn static_position(&self) -> (f32, f32) {
        let y = if self.seen_inflow && self.last_is_block {
            self.cursor + self.prev_bottom_margin
        } else {
            self.cursor
        };
        (self.content_x, y)
    }

    #[allow(clippy::too_many_arguments)]
    fn place_block_child(
        &mut self,
        child_id: NodeId,
        child_style: &ResolvedStyle,
        containing_width: f32,
        margin_edge_x: f32,
    ) -> Result<()> {
        let hint = Hint {
            blockify: true,
            auto_margins_block: true,
            ..Hint::default()
        };
        let mut placed = layout_box(
            self.ctx,
            self.dom,
            child_id,
            margin_edge_x,
            self.cursor,
            containing_width,
            self.content_height,
            &hint,
        )?;
        let first = !self.seen_inflow;
        let eff_top = placed.node.box_model.margin.top;
        if first {
            self.first_block_margin_top = Some(eff_top);
        }
        let gap = if first && self.collapse_through_top && child_style.clear == "none" {
            0.0
        } else if first {
            eff_top
        } else {
            self.prev_bottom_margin.max(eff_top)
        };
        let mut final_top = self.cursor + gap;
        let clear_bottom = self.clear_bottom(&child_style.clear);
        if child_style.clear != "none" {
            final_top = final_top.max(clear_bottom + eff_top);
        }
        let mut final_margin_x = margin_edge_x;

        // A block formatting context beside floats must not
        // overlap them: narrow an auto-width BFC box into the
        // free segment, or push a definite-width one below.
        if child_style.forms_block_formatting_context() {
            let mut narrowed = false;
            for _ in 0..=self.floats.len() {
                let (_, border_h) = border_box_size(&placed.node);
                let (seg_left, seg_right) = self.segment(final_top, border_h);
                let (outer_w, _) = outer_size(&placed.node);
                if outer_w <= (seg_right - seg_left).max(0.0) {
                    if narrowed || seg_left <= margin_edge_x {
                        final_margin_x = if narrowed { seg_left } else { margin_edge_x };
                    }
                    break;
                }
                let width_auto = specified_content_width(child_style, containing_width).is_none();
                if width_auto && !narrowed {
                    let eff = placed.node.box_model.margin.top;
                    placed = layout_box(
                        self.ctx,
                        self.dom,
                        child_id,
                        seg_left,
                        self.cursor,
                        seg_right - seg_left,
                        self.content_height,
                        &hint,
                    )?;
                    narrowed = true;
                    final_margin_x = seg_left;
                    let gap2 = if first && self.collapse_through_top {
                        0.0
                    } else if first {
                        placed.node.box_model.margin.top
                    } else {
                        self.prev_bottom_margin
                            .max(placed.node.box_model.margin.top)
                    };
                    final_top = (self.cursor + gap2).max(final_top.max(self.cursor + eff));
                    continue;
                }
                let blockers: Vec<f32> = self
                    .floats
                    .iter()
                    .filter(|f| f.intersects_band(final_top, final_top + border_h))
                    .map(|f| f.bottom())
                    .filter(|b| *b > final_top)
                    .collect();
                match blockers.iter().copied().fold(f32::INFINITY, f32::min) {
                    next if next.is_finite() => {
                        final_top = next + placed.node.box_model.margin.top;
                    }
                    _ => break,
                }
            }
        }

        let (_, border_h) = border_box_size(&placed.node);
        // Shift from wherever the (possibly narrowed)
        // provisional layout actually landed.
        let bm = placed.node.box_model;
        let prov_bx = bm.content.x - bm.padding.left - bm.border.left;
        let prov_by = bm.content.y - bm.padding.top - bm.border.top;
        placed.shift(
            final_margin_x + bm.margin.left - prov_bx,
            final_top - prov_by,
        );
        apply_relative_shift(
            &mut placed,
            child_style,
            containing_width,
            self.content_height,
        );
        self.cursor = final_top + border_h;
        self.prev_bottom_margin = placed.node.box_model.margin.bottom;
        self.last_block_bottom_margin = placed.node.box_model.margin.bottom;
        self.seen_inflow = true;
        self.last_is_block = true;
        self.pending.extend(placed.pending);
        self.nodes.push(placed.node);
        Ok(())
    }

    fn place_float(&mut self, child_id: NodeId, child_style: &ResolvedStyle) -> Result<()> {
        let margin_top = non_auto_length(&child_style.margin_top, self.content_width);
        let base_y = if self.seen_inflow && self.last_is_block {
            self.cursor + self.prev_bottom_margin
        } else {
            self.cursor
        };
        let clear_bottom = self.clear_bottom(&child_style.clear);
        let start_y = base_y.max(clear_bottom);
        let hint = Hint {
            blockify: true,
            shrink_to_fit: true,
            collapse_blocked: true,
            ..Hint::default()
        };
        let mut placed = layout_box(
            self.ctx,
            self.dom,
            child_id,
            self.content_x,
            start_y + margin_top,
            self.content_width,
            self.content_height,
            &hint,
        )?;
        let (outer_w, outer_h) = outer_size(&placed.node);
        let side = if child_style.float == "right" {
            FloatSide::Right
        } else {
            FloatSide::Left
        };

        let mut y = start_y;
        let margin_x;
        loop {
            let (seg_left, seg_right) = self.segment(y, outer_h);
            let candidate = match side {
                FloatSide::Left => seg_left,
                FloatSide::Right => seg_right - outer_w,
            };
            let fits = match side {
                FloatSide::Left => candidate + outer_w <= seg_right + 0.01,
                FloatSide::Right => candidate >= seg_left - 0.01,
            };
            let has_blocker = self
                .floats
                .iter()
                .any(|f| f.intersects_band(y, y + outer_h) && f.bottom() > y);
            if fits || !has_blocker {
                margin_x = candidate;
                break;
            }
            let next = self
                .floats
                .iter()
                .filter(|f| f.intersects_band(y, y + outer_h) && f.bottom() > y)
                .map(|f| f.bottom())
                .fold(f32::INFINITY, f32::min);
            if !next.is_finite() {
                margin_x = candidate;
                break;
            }
            y = next;
        }

        placed.shift(margin_x - self.content_x, y - start_y);
        apply_relative_shift(
            &mut placed,
            child_style,
            self.content_width,
            self.content_height,
        );
        self.floats.push(FloatRect {
            x: margin_x,
            y,
            width: outer_w,
            height: outer_h,
            side,
        });
        self.pending.extend(placed.pending);
        self.nodes.push(placed.node);
        Ok(())
    }

    fn run(mut self, children: &[NodeId]) -> Result<BlockResult> {
        for &child_id in children {
            let child_style = self.ctx.style(self.dom, child_id);
            if child_style.display == "none" {
                continue;
            }
            if child_style.is_out_of_flow() {
                self.flush_run()?;
                let (static_x, static_y) = self.static_position();
                self.pending.push(PendingAbspos {
                    node_id: child_id,
                    parent_id: self.container_id,
                    static_x,
                    static_y,
                    cb: containing_block_for(self.ctx, self.dom, child_id),
                });
                continue;
            }
            if child_style.is_floated() {
                self.flush_run()?;
                self.place_float(child_id, &child_style)?;
                continue;
            }
            if crate::measure::is_inline_level_with_cache(self.dom, &self.ctx.style_cache, child_id)
            {
                self.run.push(child_id);
                continue;
            }
            self.flush_run()?;
            self.place_block_child(child_id, &child_style, self.content_width, self.content_x)?;
        }
        self.flush_run()?;
        let floats_bottom = self
            .floats
            .iter()
            .map(|f| f.bottom())
            .fold(self.content_top, f32::max);
        Ok(BlockResult {
            nodes: self.nodes,
            pending: self.pending,
            content_bottom: self.cursor,
            last_block_bottom_margin: self.last_block_bottom_margin,
            last_is_block: self.last_is_block,
            first_block_margin_top: self.first_block_margin_top,
            floats_bottom,
        })
    }
}

/// Format the children of a block container. `collapse_through_top`
/// allows the first in-flow block child's top margin to collapse
/// with the container's (the caller has already accounted for it
/// in the container's effective margin).
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_block_children(
    ctx: &LayoutCtx,
    dom: &Dom,
    container_id: NodeId,
    container_style: &ResolvedStyle,
    content_x: f32,
    content_top: f32,
    content_width: f32,
    content_height: Option<f32>,
    collapse_through_top: bool,
) -> Result<BlockResult> {
    let children = dom.get_children(container_id).unwrap_or_default();
    let formatter = BlockFormatter {
        ctx,
        dom,
        container_id,
        container_style: container_style.clone(),
        content_x,
        content_top,
        content_width,
        content_height,
        collapse_through_top,
        cursor: content_top,
        prev_bottom_margin: 0.0,
        seen_inflow: false,
        last_is_block: false,
        first_block_margin_top: None,
        last_block_bottom_margin: 0.0,
        floats: Vec::new(),
        nodes: Vec::new(),
        pending: Vec::new(),
        run: Vec::new(),
    };
    formatter.run(&children)
}

// ---------------------------------------------------------------
// Box layout entry points
// ---------------------------------------------------------------

/// Lay out a text node wrapped to `available_width`. The box is
/// the widest line (or `box_width` when the caller fixes the
/// item's content width, e.g. a flex/grid text item).
pub(crate) fn layout_text_box(
    ctx: &LayoutCtx,
    dom: &Dom,
    node_id: NodeId,
    x: f32,
    y: f32,
    available_width: f32,
    box_width: Option<f32>,
) -> Result<Placed> {
    let text = match dom.get_node(node_id) {
        Some(Node::Text(text)) => text.clone(),
        _ => {
            return Err(Error::Layout(format!(
                "Node {} is not a text node",
                node_id
            )))
        }
    };
    let metrics = crate::measure::text_metrics_for_with_cache(dom, node_id, &ctx.style_cache);
    let mode = crate::measure::white_space_mode_for(dom, node_id, &ctx.style_cache);
    let segments = crate::measure::white_space_segments(&text.content, mode, 0);
    let mut box_model = BoxModel::default();
    box_model.content.x = x;
    box_model.content.y = y;
    // No segments, or a lone empty segment (collapsed-away
    // whitespace): an empty box, as before.
    if segments.is_empty()
        || (segments.len() == 1 && segments[0].text.is_empty() && !segments[0].break_before)
    {
        box_model.content.width = box_width.unwrap_or(0.0);
        box_model.content.height = 0.0;
        return Ok(Placed::new(crate::LayoutNode {
            node_id,
            box_model,
            children: Vec::new(),
            lines: Vec::new(),
        }));
    }
    // Greedy wrap against the available width, honouring
    // forced breaks and preserved spaces per `mode`.
    let wrap_width = box_width.unwrap_or(available_width);
    let wraps = mode.wraps();
    let mut lines: Vec<(String, f32)> = Vec::new();
    for seg in segments {
        let word_w = crate::measure::word_width(&seg.text, metrics);
        let space = if seg.space_before { " " } else { "" };
        let advance = space.len() as f32 * metrics.char_width + word_w;
        match lines.last_mut() {
            Some((line, line_w))
                if !seg.break_before && (!wraps || *line_w + advance <= wrap_width) =>
            {
                line.push_str(space);
                line.push_str(&seg.text);
                *line_w += advance;
            }
            _ => lines.push((seg.text, word_w)),
        }
    }
    let widest = lines.iter().map(|(_, w)| *w).fold(0.0, f32::max);
    box_model.content.width = box_width.unwrap_or(widest);
    box_model.content.height = lines.len() as f32 * metrics.line_height;
    Ok(Placed::new(crate::LayoutNode {
        node_id,
        box_model,
        children: Vec::new(),
        lines: lines
            .into_iter()
            .enumerate()
            .map(|(i, (line, _))| metrics.line(x, y + i as f32 * metrics.line_height, line))
            .collect(),
    }))
}

/// Lay out one element (or text) box at the given placement.
/// `margin_edge_x` is the containing content box's left edge;
/// `border_box_y` is where the caller decided the border box top
/// sits (margins already accounted for by the caller, except the
/// root wrapper which adds the effective top margin itself).
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_box(
    ctx: &LayoutCtx,
    dom: &Dom,
    node_id: NodeId,
    margin_edge_x: f32,
    border_box_y: f32,
    containing_width: f32,
    containing_height: Option<f32>,
    hint: &Hint,
) -> Result<Placed> {
    let node = dom
        .get_node(node_id)
        .ok_or_else(|| Error::Layout(format!("Node {} not found", node_id)))?;
    match node {
        Node::Text(_) => layout_text_box(
            ctx,
            dom,
            node_id,
            margin_edge_x,
            border_box_y,
            containing_width,
            hint.forced_width,
        ),
        Node::Document(_) => {
            layout_document(ctx, dom, margin_edge_x, border_box_y, containing_width)
        }
        Node::Comment(_) => Ok(Placed::new(crate::LayoutNode {
            node_id,
            box_model: BoxModel::default(),
            children: Vec::new(),
            lines: Vec::new(),
        })),
        Node::Element(_) => layout_element(
            ctx,
            dom,
            node_id,
            margin_edge_x,
            border_box_y,
            containing_width,
            containing_height,
            hint,
        ),
    }
}

/// Replaced content size for an `<img>` element (M3-52):
/// CSS `width`/`height` win, then the dimension attributes;
/// a missing dimension follows the natural aspect ratio
/// when the image loaded, and with no loaded image the box
/// collapses to the specified dimension (or zero) — except
/// that `alt` text with no size at all gets a text-sized
/// box so the paint step can draw it. `None` for any other
/// element.
fn replaced_content_size(
    ctx: &LayoutCtx,
    dom: &Dom,
    node_id: NodeId,
    style: &ResolvedStyle,
    containing_width: f32,
    containing_height: Option<f32>,
) -> Option<(f32, f32)> {
    if !is_img_element(dom, node_id) {
        // Form controls are replaced boxes too (M3-55).
        return control_content_size(
            dom,
            &ctx.style_cache,
            node_id,
            style,
            containing_width,
            containing_height,
        );
    }
    let natural = ctx
        .image_sizes
        .get(&node_id)
        .map(|&(w, h)| (w as f32, h as f32))
        .filter(|(w, h)| *w > 0.0 && *h > 0.0);
    // A specified CSS `width`/`height` — including `auto`
    // — overrides the presentational attribute; the
    // attribute counts only when CSS says nothing (review
    // round 1: `height:auto` must not fall back to the
    // `height` attribute).
    let spec_w = if style.width.is_some() {
        specified_content_width(style, containing_width)
    } else {
        dimension_attr(dom, node_id, "width")
    };
    let spec_h = if style.height.is_some() {
        specified_content_height(style, containing_width, containing_height)
    } else {
        dimension_attr(dom, node_id, "height")
    };
    let ratio = natural.map(|(nw, nh)| nw / nh);
    let (mut width, mut height) = match (spec_w, spec_h, natural) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((nw, nh))) => (w, w * nh / nw),
        (None, Some(h), Some((nw, nh))) => (h * nw / nh, h),
        (None, None, Some((nw, nh))) => (nw, nh),
        (Some(w), None, None) => (w, 0.0),
        (None, Some(h), None) => (0.0, h),
        (None, None, None) => {
            let alt = dom.get_attribute(node_id, "alt").unwrap_or_default();
            if alt.trim().is_empty() {
                return None;
            }
            let font_size = style.font_size_px();
            (
                alt.chars().count() as f32 * font_size * 0.6,
                font_size * 1.25,
            )
        }
    };
    // Min/max clamping must preserve the aspect ratio when
    // the clamped axis was not definite: `max-width:100%`
    // on a wide image shrinks the height with it instead
    // of leaving a distorted strip (review round 1).
    if let Some(max_w) = max_width_content(style, containing_width) {
        if width > max_w {
            width = max_w;
            if spec_h.is_none() {
                if let Some(ratio) = ratio {
                    height = width / ratio;
                }
            }
        }
    }
    if let Some(max_h) = max_height_content(style, containing_width, containing_height) {
        if height > max_h {
            height = max_h;
            if spec_w.is_none() {
                if let Some(ratio) = ratio {
                    width = height * ratio;
                }
            }
        }
    }
    let min_w = min_width_content(style, containing_width);
    if width < min_w {
        width = min_w;
        if spec_h.is_none() {
            if let Some(ratio) = ratio {
                height = width / ratio;
            }
        }
    }
    let min_h = min_height_content(style, containing_width, containing_height);
    if height < min_h {
        height = min_h;
        if spec_w.is_none() {
            if let Some(ratio) = ratio {
                width = height * ratio;
            }
        }
    }
    Some((width.max(0.0), height.max(0.0)))
}

#[allow(clippy::too_many_arguments)]
fn layout_element(
    ctx: &LayoutCtx,
    dom: &Dom,
    node_id: NodeId,
    margin_edge_x: f32,
    border_box_y: f32,
    containing_width: f32,
    containing_height: Option<f32>,
    hint: &Hint,
) -> Result<Placed> {
    let style = ctx.style(dom, node_id);
    if style.display == "none" {
        return Ok(Placed::new(crate::LayoutNode {
            node_id,
            box_model: BoxModel::default(),
            children: Vec::new(),
            lines: Vec::new(),
        }));
    }
    let display = effective_display(&style, hint);

    let shrink = if hint.shrink_to_fit
        && hint.forced_width.is_none()
        && specified_content_width(&style, containing_width).is_none()
    {
        let (border_padding, margins) = horizontal_extras(&style, containing_width);
        let available = (containing_width - border_padding - margins).max(0.0);
        Some(shrink_width(ctx, dom, node_id, style.clone(), available))
    } else {
        None
    };

    let geom = resolve_geometry(
        &style,
        containing_width,
        containing_height,
        hint.forced_width,
        hint.forced_height,
        shrink,
        hint.auto_margins_block,
    );
    // Replaced elements (`<img>`, M3-52) size from their
    // image/attributes instead of their contents; every
    // formatter below receives the replaced content width.
    let replaced = replaced_content_size(
        ctx,
        dom,
        node_id,
        &style,
        containing_width,
        containing_height,
    );
    let content_width = match replaced {
        Some((width, _)) => clamp_width(&style, containing_width, width),
        None => geom.content_width,
    };
    let border_box_x = margin_edge_x + geom.margin_left;
    let content_x = border_box_x + geom.border_left + geom.padding_left;
    let content_top = border_box_y + geom.border_top + geom.padding_top;

    let forms_bfc = style.forms_block_formatting_context() || hint.collapse_blocked;
    let is_flex = matches!(display.as_str(), "flex" | "inline-flex");
    let is_grid = matches!(display.as_str(), "grid" | "inline-grid");
    let collapse_through_top =
        display == "block" && !forms_bfc && geom.padding_top == 0.0 && geom.border_top == 0.0;
    // Bottom-margin collapse-through depends only on the
    // bottom edge (CSS 2.1 §8.3.1), never on top separation.
    let collapse_through_bottom = display == "block"
        && !forms_bfc
        && geom.padding_bottom == 0.0
        && geom.border_bottom == 0.0
        && geom.specified_height.is_none();

    let (children, auto_height, first_block_top, last_block_bottom, last_is_block, mut pending) =
        if is_flex {
            let input = crate::flex::FlexInput {
                ctx,
                dom,
                container_id: node_id,
                container_style: &style,
                content_x,
                content_top,
                content_width,
                content_height: geom.specified_height,
            };
            let result = crate::flex::layout_flex(input)?;
            (
                result.nodes,
                result.auto_height,
                None,
                0.0,
                false,
                result.pending,
            )
        } else if is_grid {
            let input = crate::grid::GridInput {
                ctx,
                dom,
                container_id: node_id,
                container_style: &style,
                content_x,
                content_top,
                content_width,
                content_height: geom.specified_height,
                subgrid: hint.subgrid.clone(),
            };
            let result = crate::grid::layout_grid(input)?;
            (
                result.nodes,
                result.auto_height,
                None,
                0.0,
                false,
                result.pending,
            )
        } else {
            let result = layout_block_children(
                ctx,
                dom,
                node_id,
                &style,
                content_x,
                content_top,
                content_width,
                geom.specified_height,
                collapse_through_top,
            )?;
            let mut bottom = result.content_bottom;
            if result.last_is_block && !collapse_through_bottom {
                bottom += result.last_block_bottom_margin;
            }
            if forms_bfc {
                bottom = bottom.max(result.floats_bottom);
            }
            (
                result.nodes,
                (bottom - content_top).max(0.0),
                result.first_block_margin_top,
                result.last_block_bottom_margin,
                result.last_is_block,
                result.pending,
            )
        };

    let content_height = match replaced {
        Some((_, height)) => clamp_height(&style, containing_width, containing_height, height),
        None => match geom.specified_height {
            Some(height) => height,
            None => clamp_height(&style, containing_width, containing_height, auto_height),
        },
    };

    let margin_top = match first_block_top {
        Some(first) if collapse_through_top => geom.margin_top.max(first),
        _ => geom.margin_top,
    };
    let margin_bottom = if collapse_through_bottom && last_is_block {
        geom.margin_bottom.max(last_block_bottom)
    } else {
        geom.margin_bottom
    };

    let mut layout_node = crate::LayoutNode {
        node_id,
        box_model: BoxModel {
            margin: EdgeSizes {
                top: margin_top,
                right: geom.margin_right,
                bottom: margin_bottom,
                left: geom.margin_left,
            },
            border: EdgeSizes {
                top: geom.border_top,
                right: geom.border_right,
                bottom: geom.border_bottom,
                left: geom.border_left,
            },
            padding: EdgeSizes {
                top: geom.padding_top,
                right: geom.padding_right,
                bottom: geom.padding_bottom,
                left: geom.padding_left,
            },
            content: LayoutDimensions {
                x: content_x,
                y: content_top,
                width: content_width,
                height: content_height,
            },
        },
        children,
        lines: Vec::new(),
    };

    // Resolve out-of-flow descendants whose containing block is
    // this box, now that its padding box is final.
    if style.is_positioned() {
        let padding_box = LayoutDimensions {
            x: border_box_x + geom.border_left,
            y: border_box_y + geom.border_top,
            width: content_width + geom.padding_left + geom.padding_right,
            height: content_height + geom.padding_top + geom.padding_bottom,
        };
        pending = resolve_pending(
            ctx,
            dom,
            &mut layout_node,
            pending,
            &ContainingBlock::Ancestor(node_id),
            padding_box,
        )?;
    }

    Ok(Placed {
        node: layout_node,
        pending,
    })
}

fn layout_document(
    ctx: &LayoutCtx,
    dom: &Dom,
    x: f32,
    y: f32,
    containing_width: f32,
) -> Result<Placed> {
    let style = ResolvedStyle::default();
    let result = layout_block_children(
        ctx,
        dom,
        dom.root,
        &style,
        x,
        y,
        containing_width,
        None,
        false,
    )?;
    let mut bottom = result.content_bottom;
    if result.last_is_block {
        bottom += result.last_block_bottom_margin;
    }
    let mut box_model = BoxModel::default();
    box_model.content.x = x;
    box_model.content.y = y;
    box_model.content.width = containing_width;
    box_model.content.height = (bottom - y).max(0.0);
    Ok(Placed {
        node: crate::LayoutNode {
            node_id: dom.root,
            box_model,
            children: result.nodes,
            lines: Vec::new(),
        },
        pending: result.pending,
    })
}

/// Root entry shared by `LayoutEngine` (real viewport) and the
/// legacy `layout_node` wrapper (fallback viewport).
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_root(
    ctx: &LayoutCtx,
    dom: &Dom,
    node_id: NodeId,
    x: f32,
    y: f32,
    containing_width: f32,
) -> Result<Placed> {
    let node = dom
        .get_node(node_id)
        .ok_or_else(|| Error::Layout(format!("Node {} not found", node_id)))?;
    match node {
        Node::Document(_) => layout_document(ctx, dom, x, y, containing_width),
        Node::Text(_) => layout_text_box(ctx, dom, node_id, x, y, containing_width, None),
        Node::Element(_) => {
            let hint = Hint::default();
            let mut placed = layout_box(
                ctx,
                dom,
                node_id,
                x,
                y,
                containing_width,
                Some(ctx.viewport.height),
                &hint,
            )?;
            let eff_top = placed.node.box_model.margin.top;
            if eff_top != 0.0 {
                placed.shift(0.0, eff_top);
            }
            // A relative root shifts visually from its flow spot.
            let style = ctx.style(dom, node_id);
            apply_relative_shift(
                &mut placed,
                &style,
                containing_width,
                Some(ctx.viewport.height),
            );
            Ok(placed)
        }
        Node::Comment(_) => Ok(Placed::new(crate::LayoutNode {
            node_id,
            box_model: BoxModel::default(),
            children: Vec::new(),
            lines: Vec::new(),
        })),
    }
}

/// Resolve every remaining viewport containing-block pending
/// into `root`, looping because a resolved box can itself
/// contain fixed descendants.
pub(crate) fn resolve_viewport_pending(
    ctx: &LayoutCtx,
    dom: &Dom,
    root: &mut crate::LayoutNode,
    pending: Vec<PendingAbspos>,
) -> Result<Vec<PendingAbspos>> {
    let mut remaining = pending;
    loop {
        if remaining.is_empty() {
            return Ok(remaining);
        }
        let before = remaining.len();
        remaining = resolve_pending(
            ctx,
            dom,
            root,
            remaining,
            &ContainingBlock::Viewport,
            ctx.viewport,
        )?;
        if remaining.len() >= before {
            // No progress: a pending targets an ancestor that is
            // not in this tree (detached subtree layout). Stop
            // rather than spin; the caller surfaces the count.
            return Ok(remaining);
        }
    }
}

/// Recursively compute layout coordinates for a DOM node.
///
/// Legacy entry point: `x`/`y` are the parent content-box origin
/// the node's margins are measured from, and the viewport height
/// is unknown (the initial containing block is taken as square),
/// so `LayoutEngine::layout` is preferred.
pub fn layout_node(
    dom: &Dom,
    node_id: NodeId,
    stylesheet: &Stylesheet,
    x: f32,
    y: f32,
    containing_width: f32,
) -> Result<crate::LayoutNode> {
    let no_images = std::collections::HashMap::new();
    let ctx = LayoutCtx {
        viewport: LayoutDimensions {
            x: 0.0,
            y: 0.0,
            width: containing_width,
            height: containing_width,
        },
        image_sizes: &no_images,
        style_cache: std::rc::Rc::new(std::cell::RefCell::new(crate::style::OwnedStyleCache::new(
            stylesheet,
        ))),
    };
    let mut placed = layout_root(&ctx, dom, node_id, x, y, containing_width)?;
    let pending = std::mem::take(&mut placed.pending);
    let mut root = placed.node;
    let remaining = resolve_viewport_pending(&ctx, dom, &mut root, pending)?;
    if !remaining.is_empty() {
        return Err(Error::Layout(format!(
            "{} out-of-flow boxes could not be resolved against a containing block",
            remaining.len()
        )));
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_dom::Dom;

    #[test]
    fn legacy_geometry_resolves_auto_margins_block_way() {
        let style = ResolvedStyle {
            width: Some(Value::Length(600.0)),
            margin_left: Value::Keyword("auto".to_string()),
            margin_right: Value::Keyword("auto".to_string()),
            ..ResolvedStyle::default()
        };
        let geom = resolve_box_geometry(&style, 1000.0);
        assert_eq!(geom.width, 600.0);
        assert_eq!(geom.margin_left, 200.0);
        assert_eq!(geom.margin_right, 200.0);
    }

    #[test]
    fn legacy_geometry_applies_border_box_and_min_max() {
        let style = ResolvedStyle {
            width: Some(Value::Length(100.0)),
            box_sizing: "border-box".to_string(),
            padding_left: Value::Length(10.0),
            padding_right: Value::Length(10.0),
            max_width: Some(Value::Length(80.0)),
            ..ResolvedStyle::default()
        };
        let geom = resolve_box_geometry(&style, 1000.0);
        // Border-box specified width 100 gives content 80;
        // max-width: 80px in the border box converts to a 60px
        // content limit.
        assert_eq!(geom.width, 60.0);
    }

    #[test]
    fn layout_node_legacy_root_applies_top_margin() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let sheet =
            spiral_fmt::parse_css("div { margin-top: 12px; height: 30px; }").expect("css parse");
        let layout = layout_node(&dom, div, &sheet, 0.0, 5.0, 800.0).expect("layout");
        assert_eq!(layout.box_model.content.y, 17.0);
        assert_eq!(layout.box_model.content.height, 30.0);
    }
}
