//! Inline formatting: line-box construction over a run of
//! inline-level siblings.
//!
//! A run is flattened into leaves — words from text nodes and
//! atomic boxes (`inline-block`, `inline-flex`, `inline-grid`,
//! floats and block boxes nested inside inline elements) — each
//! remembering its inline-element ancestors so the layout tree
//! can be rebuilt with the original hierarchy. Every text node
//! and inline element gets exactly one layout node: its bounding
//! box over all of its line fragments. Text nodes also carry each
//! line's text and position; an inline element's own background and
//! borders still cover the one bounding box.
//!
//! Line boxes avoid floats already placed in the same container
//! and honour `text-align` (`left`/`right`/`center`/`justify`,
//! with `start`/`end` mapped left-to-right) and keyword
//! `vertical-align` on atomic boxes and text (baseline alignment
//! aligns box bottoms, the approximation this engine's text
//! metrics allow). Whitespace handling follows the text
//! run's `white-space` mode (`measure::white_space_segments`):
//! collapsing for `normal`/`nowrap`, preserved spaces and
//! segment breaks for `pre`/`pre-wrap`/`break-spaces`, and
//! preserved breaks with collapsed spaces for `pre-line`.

use crate::block::{
    apply_relative_shift, border_box_size, containing_block_for, layout_box, resolve_geometry,
    FloatRect, Hint, LayoutCtx, PendingAbspos, Placed,
};
use crate::box_model::{BoxModel, EdgeSizes, LayoutDimensions};
use crate::measure::{
    collapsed_words, ends_with_segment_break, non_auto_length, text_metrics_for_with_cache,
    white_space_mode_for, white_space_segments, word_width, TextMetrics, WhiteSpaceMode,
};
use crate::style::ResolvedStyle;
use spiral_core::Result;
use spiral_dom::{Dom, Node, NodeId};

/// Inputs for laying out one inline run.
pub(crate) struct InlineInput<'a> {
    pub ctx: &'a LayoutCtx<'a>,
    pub dom: &'a Dom,
    pub container_id: NodeId,
    pub child_ids: Vec<NodeId>,
    pub content_x: f32,
    pub start_y: f32,
    pub width: f32,
    pub height: Option<f32>,
    pub floats: &'a [FloatRect],
    pub container_style: &'a ResolvedStyle,
}

/// Outcome of a run: rebuilt nodes in DOM order, out-of-flow
/// descendants to bubble up, and the consumed height.
pub(crate) struct InlineResult {
    pub nodes: Vec<crate::LayoutNode>,
    pub pending: Vec<PendingAbspos>,
    pub height: f32,
    pub has_content: bool,
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    fn from_xywh(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
            right: x + width,
            bottom: y + height,
        }
    }

    fn union(self, other: Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right.max(other.right);
        let bottom = self.bottom.max(other.bottom);
        Rect {
            x,
            y,
            width: (right - x).max(0.0),
            height: (bottom - y).max(0.0),
            right,
            bottom,
        }
    }
}

enum LeafKind {
    Word(String),
    Atomic(Option<Placed>),
}

struct Leaf {
    owner: NodeId,
    kind: LeafKind,
    /// Inline-element ancestors between the container child and
    /// this leaf (outermost first), for horizontal extras.
    ancestors: Vec<NodeId>,
    border_box_width: f32,
    /// Line-height contribution: text line height, or the atomic
    /// box's margin-box height.
    height: f32,
    margin_left: f32,
    margin_right: f32,
    margin_top: f32,
    vertical_align: String,
    space_before: bool,
    /// Whether a forced break (`white-space` segment
    /// break from a preserved-mode ancestor) precedes
    /// this leaf: it always starts a new line.
    break_before: bool,
    space_width: f32,
    prefix: f32,
    suffix: f32,
    /// Provisional origin the atomic box was laid out at.
    origin_x: f32,
    origin_y: f32,
}

impl Leaf {
    fn total_width(&self, at_line_start: bool) -> f32 {
        let space = if at_line_start || !self.space_before {
            0.0
        } else {
            self.space_width
        };
        space
            + self.prefix
            + self.margin_left
            + self.border_box_width
            + self.margin_right
            + self.suffix
    }
}

