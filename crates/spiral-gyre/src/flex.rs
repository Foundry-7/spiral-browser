//! Flexbox layout (CSS Flexbox 1): row and column directions,
//! wrapping, flexible length resolution with min/max freezing,
//! `justify-content`/`align-content` distribution, per-item
//! alignment, gaps, `order`, auto margins, and reverse
//! directions. Text children become anonymous flex items.
//!
//! Deliberate approximations, recorded in the M2-07 task Result:
//! `baseline` alignment behaves as `flex-start` (this engine has
//! no font baseline metrics), the automatic minimum size in the
//! column direction is zero rather than min-content height, and
//! direction is left-to-right only (`start`/`end` map to
//! `flex-start`/`flex-end` on the cross axis).

use crate::block::{
    apply_relative_shift, border_box_size, containing_block_for, layout_box, layout_text_box, Hint,
    LayoutCtx, PendingAbspos, Placed,
};
use crate::measure::{
    content_min_content_width_with_cache, horizontal_extras, is_auto_size,
    max_content_width_with_cache, max_height_content, max_width_content,
    min_content_width_with_cache, min_height_content, min_width_content, non_auto_length,
    specified_content_height, specified_content_width, vertical_extras,
};
use crate::style::ResolvedStyle;
use spiral_core::{Error, Result};
use spiral_dom::{Dom, Node, NodeId};
use spiral_fmt::Value;

/// Inputs for laying out a flex container's items.
pub(crate) struct FlexInput<'a> {
    pub ctx: &'a LayoutCtx<'a>,
    pub dom: &'a Dom,
    pub container_id: NodeId,
    pub container_style: &'a ResolvedStyle,
    pub content_x: f32,
    pub content_top: f32,
    pub content_width: f32,
    /// Definite content height (specified/`forced`), if any.
    pub content_height: Option<f32>,
}

/// Outcome: item nodes in order-modified order, out-of-flow
/// descendants, and the container's auto content height.
pub(crate) struct FlexResult {
    pub nodes: Vec<crate::LayoutNode>,
    pub pending: Vec<PendingAbspos>,
    pub auto_height: f32,
}

#[derive(Clone)]
struct FlexItem {
    node_id: NodeId,
    is_text: bool,
    style: Option<ResolvedStyle>,
    order: i32,
    grow: f32,
    shrink: f32,
    base_main: f32,
    hypothetical_main: f32,
    main_size: f32,
    min_main: f32,
    max_main: f32,
    margin_main_start: f32,
    margin_main_end: f32,
    margin_main_start_auto: bool,
    margin_main_end_auto: bool,
    margin_cross_start: f32,
    margin_cross_end: f32,
    margin_cross_start_auto: bool,
    margin_cross_end_auto: bool,
    border_padding_main: f32,
    border_padding_cross: f32,
    specified_cross: Option<f32>,
    min_cross: f32,
    max_cross: f32,
    cross_content: f32,
    /// Column direction only: the width the item was laid out at
    /// when it is definite (specified or stretched), otherwise
    /// `None` and shrink-to-fit applies.
    cross_forced_width: Option<f32>,
    align_self: String,
    placed: Option<Placed>,
}

impl FlexItem {
    fn outer_main(&self, size: f32) -> f32 {
        size + self.border_padding_main + self.margin_main_start + self.margin_main_end
    }

    fn outer_cross(&self) -> f32 {
        self.cross_content
            + self.border_padding_cross
            + self.margin_cross_start
            + self.margin_cross_end
    }
}

fn is_auto(val: &Value) -> bool {
    matches!(val, Value::Keyword(kw) if kw.eq_ignore_ascii_case("auto"))
}

/// Resolve a `flex-basis` to a content-box size in the
/// `box-sizing` box, converted to a content size. `None` means
/// the basis is `auto`/`content`/indefinite-percentage and the
/// caller falls back to the specified size or content measure.
fn resolve_basis_content(
    style: &ResolvedStyle,
    container_main: Option<f32>,
    extras_main: f32,
) -> Option<f32> {
    let basis = style.flex_basis.as_ref()?;
    let specified = match basis {
        Value::Length(px) => *px,
        Value::Number(n) => *n,
        Value::Percentage(pct) => pct / 100.0 * container_main?,
        _ => return None,
    };
    if style.box_sizing == "border-box" {
        Some((specified - extras_main).max(0.0))
    } else {
        Some(specified)
    }
}

fn effective_align(container: &ResolvedStyle, item: &ResolvedStyle) -> String {
    let value = if item.align_self == "auto" {
        container.align_items.clone()
    } else {
        item.align_self.clone()
    };
    match value.as_str() {
        "normal" => "stretch".to_string(),
        "start" | "left" | "self-start" => "flex-start".to_string(),
        "end" | "right" | "self-end" => "flex-end".to_string(),
        other => other.to_string(),
    }
}

/// `(start offset, extra between boxes)` for a distribution
/// keyword over `free` space and `count` boxes.
fn distribution(value: &str, free: f32, count: usize) -> (f32, f32) {
    let free = free.max(0.0);
    match value {
        "center" => (free / 2.0, 0.0),
        "flex-end" | "end" | "right" | "bottom" => (free, 0.0),
        "space-between" if count > 1 => (0.0, free / (count - 1) as f32),
        "space-around" if count > 0 => {
            let unit = free / count as f32;
            (unit / 2.0, unit)
        }
        "space-evenly" => {
            let unit = free / (count + 1) as f32;
            (unit, unit)
        }
        _ => (0.0, 0.0),
    }
}