struct Collector<'a> {
    ctx: &'a LayoutCtx<'a>,
    dom: &'a Dom,
    container_id: NodeId,
    content_x: f32,
    start_y: f32,
    width: f32,
    height: Option<f32>,
    container_metrics: TextMetrics,
    leaves: Vec<Leaf>,
    pending: Vec<PendingAbspos>,
    inline_elements: Vec<(NodeId, ResolvedStyle)>,
    pending_space: bool,
    /// Count of preserved segment breaks at the end of
    /// the last text nodes processed that no leaf has
    /// consumed yet: the next leaf pushed starts a new
    /// line (one break), and each further pending break
    /// is a blank line in between (see
    /// `measure::ends_with_segment_break`). A count, not
    /// a flag, so a newline-only text node following an
    /// unconsumed break is not lost.
    pending_breaks: usize,
    /// Display columns emitted on the current hard line,
    /// for tab-stop expansion of later preserved text in
    /// the same run. Atomic leaves reset it (their width
    /// is not in text columns).
    run_column: usize,
}

impl<'a> Collector<'a> {
    /// Advance the hard-line column counter for tab-stop
    /// expansion by one emitted text leaf.
    fn note_text_leaf(&mut self, text: &str, space_before: bool, break_before: bool) {
        if break_before {
            self.run_column = 0;
        }
        if space_before {
            self.run_column += 1;
        }
        self.run_column += text
            .chars()
            .map(|ch| crate::text::east_asian_width_units(ch) as usize)
            .sum::<usize>();
    }

    /// Push the empty leaf a preserved break leaves behind
    /// when the next leaf starts its line: an empty word
    /// with `break_before`, which line breaking lays out
    /// as a blank line. Used when a newline-only text
    /// node follows an unconsumed pending break, so the
    /// second break is not lost.
    fn push_blank_leaf(
        &mut self,
        owner: NodeId,
        ancestors: &[NodeId],
        inherited_align: &str,
        metrics: TextMetrics,
    ) {
        self.note_text_leaf("", false, true);
        self.leaves.push(Leaf {
            owner,
            border_box_width: 0.0,
            kind: LeafKind::Word(String::new()),
            ancestors: ancestors.to_vec(),
            height: metrics.line_height,
            margin_left: 0.0,
            margin_right: 0.0,
            margin_top: 0.0,
            vertical_align: inherited_align.to_string(),
            space_before: false,
            break_before: true,
            space_width: metrics.char_width,
            prefix: 0.0,
            suffix: 0.0,
            origin_x: self.content_x,
            origin_y: self.start_y,
        });
    }

    fn collect(
        &mut self,
        node_id: NodeId,
        ancestors: &[NodeId],
        inherited_align: &str,
    ) -> Result<()> {
        let node = match self.dom.get_node(node_id) {
            Some(node) => node.clone(),
            None => return Ok(()),
        };
        match node {
            Node::Text(text) => {
                let metrics = text_metrics_for_with_cache(self.dom, node_id, &self.ctx.style_cache);
                let mode = white_space_mode_for(self.dom, node_id, &self.ctx.style_cache);
                if matches!(mode, WhiteSpaceMode::Normal | WhiteSpaceMode::Nowrap) {
                    let words = collapsed_words(&text.content);
                    let leading_ws = text.content.starts_with(|c: char| c.is_whitespace());
                    let trailing_ws = text.content.ends_with(|c: char| c.is_whitespace());
                    if words.is_empty() {
                        if !text.content.is_empty() {
                            self.pending_space = true;
                        }
                        return Ok(());
                    }
                    for (index, word) in words.into_iter().enumerate() {
                        // Spaces inside the text always count; a
                        // leading space counts when something precedes
                        // this text node in the run — including a
                        // whitespace-only text node just before it,
                        // which set `pending_space`. The first leaf
                        // of a line trims its space either way.
                        let entry_space = self.pending_space || leading_ws;
                        let space_before = word.space_before
                            || (index == 0 && entry_space && !self.leaves.is_empty());
                        let break_before = index == 0 && self.pending_breaks > 0;
                        self.note_text_leaf(&word.text, space_before, break_before);
                        self.leaves.push(Leaf {
                            owner: node_id,
                            border_box_width: word_width(&word.text, metrics),
                            kind: LeafKind::Word(word.text),
                            ancestors: ancestors.to_vec(),
                            height: metrics.line_height,
                            margin_left: 0.0,
                            margin_right: 0.0,
                            margin_top: 0.0,
                            vertical_align: inherited_align.to_string(),
                            space_before,
                            break_before,
                            space_width: metrics.char_width,
                            prefix: 0.0,
                            suffix: 0.0,
                            origin_x: self.content_x,
                            origin_y: self.start_y,
                        });
                        self.pending_breaks = 0;
                    }
                    self.pending_space = trailing_ws;
                } else {
                    // Preserved modes (`pre`, `pre-wrap`,
                    // `pre-line`, `break-spaces`): segments
                    // own their spaces/breaks, except a
                    // collapsed space left pending by a
                    // preceding collapsing-mode node and a
                    // forced break carried from the previous
                    // node.
                    let segments = white_space_segments(&text.content, mode, self.run_column);
                    let single = segments.len() == 1;
                    let mut first = true;
                    for seg in segments {
                        let break_before = seg.break_before || (first && self.pending_breaks > 0);
                        // A lone empty segment is just
                        // collapsed-away whitespace, not a
                        // blank line: no leaf, but the
                        // pending-space/break state below
                        // still applies.
                        if single && seg.text.is_empty() && !seg.break_before {
                            if self.pending_breaks > 0 && ends_with_segment_break(&text.content) {
                                // A newline-only text node
                                // after an unconsumed break:
                                // this break is a blank
                                // line between the two.
                                self.push_blank_leaf(node_id, ancestors, inherited_align, metrics);
                                self.pending_breaks = 0;
                            } else if self.leaves.is_empty()
                                && ends_with_segment_break(&text.content)
                            {
                                // A leading newline-only text
                                // node at the start of the run:
                                // no leaf has been emitted yet,
                                // so line breaking would ignore
                                // the pending break on the next
                                // leaf (`end > index` there) and
                                // the blank first line would
                                // vanish. Emit it here; the
                                // break counted after this loop
                                // still ends the blank line.
                                self.push_blank_leaf(node_id, ancestors, inherited_align, metrics);
                            }
                            first = false;
                            continue;
                        }
                        let space_before = seg.space_before
                            || (first
                                && self.pending_space
                                && !break_before
                                && !seg.text.starts_with(' '));
                        self.note_text_leaf(&seg.text, space_before, break_before);
                        self.leaves.push(Leaf {
                            owner: node_id,
                            border_box_width: word_width(&seg.text, metrics),
                            kind: LeafKind::Word(seg.text),
                            ancestors: ancestors.to_vec(),
                            height: metrics.line_height,
                            margin_left: 0.0,
                            margin_right: 0.0,
                            margin_top: 0.0,
                            vertical_align: inherited_align.to_string(),
                            space_before,
                            break_before,
                            space_width: metrics.char_width,
                            prefix: 0.0,
                            suffix: 0.0,
                            origin_x: self.content_x,
                            origin_y: self.start_y,
                        });
                        self.pending_breaks = 0;
                        first = false;
                    }
                    self.pending_space = mode == WhiteSpaceMode::PreLine
                        && text
                            .content
                            .ends_with(|c: char| c.is_whitespace() && c != '\n' && c != '\r');
                    if ends_with_segment_break(&text.content) {
                        self.pending_breaks += 1;
                    }
                }
                Ok(())
            }
            Node::Comment(_) | Node::Document(_) => Ok(()),
            Node::Element(_) => {
                let style = self.ctx.style(self.dom, node_id);
                if style.display == "none" {
                    return Ok(());
                }
                if style.is_out_of_flow() {
                    self.pending.push(PendingAbspos {
                        node_id,
                        parent_id: self.dom.get_parent(node_id).unwrap_or(self.container_id),
                        static_x: self.content_x,
                        static_y: self.start_y,
                        cb: containing_block_for(self.ctx, self.dom, node_id),
                    });
                    return Ok(());
                }
                // `<img>` is replaced (M3-52): even at
                // `display: inline` it lays out as an atomic
                // box sized by its image, not as a container
                // for its (non-existent) contents.
                // `<img>` and form controls (M3-55) are
                // replaced: atomic even at `display: inline`.
                let is_img = crate::measure::is_img_element(self.dom, node_id)
                    || crate::measure::is_form_control(self.dom, node_id);
                if style.display == "inline" && !is_img {
                    self.inline_elements.push((node_id, style.clone()));
                    let align = if style.vertical_align != "baseline" {
                        style.vertical_align.clone()
                    } else {
                        inherited_align.to_string()
                    };
                    let mut next = ancestors.to_vec();
                    next.push(node_id);
                    let children = self.dom.get_children(node_id).unwrap_or_default();
                    for child in children {
                        self.collect(child, &next, &align)?;
                    }
                    return Ok(());
                }
                // Atomic inline-level box.
                let hint = Hint {
                    blockify: true,
                    shrink_to_fit: true,
                    collapse_blocked: true,
                    ..Hint::default()
                };
                let placed = layout_box(
                    self.ctx,
                    self.dom,
                    node_id,
                    self.content_x,
                    self.start_y,
                    self.width,
                    self.height,
                    &hint,
                )?;
                let bm = placed.node.box_model;
                let (border_w, border_h) = border_box_size(&placed.node);
                self.leaves.push(Leaf {
                    owner: node_id,
                    kind: LeafKind::Atomic(Some(placed)),
                    ancestors: ancestors.to_vec(),
                    border_box_width: border_w,
                    height: border_h + bm.margin.top + bm.margin.bottom,
                    margin_left: bm.margin.left,
                    margin_right: bm.margin.right,
                    margin_top: bm.margin.top,
                    vertical_align: style.vertical_align.clone(),
                    space_before: self.pending_space,
                    break_before: self.pending_breaks > 0,
                    space_width: self.container_metrics.char_width,
                    prefix: 0.0,
                    suffix: 0.0,
                    origin_x: self.content_x,
                    origin_y: self.start_y,
                });
                self.pending_space = false;
                self.pending_breaks = 0;
                self.run_column = 0;
                Ok(())
            }
        }
    }