struct MainSizing {
    base: f32,
    grow: f32,
    shrink: f32,
    min: f32,
    max: f32,
    margins: f32,
}

/// Resolve flexible lengths (§9.7): grow/shrink from the
/// hypothetical main sizes, freezing items at their min/max
/// limits and redistributing the remaining space.
fn resolve_flexible_lengths(
    container_main: f32,
    gaps_total: f32,
    sizings: &[MainSizing],
) -> Vec<f32> {
    let mut sizes: Vec<f32> = sizings
        .iter()
        .map(|s| s.base.clamp(s.min, s.max.max(s.min)))
        .collect();
    let outer_total = |sizes: &[f32]| -> f32 {
        sizings
            .iter()
            .zip(sizes)
            .map(|(s, size)| size + s.margins)
            .sum::<f32>()
            + gaps_total
    };
    let mut frozen = vec![false; sizings.len()];
    loop {
        let free = container_main - outer_total(&sizes);
        if free.abs() < 0.01 {
            break;
        }
        let mut clamped_any = false;
        let mut proposed: Vec<Option<f32>> = Vec::with_capacity(sizes.len());
        if free > 0.0 {
            let total_grow: f32 = sizings
                .iter()
                .zip(&frozen)
                .filter(|(s, f)| !**f && s.grow > 0.0)
                .map(|(s, _)| s.grow)
                .sum();
            if total_grow <= 0.0 {
                break;
            }
            for (i, sizing) in sizings.iter().enumerate() {
                if frozen[i] || sizing.grow <= 0.0 {
                    proposed.push(None);
                    continue;
                }
                let target = sizes[i] + free * sizing.grow / total_grow;
                if target > sizing.max {
                    proposed.push(Some(sizing.max));
                } else {
                    proposed.push(None);
                }
            }
            // Apply clamps first; only distribute when nothing
            // clamped this round.
            for (i, prop) in proposed.iter().enumerate() {
                if let Some(limit) = prop {
                    sizes[i] = *limit;
                    frozen[i] = true;
                    clamped_any = true;
                }
            }
            if clamped_any {
                continue;
            }
            for (i, sizing) in sizings.iter().enumerate() {
                if !frozen[i] && sizing.grow > 0.0 {
                    sizes[i] += free * sizing.grow / total_grow;
                }
            }
            break;
        } else {
            let total_scaled: f32 = sizings
                .iter()
                .zip(&frozen)
                .filter(|(s, f)| !**f && s.shrink > 0.0)
                .map(|(s, _)| s.shrink * s.base)
                .sum();
            if total_scaled <= 0.0 {
                break;
            }
            for (i, sizing) in sizings.iter().enumerate() {
                if frozen[i] || sizing.shrink <= 0.0 {
                    proposed.push(None);
                    continue;
                }
                let scaled = sizing.shrink * sizing.base;
                let target = sizes[i] + free * scaled / total_scaled;
                if target < sizing.min {
                    proposed.push(Some(sizing.min));
                } else {
                    proposed.push(None);
                }
            }
            for (i, prop) in proposed.iter().enumerate() {
                if let Some(limit) = prop {
                    sizes[i] = *limit;
                    frozen[i] = true;
                    clamped_any = true;
                }
            }
            if clamped_any {
                continue;
            }
            for (i, sizing) in sizings.iter().enumerate() {
                if !frozen[i] && sizing.shrink > 0.0 {
                    let scaled = sizing.shrink * sizing.base;
                    sizes[i] = (sizes[i] + free * scaled / total_scaled).max(sizing.min);
                }
            }
            break;
        }
    }
    sizes
}