    /// Apply each inline element's horizontal margins, borders and
    /// padding to its first/last leaf.
    fn apply_inline_extras(&mut self) {
        for (element_id, style) in &self.inline_elements {
            let left = non_auto_length(&style.margin_left, self.width)
                + crate::block::resolve_length(&style.border_left_width, self.width)
                + crate::block::resolve_length(&style.padding_left, self.width);
            let right = non_auto_length(&style.margin_right, self.width)
                + crate::block::resolve_length(&style.border_right_width, self.width)
                + crate::block::resolve_length(&style.padding_right, self.width);
            let first = self
                .leaves
                .iter()
                .position(|leaf| leaf.ancestors.contains(element_id));
            let last = self
                .leaves
                .iter()
                .rposition(|leaf| leaf.ancestors.contains(element_id));
            if let (Some(first), Some(last)) = (first, last) {
                self.leaves[first].prefix += left;
                self.leaves[last].suffix += right;
            }
        }
    }
}

fn available_segment(
    floats: &[FloatRect],
    content_x: f32,
    width: f32,
    top: f32,
    height: f32,
) -> (f32, f32) {
    let mut left = content_x;
    let mut right = content_x + width;
    for float in floats {
        if float.intersects_band(top, top + height) {
            match float.side {
                crate::block::FloatSide::Left => left = left.max(float.right()),
                crate::block::FloatSide::Right => right = right.min(float.x),
            }
        }
    }
    (left, right.max(left))
}

/// Lay out one inline run (see module docs).
pub(crate) fn layout_inline_run(input: InlineInput) -> Result<InlineResult> {
    let InlineInput {
        ctx,
        dom,
        container_id,
        child_ids,
        content_x,
        start_y,
        width,
        height,
        floats,
        container_style,
    } = input;

    let mut collector = Collector {
        ctx,
        dom,
        container_id,
        content_x,
        start_y,
        width,
        height,
        container_metrics: text_metrics_for_with_cache(dom, container_id, &ctx.style_cache),
        leaves: Vec::new(),
        pending: Vec::new(),
        inline_elements: Vec::new(),
        pending_space: false,
        pending_breaks: 0,
        run_column: 0,
    };
    for child_id in &child_ids {
        collector.collect(*child_id, &[], "baseline")?;
    }
    collector.apply_inline_extras();
    let Collector {
        mut leaves,
        mut pending,
        ..
    } = collector;

    // Line breaking. `placements[i]` is the leaf's border-box
    // rect (the word box for words). The container's
    // `white-space` decides soft wrapping for the run
    // (`pre`/`nowrap` containers never wrap; a nested
    // `nowrap`/`pre` inside a wrapping container can still
    // be split at its leaves — per-leaf soft-break gating
    // is owned by M3-78).
    let wraps = WhiteSpaceMode::parse(&container_style.white_space).wraps();
    let mut placements: Vec<Option<Rect>> = Vec::new();
    placements.resize_with(leaves.len(), || None);
    let mut index = 0usize;
    let mut line_y = start_y;
    while index < leaves.len() {
        // Fill one line, retrying when floats change the segment
        // or push the line below them.
        let mut height_guess = leaves[index].height.max(1.0);
        let (line_start, line_end, used_width, seg_left, seg_right, actual_h) = loop {
            let (seg_left, seg_right) =
                available_segment(floats, content_x, width, line_y, height_guess);
            let segment_width = seg_right - seg_left;
            let mut end = index;
            let mut used = 0.0_f32;
            while end < leaves.len() {
                // A forced break always ends the line
                // before this leaf (the first leaf of a
                // line consumes its own break flag).
                if end > index && leaves[end].break_before {
                    break;
                }
                let total = leaves[end].total_width(end == index);
                if wraps && end > index && used + total > segment_width {
                    break;
                }
                used += total;
                end += 1;
            }
            if end == index + 1 && used > segment_width && segment_width < width {
                // Single leaf too wide for the float-narrowed
                // segment: drop the line below the blockers.
                let next = floats
                    .iter()
                    .filter(|f| {
                        f.intersects_band(line_y, line_y + height_guess) && f.bottom() > line_y
                    })
                    .map(|f| f.bottom())
                    .fold(f32::INFINITY, f32::min);
                if next.is_finite() {
                    line_y = next;
                    height_guess = leaves[index].height.max(1.0);
                    continue;
                }
            }
            let actual_h = leaves[index..end]
                .iter()
                .map(|leaf| leaf.height)
                .fold(0.0, f32::max)
                .max(1.0);
            // Refill once with the actual line height if the
            // float segment depends on it.
            if (height_guess - actual_h).abs() > 0.01 {
                height_guess = actual_h;
                continue;
            }
            break (index, end, used, seg_left, seg_right, actual_h);
        };

        let segment_width = (seg_right - seg_left).max(0.0);
        let extra = (segment_width - used_width).max(0.0);
        let is_last_line = line_end >= leaves.len();
        let align = container_style.text_align.as_str();
        let (start_shift, justify_gap) = match align {
            "right" | "end" => (extra, 0.0),
            "center" => (extra / 2.0, 0.0),
            "justify" if !is_last_line && line_end - line_start > 1 => {
                (0.0, extra / (line_end - line_start - 1) as f32)
            }
            _ => (0.0, 0.0),
        };

        let mut cursor_x = seg_left + start_shift;
        for i in line_start..line_end {
            let leaf = &leaves[i];
            let space = if i == line_start || !leaf.space_before {
                0.0
            } else {
                leaf.space_width
            };
            let margin_box_x = cursor_x + space + leaf.prefix;
            let border_x = margin_box_x + leaf.margin_left;
            let border_y = match leaf.vertical_align.as_str() {
                "top" => line_y + leaf.margin_top,
                "middle" => line_y + (actual_h - leaf.height) / 2.0 + leaf.margin_top,
                _ => line_y + (actual_h - leaf.height) + leaf.margin_top,
            };
            let rect = match &leaf.kind {
                LeafKind::Word(_) => Rect::from_xywh(
                    border_x,
                    line_y + (actual_h - leaf.height),
                    leaf.border_box_width,
                    leaf.height,
                ),
                LeafKind::Atomic(_) => {
                    let border_h = leaf.height - leaf.margin_top - bottom_margin(leaf);
                    Rect::from_xywh(border_x, border_y, leaf.border_box_width, border_h)
                }
            };
            placements[i] = Some(rect);
            cursor_x += leaf.total_width(i == line_start) + justify_gap;
        }

        line_y += actual_h;
        index = line_end;
    }

    // Shift atomic boxes to their final positions and harvest
    // their pending descendants.
    for (i, leaf) in leaves.iter_mut().enumerate() {
        if let LeafKind::Atomic(slot) = &mut leaf.kind {
            if let Some(rect) = placements[i] {
                if let Some(placed) = slot.as_mut() {
                    let margin_box_x = rect.x - leaf.margin_left;
                    let margin_box_y = rect.y - leaf.margin_top;
                    placed.shift(margin_box_x - leaf.origin_x, margin_box_y - leaf.origin_y);
                }
                let style = ctx.style(dom, leaf.owner);
                if let Some(mut owned) = slot.take() {
                    apply_relative_shift(&mut owned, &style, width, height);
                    pending.append(&mut owned.pending);
                    *slot = Some(owned);
                }
            }
        }
    }

    // Rebuild the hierarchy in DOM order.
    let mut nodes = Vec::new();
    for &child_id in &child_ids {
        if let Some(node) = build_inline_node(
            ctx,
            dom,
            child_id,
            &mut leaves,
            &placements,
            content_x,
            start_y,
            width,
            height,
        ) {
            nodes.push(node);
        }
    }

    Ok(InlineResult {
        has_content: !leaves.is_empty(),
        height: (line_y - start_y).max(0.0),
        nodes,
        pending,
    })
}