fn form_lines(outer_sizes: &[f32], container_main: f32, gap: f32, wrap: bool) -> Vec<Vec<usize>> {
    if outer_sizes.is_empty() {
        return Vec::new();
    }
    if !wrap {
        return vec![(0..outer_sizes.len()).collect()];
    }
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut used = 0.0_f32;
    for (i, &size) in outer_sizes.iter().enumerate() {
        let extra = if current.is_empty() { size } else { gap + size };
        if !current.is_empty() && used + extra > container_main {
            lines.push(std::mem::take(&mut current));
            used = size;
        } else {
            used += extra;
        }
        current.push(i);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Re-layout an item at the given forced main/cross content sizes.
#[allow(clippy::too_many_arguments)]
fn relayout_item(
    ctx: &LayoutCtx,
    dom: &Dom,
    item: &FlexItem,
    origin_x: f32,
    origin_y: f32,
    forced_main: Option<f32>,
    forced_cross: Option<f32>,
    container_width: f32,
    container_height: Option<f32>,
    row: bool,
) -> Result<Placed> {
    if item.is_text {
        let cross_width = if row {
            forced_main
        } else {
            forced_cross.or(item.cross_forced_width)
        };
        let available = if row {
            forced_main.unwrap_or(container_width)
        } else {
            cross_width.unwrap_or(container_width)
        };
        let mut placed = layout_text_box(
            ctx,
            dom,
            item.node_id,
            origin_x,
            origin_y,
            available,
            if row { forced_main } else { cross_width },
        )?;
        if !row {
            if let Some(main) = forced_main {
                placed.node.box_model.content.height = main;
            }
        } else if let Some(cross) = forced_cross {
            placed.node.box_model.content.height = cross;
        }
        Ok(placed)
    } else {
        let hint = Hint {
            forced_width: if row {
                forced_main
            } else {
                forced_cross.or(item.cross_forced_width)
            },
            forced_height: if row { forced_cross } else { forced_main },
            shrink_to_fit: !row && forced_cross.is_none() && item.cross_forced_width.is_none(),
            blockify: true,
            collapse_blocked: true,
            ..Hint::default()
        };
        layout_box(
            ctx,
            dom,
            item.node_id,
            origin_x,
            origin_y,
            container_width,
            container_height,
            &hint,
        )
    }
}

fn text_item(node_id: NodeId) -> FlexItem {
    FlexItem {
        node_id,
        is_text: true,
        style: None,
        order: 0,
        grow: 0.0,
        shrink: 1.0,
        base_main: 0.0,
        hypothetical_main: 0.0,
        main_size: 0.0,
        min_main: 0.0,
        max_main: f32::INFINITY,
        margin_main_start: 0.0,
        margin_main_end: 0.0,
        margin_main_start_auto: false,
        margin_main_end_auto: false,
        margin_cross_start: 0.0,
        margin_cross_end: 0.0,
        margin_cross_start_auto: false,
        margin_cross_end_auto: false,
        border_padding_main: 0.0,
        border_padding_cross: 0.0,
        specified_cross: None,
        min_cross: 0.0,
        max_cross: f32::INFINITY,
        cross_content: 0.0,
        cross_forced_width: None,
        align_self: "stretch".to_string(),
        placed: None,
    }
}

/// Lay out a flex container (see module docs).
pub(crate) fn layout_flex(input: FlexInput) -> Result<FlexResult> {
    let FlexInput {
        ctx,
        dom,
        container_id,
        container_style,
        content_x,
        content_top,
        content_width,
        content_height,
    } = input;
    let column = container_style.flex_direction.starts_with("column");
    let reverse = container_style.flex_direction.ends_with("reverse");
    let wrap_reverse = container_style.flex_wrap == "wrap-reverse";
    let wrap = container_style.flex_wrap == "wrap" || wrap_reverse;

    let children = dom.get_children(container_id).unwrap_or_default();
    let mut pending: Vec<PendingAbspos> = Vec::new();
    let mut items: Vec<FlexItem> = Vec::new();

    for child_id in &children {
        let style = ctx.style(dom, *child_id);
        if style.display == "none" {
            continue;
        }
        if style.is_out_of_flow() {
            pending.push(PendingAbspos {
                node_id: *child_id,
                parent_id: container_id,
                static_x: content_x,
                static_y: content_top,
                cb: containing_block_for(ctx, dom, *child_id),
            });
            continue;
        }
        if matches!(dom.get_node(*child_id), Some(Node::Text(_))) {
            // Whitespace-only text is not rendered and generates
            // no flex item (Flexbox §4). Preserved whitespace
            // under `pre`-like modes is content.
            let whitespace_only = match dom.get_node(*child_id) {
                Some(Node::Text(t)) => !crate::measure::white_space_has_content(
                    &t.content,
                    crate::measure::white_space_mode_for(dom, *child_id, &ctx.style_cache),
                ),
                _ => false,
            };
            if !whitespace_only {
                items.push(text_item(*child_id));
            }
            continue;
        }
        items.push(placeholder_item(*child_id, &style));
    }
    items.sort_by_key(|item| item.order);

    if column {
        layout_column(
            ctx,
            dom,
            container_style,
            content_x,
            content_top,
            content_width,
            content_height,
            wrap,
            wrap_reverse,
            reverse,
            &mut items,
            &mut pending,
        )
    } else {
        layout_row(
            ctx,
            dom,
            container_style,
            content_x,
            content_top,
            content_width,
            content_height,
            wrap,
            wrap_reverse,
            reverse,
            &mut items,
            &mut pending,
        )
    }
}

fn placeholder_item(node_id: NodeId, style: &ResolvedStyle) -> FlexItem {
    FlexItem {
        node_id,
        is_text: false,
        style: Some(style.clone()),
        order: style.order,
        grow: style.flex_grow,
        shrink: style.flex_shrink,
        base_main: 0.0,
        hypothetical_main: 0.0,
        main_size: 0.0,
        min_main: 0.0,
        max_main: f32::INFINITY,
        margin_main_start: 0.0,
        margin_main_end: 0.0,
        margin_main_start_auto: false,
        margin_main_end_auto: false,
        margin_cross_start: 0.0,
        margin_cross_end: 0.0,
        margin_cross_start_auto: false,
        margin_cross_end_auto: false,
        border_padding_main: 0.0,
        border_padding_cross: 0.0,
        specified_cross: None,
        min_cross: 0.0,
        max_cross: f32::INFINITY,
        cross_content: 0.0,
        cross_forced_width: None,
        align_self: "stretch".to_string(),
        placed: None,
    }
}

fn fill_common(
    item: &mut FlexItem,
    style: &ResolvedStyle,
    container_width: f32,
    container_height: Option<f32>,
    container_style: &ResolvedStyle,
    row: bool,
) {
    let (extras_h, _) = horizontal_extras(style, container_width);
    let (extras_v, _) = vertical_extras(style, container_width);
    let (main_extras, cross_extras) = if row {
        (extras_h, extras_v)
    } else {
        (extras_v, extras_h)
    };
    item.border_padding_main = main_extras;
    item.border_padding_cross = cross_extras;
    let margins = if row {
        (
            non_auto_length(&style.margin_left, container_width),
            non_auto_length(&style.margin_right, container_width),
            non_auto_length(&style.margin_top, container_width),
            non_auto_length(&style.margin_bottom, container_width),
            is_auto(&style.margin_left),
            is_auto(&style.margin_right),
            is_auto(&style.margin_top),
            is_auto(&style.margin_bottom),
        )
    } else {
        (
            non_auto_length(&style.margin_top, container_width),
            non_auto_length(&style.margin_bottom, container_width),
            non_auto_length(&style.margin_left, container_width),
            non_auto_length(&style.margin_right, container_width),
            is_auto(&style.margin_top),
            is_auto(&style.margin_bottom),
            is_auto(&style.margin_left),
            is_auto(&style.margin_right),
        )
    };
    item.margin_main_start = margins.0;
    item.margin_main_end = margins.1;
    item.margin_cross_start = margins.2;
    item.margin_cross_end = margins.3;
    item.margin_main_start_auto = margins.4;
    item.margin_main_end_auto = margins.5;
    item.margin_cross_start_auto = margins.6;
    item.margin_cross_end_auto = margins.7;
    item.align_self = effective_align(container_style, style);

    if row {
        item.specified_cross = specified_content_height(style, container_width, container_height);
        item.min_cross = min_height_content(style, container_width, container_height);
        item.max_cross =
            max_height_content(style, container_width, container_height).unwrap_or(f32::INFINITY);
    } else {
        item.specified_cross = specified_content_width(style, container_width);
        item.min_cross = min_width_content(style, container_width);
        item.max_cross = max_width_content(style, container_width).unwrap_or(f32::INFINITY);
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_row(
    ctx: &LayoutCtx,
    dom: &Dom,
    container_style: &ResolvedStyle,
    content_x: f32,
    content_top: f32,
    content_width: f32,
    content_height: Option<f32>,
    wrap: bool,
    wrap_reverse: bool,
    reverse: bool,
    items: &mut [FlexItem],
    pending: &mut Vec<PendingAbspos>,
) -> Result<FlexResult> {
    let column_gap = crate::block::resolve_length(&container_style.column_gap, content_width);
    let row_gap = crate::block::resolve_length(&container_style.row_gap, content_width);

    // Base and hypothetical main sizes, then provisional layout
    // for cross sizes.
    for item in items.iter_mut() {
        if item.is_text {
            let base = max_content_width_with_cache(
                dom,
                &ctx.style_cache,
                item.node_id,
                content_width,
                ctx.image_sizes,
            );
            item.base_main = base;
            item.min_main = min_content_width_with_cache(
                dom,
                &ctx.style_cache,
                item.node_id,
                content_width,
                ctx.image_sizes,
            );
            item.hypothetical_main = base.clamp(item.min_main, item.max_main);
            item.main_size = item.hypothetical_main;
            item.align_self = effective_align(container_style, &ResolvedStyle::default());
            let placed = layout_text_box(
                ctx,
                dom,
                item.node_id,
                content_x,
                content_top,
                item.hypothetical_main,
                Some(item.hypothetical_main),
            )?;
            item.cross_content = placed.node.box_model.content.height;
            item.placed = Some(placed);
            continue;
        }
        let Some(style) = item.style.clone() else {
            return Err(Error::Layout(
                "flex element item without a resolved style".to_string(),
            ));
        };
        fill_common(
            item,
            &style,
            content_width,
            content_height,
            container_style,
            true,
        );
        let basis = resolve_basis_content(&style, Some(content_width), item.border_padding_main);
        let specified = specified_content_width(&style, content_width);
        let base = basis.or(specified).unwrap_or_else(|| {
            max_content_width_with_cache(
                dom,
                &ctx.style_cache,
                item.node_id,
                content_width,
                ctx.image_sizes,
            )
        });
        item.base_main = base;
        let auto_min = match &style.min_width {
            Some(min) if !is_auto_size(min) => min_width_content(&style, content_width),
            _ => {
                if style.overflow_x == "visible" {
                    content_min_content_width_with_cache(
                        dom,
                        &ctx.style_cache,
                        item.node_id,
                        content_width,
                        ctx.image_sizes,
                    )
                } else {
                    0.0
                }
            }
        };
        item.min_main = auto_min;
        item.max_main = max_width_content(&style, content_width).unwrap_or(f32::INFINITY);
        item.hypothetical_main = base.clamp(item.min_main, item.max_main.max(item.min_main));
        item.main_size = item.hypothetical_main;
        let placed = relayout_item(
            ctx,
            dom,
            item,
            content_x,
            content_top,
            Some(item.hypothetical_main),
            None,
            content_width,
            content_height,
            true,
        )?;
        // The provisional box height is the cross size: the
        // specified height when `height` is set (layout already
        // applied it), otherwise the content height.
        item.cross_content = match item.specified_cross {
            Some(specified) => specified,
            None => placed.node.box_model.content.height,
        };
        item.placed = Some(placed);
    }

    let outer_sizes: Vec<f32> = items
        .iter()
        .map(|item| item.outer_main(item.hypothetical_main))
        .collect();
    let lines = form_lines(&outer_sizes, content_width, column_gap, wrap);

    struct LineInfo {
        indices: Vec<usize>,
        main_remaining: f32,
        cross_natural: f32,
    }
    let mut line_infos: Vec<LineInfo> = Vec::new();
    for line in &lines {
        let gaps_total = column_gap * (line.len().saturating_sub(1)) as f32;
        let sizings: Vec<MainSizing> = line
            .iter()
            .map(|&i| MainSizing {
                base: items[i].hypothetical_main,
                grow: items[i].grow,
                shrink: items[i].shrink,
                min: items[i].min_main,
                max: items[i].max_main,
                margins: items[i].border_padding_main
                    + items[i].margin_main_start
                    + items[i].margin_main_end,
            })
            .collect();
        let sizes = resolve_flexible_lengths(content_width, gaps_total, &sizings);
        for (slot, &i) in line.iter().enumerate() {
            items[i].main_size = sizes[slot];
            if (sizes[slot] - items[i].hypothetical_main).abs() > 0.01 {
                let placed = relayout_item(
                    ctx,
                    dom,
                    &items[i],
                    content_x,
                    content_top,
                    Some(sizes[slot]),
                    None,
                    content_width,
                    content_height,
                    true,
                )?;
                items[i].cross_content = if items[i].specified_cross.is_some() {
                    items[i].specified_cross.unwrap_or(0.0)
                } else {
                    placed.node.box_model.content.height
                };
                items[i].placed = Some(placed);
            }
        }
        // Auto main margins absorb any remaining free space.
        let used: f32 = line
            .iter()
            .map(|&i| items[i].outer_main(items[i].main_size))
            .sum();
        let mut remaining = (content_width - used - gaps_total).max(0.0);
        if remaining > 0.0 {
            let auto_count: usize = line
                .iter()
                .map(|&i| {
                    items[i].margin_main_start_auto as usize
                        + items[i].margin_main_end_auto as usize
                })
                .sum();
            if auto_count > 0 {
                let each = remaining / auto_count as f32;
                for &i in line {
                    if items[i].margin_main_start_auto {
                        items[i].margin_main_start += each;
                    }
                    if items[i].margin_main_end_auto {
                        items[i].margin_main_end += each;
                    }
                }
                remaining = 0.0;
            }
        }
        let cross_natural = line
            .iter()
            .map(|&i| items[i].outer_cross())
            .fold(0.0, f32::max);
        line_infos.push(LineInfo {
            indices: line.clone(),
            main_remaining: remaining,
            cross_natural,
        });
    }

    // Cross-axis distribution of the lines themselves.
    let natural_total: f32 = line_infos.iter().map(|l| l.cross_natural).sum::<f32>()
        + row_gap * (line_infos.len().saturating_sub(1)) as f32;
    let (content_start, between_extra, stretch_each) = match content_height {
        Some(height) => {
            let free = height - natural_total;
            if container_style.align_content == "normal"
                || container_style.align_content == "stretch"
            {
                let each = if free > 0.0 && !line_infos.is_empty() {
                    free / line_infos.len() as f32
                } else {
                    0.0
                };
                (0.0, 0.0, each)
            } else {
                let (start, between) =
                    distribution(&container_style.align_content, free, line_infos.len());
                (start, between, 0.0)
            }
        }
        None => (0.0, 0.0, 0.0),
    };
    let cross_extent =
        content_height.unwrap_or(natural_total + stretch_each * line_infos.len() as f32);

    let mut nodes: Vec<crate::LayoutNode> = Vec::new();
    let mut line_cursor = content_top + content_start;
    for info in &line_infos {
        let line_cross = info.cross_natural + stretch_each;
        let line_y = if wrap_reverse {
            content_top + cross_extent - (line_cursor - content_top) - line_cross
        } else {
            line_cursor
        };
        let (justify_start, justify_extra) = distribution(
            &container_style.justify_content,
            info.main_remaining,
            info.indices.len(),
        );
        let mut cursor_x = content_x + justify_start;
        for &i in &info.indices {
            let item = &mut items[i];
            // Cross auto margins absorb free cross space.
            let mut free_cross = (line_cross - item.outer_cross()).max(0.0);
            if (item.margin_cross_start_auto || item.margin_cross_end_auto) && free_cross > 0.0 {
                let count =
                    item.margin_cross_start_auto as usize + item.margin_cross_end_auto as usize;
                let each = free_cross / count as f32;
                if item.margin_cross_start_auto {
                    item.margin_cross_start += each;
                }
                if item.margin_cross_end_auto {
                    item.margin_cross_end += each;
                }
                free_cross = 0.0;
            }
            let align = item.align_self.clone();
            let final_cross = if align == "stretch"
                && item.specified_cross.is_none()
                && !item.margin_cross_start_auto
                && !item.margin_cross_end_auto
            {
                let target = line_cross
                    - item.margin_cross_start
                    - item.margin_cross_end
                    - item.border_padding_cross;
                target.clamp(item.min_cross, item.max_cross.max(item.min_cross))
            } else {
                item.cross_content
            };
            if (final_cross - item.cross_content).abs() > 0.01 {
                let placed = relayout_item(
                    ctx,
                    dom,
                    item,
                    content_x,
                    content_top,
                    Some(item.main_size),
                    Some(final_cross),
                    content_width,
                    content_height,
                    true,
                )?;
                item.placed = Some(placed);
                item.cross_content = final_cross;
            }
            let free_cross = (line_cross - item.outer_cross()).max(0.0);
            let cross_off = match align.as_str() {
                "center" => free_cross / 2.0,
                "flex-end" => free_cross,
                _ => 0.0,
            };
            let border_y = line_y + cross_off + item.margin_cross_start;
            let border_x = cursor_x + item.margin_main_start;
            let mut placed = item
                .placed
                .take()
                .ok_or_else(|| Error::Layout("flex item lost its placed box".to_string()))?;
            let bm = placed.node.box_model;
            let prov_bx = bm.content.x - bm.padding.left - bm.border.left;
            let prov_by = bm.content.y - bm.padding.top - bm.border.top;
            let (border_w, _) = border_box_size(&placed.node);
            let target_x = if reverse {
                content_x + content_width - (border_x - content_x) - border_w
            } else {
                border_x
            };
            placed.shift(target_x - prov_bx, border_y - prov_by);
            placed.node.box_model.margin.left = item.margin_main_start;
            placed.node.box_model.margin.right = item.margin_main_end;
            placed.node.box_model.margin.top = item.margin_cross_start;
            placed.node.box_model.margin.bottom = item.margin_cross_end;
            if let Some(style) = &item.style {
                let style = style.clone();
                apply_relative_shift(&mut placed, &style, content_width, content_height);
            }
            pending.append(&mut placed.pending);
            nodes.push(placed.node);
            cursor_x += item.outer_main(item.main_size) + column_gap + justify_extra;
        }
        line_cursor += line_cross + row_gap + between_extra;
    }

    Ok(FlexResult {
        nodes,
        pending: std::mem::take(pending),
        auto_height: natural_total,
    })
}

#[allow(clippy::too_many_arguments)]
fn layout_column(
    ctx: &LayoutCtx,
    dom: &Dom,
    container_style: &ResolvedStyle,
    content_x: f32,
    content_top: f32,
    content_width: f32,
    content_height: Option<f32>,
    wrap: bool,
    wrap_reverse: bool,
    reverse: bool,
    items: &mut [FlexItem],
    pending: &mut Vec<PendingAbspos>,
) -> Result<FlexResult> {
    let row_gap = crate::block::resolve_length(&container_style.row_gap, content_width);
    let column_gap = crate::block::resolve_length(&container_style.column_gap, content_width);

    for item in items.iter_mut() {
        if item.is_text {
            let metrics_w = max_content_width_with_cache(
                dom,
                &ctx.style_cache,
                item.node_id,
                content_width,
                ctx.image_sizes,
            );
            let align = effective_align(container_style, &ResolvedStyle::default());
            item.align_self = align.clone();
            let cross = if align == "stretch" || item.specified_cross.is_some() {
                content_width
            } else {
                metrics_w
                    .min(content_width)
                    .max(min_content_width_with_cache(
                        dom,
                        &ctx.style_cache,
                        item.node_id,
                        content_width,
                        ctx.image_sizes,
                    ))
            };
            item.cross_forced_width = Some(cross);
            item.cross_content = cross;
            let placed = layout_text_box(
                ctx,
                dom,
                item.node_id,
                content_x,
                content_top,
                cross,
                Some(cross),
            )?;
            item.base_main = placed.node.box_model.content.height;
            item.hypothetical_main = item.base_main;
            item.main_size = item.base_main;
            item.placed = Some(placed);
            continue;
        }
        let Some(style) = item.style.clone() else {
            return Err(Error::Layout(
                "flex element item without a resolved style".to_string(),
            ));
        };
        fill_common(
            item,
            &style,
            content_width,
            content_height,
            container_style,
            false,
        );
        // Cross (width) first: specified, stretched, or shrink.
        if let Some(specified) = item.specified_cross {
            item.cross_forced_width = Some(specified);
        } else if item.align_self == "stretch"
            && !item.margin_cross_start_auto
            && !item.margin_cross_end_auto
        {
            let fill = content_width
                - item.margin_cross_start
                - item.margin_cross_end
                - item.border_padding_cross;
            item.cross_forced_width =
                Some(fill.clamp(item.min_cross, item.max_cross.max(item.min_cross)));
        }
        let placed = relayout_item(
            ctx,
            dom,
            item,
            content_x,
            content_top,
            None,
            None,
            content_width,
            content_height,
            false,
        )?;
        item.cross_content = placed.node.box_model.content.width;
        let basis = resolve_basis_content(&style, content_height, item.border_padding_main);
        let specified_main = specified_content_height(&style, content_width, content_height);
        let base = basis
            .or(specified_main)
            .unwrap_or(placed.node.box_model.content.height);
        item.base_main = base;
        item.min_main = min_height_content(&style, content_width, content_height);
        item.max_main =
            max_height_content(&style, content_width, content_height).unwrap_or(f32::INFINITY);
        item.hypothetical_main = base.clamp(item.min_main, item.max_main.max(item.min_main));
        item.main_size = item.hypothetical_main;
        item.placed = Some(placed);
    }

    let outer_sizes: Vec<f32> = items
        .iter()
        .map(|item| item.outer_main(item.hypothetical_main))
        .collect();
    let can_wrap = wrap && content_height.is_some();
    let lines = match content_height {
        Some(height) => form_lines(&outer_sizes, height, row_gap, can_wrap),
        None => form_lines(&outer_sizes, f32::INFINITY, row_gap, false),
    };

    struct LineInfo {
        indices: Vec<usize>,
        main_remaining: f32,
        cross_natural: f32,
        main_natural_total: f32,
    }
    let mut line_infos: Vec<LineInfo> = Vec::new();
    for line in &lines {
        let gaps_total = row_gap * (line.len().saturating_sub(1)) as f32;
        if let Some(height) = content_height {
            let sizings: Vec<MainSizing> = line
                .iter()
                .map(|&i| MainSizing {
                    base: items[i].hypothetical_main,
                    grow: items[i].grow,
                    shrink: items[i].shrink,
                    min: items[i].min_main,
                    max: items[i].max_main,
                    margins: items[i].border_padding_main
                        + items[i].margin_main_start
                        + items[i].margin_main_end,
                })
                .collect();
            let sizes = resolve_flexible_lengths(height, gaps_total, &sizings);
            for (slot, &i) in line.iter().enumerate() {
                items[i].main_size = sizes[slot];
                if (sizes[slot] - items[i].hypothetical_main).abs() > 0.01 {
                    let placed = relayout_item(
                        ctx,
                        dom,
                        &items[i],
                        content_x,
                        content_top,
                        Some(sizes[slot]),
                        None,
                        content_width,
                        content_height,
                        false,
                    )?;
                    items[i].placed = Some(placed);
                }
            }
        }
        let used: f32 = line
            .iter()
            .map(|&i| items[i].outer_main(items[i].main_size))
            .sum::<f32>()
            + gaps_total;
        let mut remaining = match content_height {
            Some(height) => (height - used).max(0.0),
            None => 0.0,
        };
        if remaining > 0.0 {
            let auto_count: usize = line
                .iter()
                .map(|&i| {
                    items[i].margin_main_start_auto as usize
                        + items[i].margin_main_end_auto as usize
                })
                .sum();
            if auto_count > 0 {
                let each = remaining / auto_count as f32;
                for &i in line {
                    if items[i].margin_main_start_auto {
                        items[i].margin_main_start += each;
                    }
                    if items[i].margin_main_end_auto {
                        items[i].margin_main_end += each;
                    }
                }
                remaining = 0.0;
            }
        }
        let main_natural_total = line
            .iter()
            .map(|&i| items[i].outer_main(items[i].main_size))
            .sum::<f32>()
            + gaps_total;
        let cross_natural = line
            .iter()
            .map(|&i| items[i].outer_cross())
            .fold(0.0, f32::max);
        line_infos.push(LineInfo {
            indices: line.clone(),
            main_remaining: remaining,
            cross_natural,
            main_natural_total,
        });
    }

    // align-content distributes columns across the width.
    let natural_cross_total: f32 = line_infos.iter().map(|l| l.cross_natural).sum::<f32>()
        + column_gap * (line_infos.len().saturating_sub(1)) as f32;
    let free_cross_total = content_width - natural_cross_total;
    let (content_start, between_extra, stretch_each) = if free_cross_total > 0.0
        && !line_infos.is_empty()
        && (container_style.align_content == "normal" || container_style.align_content == "stretch")
    {
        (0.0, 0.0, free_cross_total / line_infos.len() as f32)
    } else if free_cross_total > 0.0 {
        let (start, between) = distribution(
            &container_style.align_content,
            free_cross_total,
            line_infos.len(),
        );
        (start, between, 0.0)
    } else {
        (0.0, 0.0, 0.0)
    };

    let mut nodes: Vec<crate::LayoutNode> = Vec::new();
    let mut column_cursor = content_x + content_start;
    let mut auto_height = 0.0_f32;
    for info in &line_infos {
        auto_height = auto_height.max(info.main_natural_total);
        let line_cross = info.cross_natural + stretch_each;
        let column_x = if wrap_reverse {
            content_x + content_width - (column_cursor - content_x) - line_cross
        } else {
            column_cursor
        };
        let (justify_start, justify_extra) = distribution(
            &container_style.justify_content,
            info.main_remaining,
            info.indices.len(),
        );
        let mut cursor_y = content_top + justify_start;
        for &i in &info.indices {
            let item = &mut items[i];
            // Cross auto margins.
            let mut free_cross = (line_cross - item.outer_cross()).max(0.0);
            if (item.margin_cross_start_auto || item.margin_cross_end_auto) && free_cross > 0.0 {
                let count =
                    item.margin_cross_start_auto as usize + item.margin_cross_end_auto as usize;
                let each = free_cross / count as f32;
                if item.margin_cross_start_auto {
                    item.margin_cross_start += each;
                }
                if item.margin_cross_end_auto {
                    item.margin_cross_end += each;
                }
                free_cross = 0.0;
            }
            let align = item.align_self.clone();
            let final_cross = if align == "stretch"
                && item.specified_cross.is_none()
                && !item.margin_cross_start_auto
                && !item.margin_cross_end_auto
            {
                let target = line_cross
                    - item.margin_cross_start
                    - item.margin_cross_end
                    - item.border_padding_cross;
                target.clamp(item.min_cross, item.max_cross.max(item.min_cross))
            } else {
                item.cross_content
            };
            if (final_cross - item.cross_content).abs() > 0.01 {
                let placed = relayout_item(
                    ctx,
                    dom,
                    item,
                    content_x,
                    content_top,
                    Some(item.main_size),
                    Some(final_cross),
                    content_width,
                    content_height,
                    false,
                )?;
                item.placed = Some(placed);
                item.cross_content = final_cross;
            }
            let free_cross = (line_cross - item.outer_cross()).max(0.0);
            let cross_off = match align.as_str() {
                "center" => free_cross / 2.0,
                "flex-end" => free_cross,
                _ => 0.0,
            };
            let border_x = column_x + cross_off + item.margin_cross_start;
            let border_y = cursor_y + item.margin_main_start;
            let mut placed = item
                .placed
                .take()
                .ok_or_else(|| Error::Layout("flex item lost its placed box".to_string()))?;
            let bm = placed.node.box_model;
            let prov_bx = bm.content.x - bm.padding.left - bm.border.left;
            let prov_by = bm.content.y - bm.padding.top - bm.border.top;
            let (_, border_h) = border_box_size(&placed.node);
            let target_y = if reverse {
                let extent = content_height.unwrap_or(info.main_natural_total);
                content_top + extent - (border_y - content_top) - border_h
            } else {
                border_y
            };
            placed.shift(border_x - prov_bx, target_y - prov_by);
            placed.node.box_model.margin.top = item.margin_main_start;
            placed.node.box_model.margin.bottom = item.margin_main_end;
            placed.node.box_model.margin.left = item.margin_cross_start;
            placed.node.box_model.margin.right = item.margin_cross_end;
            if let Some(style) = &item.style {
                let style = style.clone();
                apply_relative_shift(&mut placed, &style, content_width, content_height);
            }
            pending.append(&mut placed.pending);
            nodes.push(placed.node);
            cursor_y += item.outer_main(item.main_size) + row_gap + justify_extra;
        }
        column_cursor += line_cross + column_gap + between_extra;
    }

    Ok(FlexResult {
        nodes,
        pending: std::mem::take(pending),
        auto_height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flexible_lengths_grow_with_max_freeze() {
        let sizings = vec![
            MainSizing {
                base: 100.0,
                grow: 1.0,
                shrink: 1.0,
                min: 0.0,
                max: 120.0,
                margins: 0.0,
            },
            MainSizing {
                base: 100.0,
                grow: 1.0,
                shrink: 1.0,
                min: 0.0,
                max: f32::INFINITY,
                margins: 0.0,
            },
        ];
        let sizes = resolve_flexible_lengths(400.0, 0.0, &sizings);
        assert_eq!(sizes, vec![120.0, 280.0]);
    }

    #[test]
    fn flexible_lengths_shrink_by_scaled_factor_with_min_freeze() {
        let sizings = vec![
            MainSizing {
                base: 200.0,
                grow: 0.0,
                shrink: 1.0,
                min: 150.0,
                max: f32::INFINITY,
                margins: 0.0,
            },
            MainSizing {
                base: 100.0,
                grow: 0.0,
                shrink: 1.0,
                min: 0.0,
                max: f32::INFINITY,
                margins: 0.0,
            },
        ];
        // Deficit 100, scaled 200:100 -> -66.7/-33.3 would breach
        // the first item's min, so it freezes at 150 and the
        // second absorbs the remaining 50.
        let sizes = resolve_flexible_lengths(200.0, 0.0, &sizings);
        assert_eq!(sizes, vec![150.0, 50.0]);
    }

    #[test]
    fn distribution_keywords() {
        assert_eq!(distribution("center", 100.0, 2), (50.0, 0.0));
        assert_eq!(distribution("flex-end", 100.0, 2), (100.0, 0.0));
        assert_eq!(distribution("space-between", 100.0, 3), (0.0, 50.0));
        assert_eq!(distribution("space-between", 100.0, 1), (0.0, 0.0));
        let (start, between) = distribution("space-around", 100.0, 2);
        assert_eq!((start, between), (25.0, 50.0));
    }

    #[test]
    fn line_formation_wraps_greedily() {
        let lines = form_lines(&[60.0, 60.0, 30.0], 100.0, 0.0, true);
        assert_eq!(lines, vec![vec![0], vec![1, 2]]);
        let lines = form_lines(&[60.0, 60.0], 100.0, 10.0, false);
        assert_eq!(lines, vec![vec![0, 1]]);
    }
}