fn bottom_margin(leaf: &Leaf) -> f32 {
    // Atomic leaf height stored the margin-box height; the bottom
    // margin is recovered from the placed box when available.
    match &leaf.kind {
        LeafKind::Atomic(Some(placed)) => placed.node.box_model.margin.bottom,
        _ => 0.0,
    }
}

/// Build the layout node for one inline descendant from its
/// placed leaves. Returns `None` for out-of-flow and
/// `display: none` subtrees (their boxes are inserted later by
/// pending resolution, or not at all).
#[allow(clippy::too_many_arguments)]
fn build_inline_node(
    ctx: &LayoutCtx,
    dom: &Dom,
    node_id: NodeId,
    leaves: &mut [Leaf],
    placements: &[Option<Rect>],
    fallback_x: f32,
    fallback_y: f32,
    width: f32,
    height: Option<f32>,
) -> Option<crate::LayoutNode> {
    let node = dom.get_node(node_id)?.clone();
    match node {
        Node::Text(_) => {
            let metrics = text_metrics_for_with_cache(dom, node_id, &ctx.style_cache);
            let mut lines: Vec<crate::TextLine> = Vec::new();
            let mut bbox: Option<Rect> = None;
            let mut previous: Option<Rect> = None;
            for (leaf, rect) in leaves.iter().zip(placements) {
                let (LeafKind::Word(word), Some(rect)) = (&leaf.kind, *rect) else {
                    continue;
                };
                if leaf.owner != node_id {
                    continue;
                }
                let (space, gap) = if leaf.space_before {
                    (" ", leaf.space_width)
                } else {
                    ("", 0.0)
                };
                // Justified words sit further apart than the text's
                // own spacing, so each is drawn by itself.
                let follows = previous
                    .is_some_and(|p| p.y == rect.y && (rect.x - p.right - gap).abs() < 0.01);
                match lines.last_mut() {
                    Some(line) if follows => {
                        line.text.push_str(space);
                        line.text.push_str(word);
                    }
                    _ => lines.push(metrics.line(rect.x, rect.y, word.clone())),
                }
                previous = Some(rect);
                bbox = Some(bbox.map_or(rect, |b| b.union(rect)));
            }
            let bbox = bbox.unwrap_or_else(|| Rect::from_xywh(fallback_x, fallback_y, 0.0, 0.0));
            let box_model = BoxModel {
                content: LayoutDimensions {
                    x: bbox.x,
                    y: bbox.y,
                    width: bbox.width,
                    height: bbox.height,
                },
                ..BoxModel::default()
            };
            Some(crate::LayoutNode {
                node_id,
                box_model,
                children: Vec::new(),
                lines,
            })
        }
        Node::Element(_) => {
            let style = ctx.style(dom, node_id);
            if style.display == "none" || style.is_out_of_flow() {
                return None;
            }
            // `<img>` resolves `display: inline` like any
            // element, but it laid out as an atomic replaced
            // box (M3-52); take its placed subtree the same way.
            if style.display != "inline"
                || crate::measure::is_img_element(dom, node_id)
                || crate::measure::is_form_control(dom, node_id)
            {
                // Atomic box: take its placed subtree.
                for (i, leaf) in leaves.iter_mut().enumerate() {
                    if leaf.owner == node_id {
                        if let LeafKind::Atomic(slot) = &mut leaf.kind {
                            if let Some(placed) = slot.take() {
                                let _ = placements[i];
                                return Some(placed.node);
                            }
                        }
                    }
                }
                return Some(zero_inline_node(node_id, fallback_x, fallback_y));
            }
            // Pure inline element: union of its children's
            // border boxes.
            let children_ids = dom.get_children(node_id).unwrap_or_default();
            let mut children = Vec::new();
            for child_id in &children_ids {
                if let Some(child_node) = build_inline_node(
                    ctx, dom, *child_id, leaves, placements, fallback_x, fallback_y, width, height,
                ) {
                    children.push(child_node);
                }
            }
            let bbox = children
                .iter()
                .map(border_rect)
                .reduce(|a, b| a.union(b))
                .unwrap_or_else(|| Rect::from_xywh(fallback_x, fallback_y, 0.0, 0.0));
            let geom = resolve_geometry(&style, width, height, None, None, None, false);
            let mut layout_node = crate::LayoutNode {
                node_id,
                box_model: BoxModel {
                    margin: EdgeSizes {
                        top: geom.margin_top,
                        right: geom.margin_right,
                        bottom: geom.margin_bottom,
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
                        x: bbox.x,
                        y: bbox.y,
                        width: bbox.width,
                        height: bbox.height,
                    },
                },
                children,
                lines: Vec::new(),
            };
            if style.position == "relative" {
                let mut placed = Placed::new(std::mem::replace(
                    &mut layout_node,
                    zero_inline_node(node_id, bbox.x, bbox.y),
                ));
                apply_relative_shift(&mut placed, &style, width, height);
                layout_node = placed.node;
            }
            Some(layout_node)
        }
        Node::Comment(_) | Node::Document(_) => {
            Some(zero_inline_node(node_id, fallback_x, fallback_y))
        }
    }
}

fn border_rect(node: &crate::LayoutNode) -> Rect {
    let bm = &node.box_model;
    Rect::from_xywh(
        bm.content.x - bm.padding.left - bm.border.left,
        bm.content.y - bm.padding.top - bm.border.top,
        bm.content.width + bm.padding.left + bm.padding.right + bm.border.left + bm.border.right,
        bm.content.height + bm.padding.top + bm.padding.bottom + bm.border.top + bm.border.bottom,
    )
}

fn zero_inline_node(node_id: NodeId, x: f32, y: f32) -> crate::LayoutNode {
    let mut box_model = BoxModel::default();
    box_model.content.x = x;
    box_model.content.y = y;
    crate::LayoutNode {
        node_id,
        box_model,
        children: Vec::new(),
        lines: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_dom::Dom;

    fn run(words: &str, width: f32) -> InlineResult {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let text = dom.create_text(words);
        dom.append_child(div, text).unwrap();
        let sheet = spiral_fmt::parse_css("div { width: 1000px; }").expect("css parse");
        let no_images = std::collections::HashMap::new();
        let ctx = LayoutCtx {
            viewport: LayoutDimensions {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 600.0,
            },
            image_sizes: &no_images,
            style_cache: std::rc::Rc::new(std::cell::RefCell::new(
                crate::style::OwnedStyleCache::new(&sheet),
            )),
        };
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        layout_inline_run(InlineInput {
            ctx: &ctx,
            dom: &dom,
            container_id: div,
            child_ids: vec![text],
            content_x: 0.0,
            start_y: 0.0,
            width,
            height: None,
            floats: &[],
            container_style: &style,
        })
        .expect("inline run")
    }

    #[test]
    fn words_wrap_to_the_line_width() {
        // M3-57 shaped advances: pick a width fitting
        // exactly two words (plus slack), so the third
        // wraps to a second 20px line.
        let shaped = |word: &str| {
            crate::fonts::shaped_width_px(word, crate::fonts::TextFont::default(), 16.0)
        };
        let two_words = shaped("aaaa") + shaped(" ") + shaped("bbbb");
        let result = run("aaaa bbbb cccc", two_words + 1.0);
        assert!(result.has_content);
        assert_eq!(result.height, 40.0);
        let node = &result.nodes[0];
        assert!(
            (node.box_model.content.width - two_words).abs() < 1e-3,
            "line width {} vs shaped {two_words}",
            node.box_model.content.width
        );
        assert_eq!(node.box_model.content.height, 40.0);
    }

    #[test]
    fn whitespace_only_run_has_no_height() {
        let result = run("   \n\t  ", 80.0);
        assert!(!result.has_content);
        assert_eq!(result.height, 0.0);
        assert_eq!(result.nodes.len(), 1);
        assert_eq!(result.nodes[0].box_model.content.width, 0.0);
    }
}
