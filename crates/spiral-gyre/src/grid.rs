//! CSS Grid layout: template tracks (`px`, `%`, `fr`, `auto`,
//! `minmax()`, `repeat()`), implicit tracks, explicit placement
//! by line/span, auto placement (row and column flow, sparse and
//! dense), content-based track sizing, container and item
//! alignment, gaps, and `subgrid` track inheritance.
//!
//! Approximations recorded in the M2-07 task Result:
//! spanning-item deficit distributes equally over flexible
//! tracks in the span, and the CSS parser in `spiral-fmt`
//! currently rejects commas and slashes in values, so
//! `repeat()`/`minmax()`/slash shorthands are reachable from
//! programmatically built values while the longhand placement
//! properties work end to end from parsed CSS.
//!
//! M3-78 updates two of those: named lines (`[name]` groups
//! recorded by the fmt parser as keyword parts, placement by
//! name with an optional occurrence) resolve against the
//! explicit grid, and `repeat(auto-fill/auto-fit, …)` expands
//! to the largest repetition count that fits the container
//! along that axis (tracks before the repetition count toward
//! the space; an indefinite axis or a content-sized pattern
//! expands once). `auto-fit` shares the expansion: empty
//! auto-fit tracks are not yet collapsed (recorded subset).

use crate::block::{
    apply_relative_shift, border_box_size, containing_block_for, layout_box, layout_text_box, Hint,
    LayoutCtx, PendingAbspos, Placed, SubgridInfo,
};
use crate::measure::{
    max_content_width_with_cache, max_height_content, max_width_content, min_height_content,
    min_width_content, non_auto_length, specified_content_height, specified_content_width,
};
use crate::style::ResolvedStyle;
use spiral_core::{Error, Result};
use spiral_dom::{Dom, Node, NodeId};
use spiral_fmt::Value;

/// Inputs for laying out a grid container's items.
pub(crate) struct GridInput<'a> {
    pub ctx: &'a LayoutCtx<'a>,
    pub dom: &'a Dom,
    pub container_id: NodeId,
    pub container_style: &'a ResolvedStyle,
    pub content_x: f32,
    pub content_top: f32,
    pub content_width: f32,
    /// Definite content height (specified/`forced`), if any.
    pub content_height: Option<f32>,
    /// Inherited tracks when this container is a `subgrid` child.
    pub subgrid: Option<SubgridInfo>,
}

/// Outcome: item nodes in order-modified order, out-of-flow
/// descendants, and the container's auto content height.
pub(crate) struct GridResult {
    pub nodes: Vec<crate::LayoutNode>,
    pub pending: Vec<PendingAbspos>,
    pub auto_height: f32,
}

// ---------------------------------------------------------------
// Track lists
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum TrackSize {
    Fixed(f32),
    Percentage(f32),
    Fr(f32),
    Auto,
    MinMax(Box<TrackSize>, Box<TrackSize>),
}

/// Context for `repeat(auto-fill/auto-fit, …)` expansion:
/// the definite container size along the axis (when
/// known) and the axis gap, from which the repetition
/// count is computed at parse time.
#[derive(Debug, Clone, Copy)]
struct RepeatContext {
    container_size: Option<f32>,
    gap: f32,
}

/// Record `names` against line `line_idx` (0-based),
/// growing the line-name table so it always holds one
/// entry per line up to the current track count.
fn record_line_names(line_names: &mut Vec<Vec<String>>, line_idx: usize, names: Vec<String>) {
    if line_names.len() <= line_idx {
        line_names.resize(line_idx + 1, Vec::new());
    }
    line_names[line_idx].extend(names);
}

fn parse_track_value(
    val: &Value,
    out: &mut Vec<TrackSize>,
    line_names: &mut Vec<Vec<String>>,
    repeat_ctx: RepeatContext,
) {
    match val {
        Value::Length(px) => out.push(TrackSize::Fixed(*px)),
        Value::Number(n) => out.push(TrackSize::Fixed(*n)),
        Value::Percentage(pct) => out.push(TrackSize::Percentage(*pct)),
        Value::Keyword(kw) => {
            // A bracketed keyword part is a grid line
            // name list (`[main-start other]`, recorded
            // by the fmt value parser): it names the
            // line at the current track count and adds
            // no track.
            if let Some(inner) = kw.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                let names: Vec<String> = inner
                    .split_whitespace()
                    .map(|name| name.to_ascii_lowercase())
                    .collect();
                record_line_names(line_names, out.len(), names);
                return;
            }
            let lower = kw.to_lowercase();
            if let Some(fr) = lower.strip_suffix("fr") {
                if let Ok(factor) = fr.parse::<f32>() {
                    out.push(TrackSize::Fr(factor.max(0.0)));
                    return;
                }
            }
            out.push(TrackSize::Auto);
        }
        Value::List(parts) => {
            for part in parts {
                parse_track_value(part, out, line_names, repeat_ctx);
            }
        }
        Value::Function(name, args) => match name.as_str() {
            "minmax" if args.len() >= 2 => {
                let mut min_out = Vec::new();
                let mut max_out = Vec::new();
                let mut discard: Vec<Vec<String>> = Vec::new();
                parse_track_value(&args[0], &mut min_out, &mut discard, repeat_ctx);
                parse_track_value(&args[1], &mut max_out, &mut discard, repeat_ctx);
                let min = min_out.into_iter().next().unwrap_or(TrackSize::Auto);
                let max = max_out.into_iter().next().unwrap_or(TrackSize::Auto);
                out.push(TrackSize::MinMax(Box::new(min), Box::new(max)));
            }
            "repeat" if args.len() >= 2 => {
                let count = match &args[0] {
                    Value::Number(n) => (*n as usize).min(1024),
                    Value::Keyword(kw)
                        if kw.eq_ignore_ascii_case("auto-fill")
                            || kw.eq_ignore_ascii_case("auto-fit") =>
                    {
                        auto_repeat_count(args, out, repeat_ctx)
                    }
                    _ => 1,
                };
                for _ in 0..count.max(1) {
                    for arg in &args[1..] {
                        parse_track_value(arg, out, line_names, repeat_ctx);
                    }
                    if out.len() > 1024 {
                        break;
                    }
                }
            }
            // fit-content() and friends size from content here.
            _ => out.push(TrackSize::Auto),
        },
        _ => out.push(TrackSize::Auto),
    }
}

/// Resolved size of one fixed-size track for auto-repeat
/// counting: `None` for content-sized or flexible tracks.
fn fixed_track_size(track: &TrackSize, container_size: f32) -> Option<f32> {
    match track {
        TrackSize::Fixed(px) => Some(*px),
        TrackSize::Percentage(pct) => Some(pct / 100.0 * container_size),
        TrackSize::MinMax(_, max) => fixed_track_size(max, container_size),
        TrackSize::Fr(_) | TrackSize::Auto => None,
    }
}

/// Repetition count for `repeat(auto-fill/auto-fit, …)`:
/// the largest count whose tracks (plus the tracks
/// already parsed before the repetition, and the gaps
/// between every track) fit the definite container
/// size. An indefinite container, or a pattern with
/// any non-fixed track, expands once.
fn auto_repeat_count(args: &[Value], before: &[TrackSize], ctx: RepeatContext) -> usize {
    let Some(container) = ctx.container_size else {
        return 1;
    };
    let mut pattern: Vec<TrackSize> = Vec::new();
    let mut discard: Vec<Vec<String>> = Vec::new();
    for arg in &args[1..] {
        parse_track_value(arg, &mut pattern, &mut discard, ctx);
    }
    if pattern.is_empty() {
        return 1;
    }
    let mut pattern_sum = 0.0_f32;
    for track in &pattern {
        match fixed_track_size(track, container) {
            Some(size) => pattern_sum += size,
            None => return 1,
        }
    }
    let mut before_sum = 0.0_f32;
    for track in before {
        match fixed_track_size(track, container) {
            Some(size) => before_sum += size,
            None => return 1,
        }
    }
    let plen = pattern.len() as f32;
    let before_count = before.len() as f32;
    let fits = |count: usize| -> bool {
        let tracks = before_count + count as f32 * plen;
        let total = before_sum + count as f32 * pattern_sum + ctx.gap * (tracks - 1.0).max(0.0);
        total <= container
    };
    let mut count = 1_usize;
    while count < 1024 && fits(count + 1) {
        count += 1;
    }
    count
}

fn parse_track_list(
    template: &Option<Value>,
    container_size: Option<f32>,
    gap: f32,
) -> (Vec<TrackSize>, Vec<Vec<String>>) {
    match template {
        None => (Vec::new(), Vec::new()),
        Some(Value::Keyword(kw)) if kw == "none" || kw == "subgrid" => (Vec::new(), Vec::new()),
        Some(value) => {
            let mut out = Vec::new();
            let mut line_names: Vec<Vec<String>> = Vec::new();
            parse_track_value(
                value,
                &mut out,
                &mut line_names,
                RepeatContext {
                    container_size,
                    gap,
                },
            );
            // One (possibly empty) entry per grid line.
            if line_names.len() < out.len() + 1 {
                line_names.resize(out.len() + 1, Vec::new());
            }
            (out, line_names)
        }
    }
}

fn is_subgrid_template(template: &Option<Value>) -> bool {
    matches!(template, Some(Value::Keyword(kw)) if kw == "subgrid")
}

#[derive(Debug, Clone, Copy)]
enum InternalTrack {
    Fixed(f32),
    Content(f32),
    Fr { factor: f32, floor: f32 },
}

#[derive(Debug, Clone, Copy)]
enum Bound {
    Fixed(f32),
    Content,
    Fr(f32),
}

fn bound_of(track: &TrackSize, container_size: Option<f32>) -> Bound {
    match track {
        TrackSize::Fixed(px) => Bound::Fixed(*px),
        TrackSize::Percentage(pct) => match container_size {
            Some(size) => Bound::Fixed(pct / 100.0 * size),
            None => Bound::Content,
        },
        TrackSize::Fr(factor) => Bound::Fr(*factor),
        TrackSize::Auto | TrackSize::MinMax(_, _) => Bound::Content,
    }
}

fn internal_track(track: &TrackSize, container_size: Option<f32>, content: f32) -> InternalTrack {
    match track {
        TrackSize::Fixed(px) => InternalTrack::Fixed(*px),
        TrackSize::Percentage(pct) => match container_size {
            Some(size) => InternalTrack::Fixed(pct / 100.0 * size),
            None => InternalTrack::Content(content),
        },
        TrackSize::Fr(factor) => InternalTrack::Fr {
            factor: *factor,
            floor: 0.0,
        },
        TrackSize::Auto => InternalTrack::Content(content),
        TrackSize::MinMax(min, max) => {
            let lo = bound_of(min, container_size);
            let hi = bound_of(max, container_size);
            match (lo, hi) {
                (_, Bound::Fr(factor)) => {
                    let floor = match lo {
                        Bound::Fixed(v) => v,
                        Bound::Content => content,
                        Bound::Fr(_) => 0.0,
                    };
                    InternalTrack::Fr { factor, floor }
                }
                (Bound::Fixed(lo_v), Bound::Fixed(hi_v)) => {
                    InternalTrack::Fixed(content.clamp(lo_v, hi_v.max(lo_v)))
                }
                (Bound::Fixed(lo_v), Bound::Content) => InternalTrack::Content(content.max(lo_v)),
                (Bound::Content, Bound::Fixed(hi_v)) => InternalTrack::Content(content.min(hi_v)),
                _ => InternalTrack::Content(content),
            }
        }
    }
}

/// Size one axis of tracks. `content_sizes[i]` is the largest
/// single-track item content size in track `i` (outer sizes);
/// `spanning` holds (start, span, outer content size) for items
/// spanning multiple tracks on this axis.
#[allow(clippy::too_many_arguments)]
fn size_axis_tracks(
    explicit: &[TrackSize],
    auto_template: &[TrackSize],
    total: usize,
    container_size: Option<f32>,
    gap: f32,
    content_sizes: &[f32],
    spanning: &[(usize, usize, f32)],
    stretch_auto: bool,
) -> Vec<f32> {
    if total == 0 {
        return Vec::new();
    }
    let track_def = |i: usize| -> TrackSize {
        if i < explicit.len() {
            explicit[i].clone()
        } else if !auto_template.is_empty() {
            auto_template[i % auto_template.len()].clone()
        } else {
            TrackSize::Auto
        }
    };
    let mut internal: Vec<InternalTrack> = (0..total)
        .map(|i| {
            let content = content_sizes.get(i).copied().unwrap_or(0.0);
            internal_track(&track_def(i), container_size, content)
        })
        .collect();

    let gaps_total = gap * (total - 1) as f32;
    let resolved = |internal: &[InternalTrack]| -> Vec<f32> {
        internal
            .iter()
            .map(|track| match track {
                InternalTrack::Fixed(v) | InternalTrack::Content(v) => *v,
                InternalTrack::Fr { floor, .. } => *floor,
            })
            .collect()
    };

    // Flexible tracks share the remaining definite space.
    let fr_indices: Vec<usize> = internal
        .iter()
        .enumerate()
        .filter_map(|(i, track)| match track {
            InternalTrack::Fr { .. } => Some(i),
            _ => None,
        })
        .collect();
    if !fr_indices.is_empty() {
        match container_size {
            Some(size) => {
                // Floors are already counted in the resolved
                // sizes; distribute what remains proportionally
                // to the flex factors.
                let mut sizes = resolved(&internal);
                let occupied: f32 = sizes.iter().sum::<f32>() + gaps_total;
                let remaining = (size - occupied).max(0.0);
                let total_factor: f32 = fr_indices
                    .iter()
                    .map(|&i| match internal[i] {
                        InternalTrack::Fr { factor, .. } => factor,
                        _ => 0.0,
                    })
                    .sum();
                if total_factor > 0.0 && remaining > 0.0 {
                    for &i in &fr_indices {
                        if let InternalTrack::Fr { factor, floor } = internal[i] {
                            sizes[i] = floor + remaining * factor / total_factor;
                        }
                    }
                }
                for (i, size) in sizes.iter().enumerate() {
                    if matches!(internal[i], InternalTrack::Fr { .. }) {
                        internal[i] = InternalTrack::Fixed(*size);
                    }
                }
            }
            None => {
                // Indefinite container: fr tracks size to content.
                for &i in &fr_indices {
                    if let InternalTrack::Fr { floor, .. } = internal[i] {
                        let content = content_sizes.get(i).copied().unwrap_or(0.0);
                        internal[i] = InternalTrack::Fixed(content.max(floor));
                    }
                }
            }
        }
    }

    let mut sizes = resolved(&internal);

    // Spanning items that overflow their tracks push the deficit
    // into the flexible (content/fr-derived) tracks they span.
    for &(start, span, needed) in spanning {
        if span <= 1 || start >= total {
            continue;
        }
        let end = (start + span).min(total);
        let available: f32 = sizes[start..end].iter().sum::<f32>() + gap * (end - start - 1) as f32;
        if needed > available {
            let deficit = needed - available;
            let flexible: Vec<usize> = (start..end)
                .filter(|&i| matches!(internal[i], InternalTrack::Content(_)))
                .collect();
            let targets = if flexible.is_empty() {
                (start..end).collect::<Vec<usize>>()
            } else {
                flexible
            };
            if !targets.is_empty() {
                let each = deficit / targets.len() as f32;
                for i in targets {
                    sizes[i] += each;
                }
            }
        }
    }

    // `normal`/`stretch` alignment stretches auto tracks into a
    // definite container's remaining space.
    if stretch_auto {
        if let Some(size) = container_size {
            let used: f32 = sizes.iter().sum::<f32>() + gaps_total;
            let free = size - used;
            if free > 0.0 {
                let auto_indices: Vec<usize> = internal
                    .iter()
                    .enumerate()
                    .filter_map(|(i, track)| match track {
                        InternalTrack::Content(_) => Some(i),
                        _ => None,
                    })
                    .collect();
                if !auto_indices.is_empty() {
                    let each = free / auto_indices.len() as f32;
                    for i in auto_indices {
                        sizes[i] += each;
                    }
                }
            }
        }
    }
    sizes
}

// ---------------------------------------------------------------
// Placement
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum LineValue {
    Auto,
    Line(i32),
    Span(u32),
    /// A named line with an occurrence index (1-based;
    /// negative counts from the last line of that name).
    Named(String, i32),
    /// `span <name>`: the next line of that name.
    SpanNamed(String),
}

fn value_parts(val: &Value) -> Vec<Value> {
    match val {
        Value::List(parts) => parts.clone(),
        single => vec![single.clone()],
    }
}

fn parse_line_value(val: &Option<Value>) -> LineValue {
    let Some(val) = val else {
        return LineValue::Auto;
    };
    let parts = value_parts(val);
    match parts.first() {
        Some(Value::Number(n)) => {
            let line = *n as i32;
            if line == 0 {
                LineValue::Auto
            } else {
                LineValue::Line(line)
            }
        }
        Some(Value::Keyword(kw)) if kw == "span" => match parts.get(1) {
            Some(Value::Number(n)) => LineValue::Span((*n as i32).max(1) as u32),
            Some(Value::Keyword(name)) => LineValue::SpanNamed(name.clone()),
            _ => LineValue::Span(1),
        },
        Some(Value::Keyword(kw)) if kw == "auto" => LineValue::Auto,
        Some(Value::Keyword(name)) => {
            // `<custom-ident> <integer>?` — a named line
            // with an optional occurrence. A zero
            // occurrence is invalid and behaves as auto.
            let occurrence = match parts.get(1) {
                Some(Value::Number(n)) => *n as i32,
                _ => 1,
            };
            if occurrence == 0 {
                LineValue::Auto
            } else {
                LineValue::Named(name.clone(), occurrence)
            }
        }
        _ => LineValue::Auto,
    }
}

/// Resolve a line number against the explicit grid (`count`
/// tracks → `count + 1` lines); negatives count from the end.
fn resolve_line(line: i32, explicit_count: usize) -> usize {
    let lines = explicit_count as i32 + 1;
    let resolved = if line < 0 { lines + 1 + line } else { line };
    (resolved.max(1) as usize).saturating_sub(1)
}

/// 0-based indices of lines carrying `name` (compared
/// lower-cased, matching how the fmt parser normalises
/// keyword values).
fn named_line_indices(line_names: &[Vec<String>], name: &str) -> Vec<usize> {
    let wanted = name.to_ascii_lowercase();
    line_names
        .iter()
        .enumerate()
        .filter_map(|(idx, names)| {
            names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&wanted))
                .then_some(idx)
        })
        .collect()
}

/// `(definite start index, span)` for one axis.
fn resolve_axis(
    start: LineValue,
    end: LineValue,
    explicit_count: usize,
    line_names: &[Vec<String>],
) -> (Option<usize>, usize) {
    // Named lines resolve to definite lines first; a
    // name with no occurrence in the explicit grid
    // behaves as `auto` here (the auto-placement search
    // then decides), a recorded subset of the spec's
    // fallback.
    let resolve_named = |value: LineValue| -> LineValue {
        match value {
            LineValue::Named(name, occurrence) => {
                let indices = named_line_indices(line_names, &name);
                let picked = if occurrence > 0 {
                    indices.get((occurrence - 1) as usize).copied()
                } else {
                    let back = (-occurrence) as usize;
                    if back <= indices.len() {
                        indices.get(indices.len() - back).copied()
                    } else {
                        None
                    }
                };
                match picked {
                    Some(idx) => LineValue::Line(idx as i32 + 1),
                    None => LineValue::Auto,
                }
            }
            other => other,
        }
    };
    let start = resolve_named(start);
    let end = resolve_named(end);
    match (start, end) {
        (LineValue::Line(s), LineValue::Line(e)) => {
            let s_idx = resolve_line(s, explicit_count);
            let e_idx = resolve_line(e, explicit_count);
            if e_idx > s_idx {
                (Some(s_idx), e_idx - s_idx)
            } else {
                (Some(s_idx), 1)
            }
        }
        (LineValue::Line(s), LineValue::Span(n)) => {
            (Some(resolve_line(s, explicit_count)), n as usize)
        }
        (LineValue::Line(s), LineValue::Auto) => (Some(resolve_line(s, explicit_count)), 1),
        (LineValue::Line(s), LineValue::SpanNamed(name)) => {
            // The end is the next line of that name
            // after the start line.
            let s_idx = resolve_line(s, explicit_count);
            let next = named_line_indices(line_names, &name)
                .into_iter()
                .find(|&idx| idx > s_idx);
            match next {
                Some(e_idx) => (Some(s_idx), e_idx - s_idx),
                None => (Some(s_idx), 1),
            }
        }
        (LineValue::Span(n), LineValue::Line(e)) => {
            let e_idx = resolve_line(e, explicit_count);
            let span = n as usize;
            if e_idx >= span {
                (Some(e_idx - span), span)
            } else {
                (Some(0), e_idx.max(1))
            }
        }
        (LineValue::Span(n), _) => (None, n as usize),
        (LineValue::SpanNamed(name), LineValue::Line(e)) => {
            // The start is the nearest line of that
            // name before the definite end line.
            let e_idx = resolve_line(e, explicit_count);
            let prev = named_line_indices(line_names, &name)
                .into_iter()
                .rev()
                .find(|&idx| idx < e_idx);
            match prev {
                Some(s_idx) => (Some(s_idx), e_idx - s_idx),
                None => (None, 1),
            }
        }
        (LineValue::SpanNamed(_), _) => (None, 1),
        (LineValue::Auto, LineValue::Line(e)) => {
            let e_idx = resolve_line(e, explicit_count);
            if e_idx >= 1 {
                (Some(e_idx - 1), 1)
            } else {
                (None, 1)
            }
        }
        (LineValue::Auto, LineValue::Span(n)) => (None, n as usize),
        (LineValue::Auto, LineValue::SpanNamed(_)) => (None, 1),
        // A `Named` arm is unreachable after resolution
        // above; keep the match exhaustive without a
        // wildcard that would hide a missed arm.
        (LineValue::Named(_, _), _) | (_, LineValue::Named(_, _)) => (None, 1),
        (LineValue::Auto, LineValue::Auto) => (None, 1),
    }
}

struct Occupancy {
    cols: usize,
    rows: Vec<Vec<bool>>,
}

impl Occupancy {
    fn new() -> Self {
        Self {
            cols: 0,
            rows: Vec::new(),
        }
    }

    fn ensure(&mut self, row: usize, col: usize) {
        if col >= self.cols {
            let extra = col + 1 - self.cols;
            for existing in &mut self.rows {
                existing.resize(self.cols + extra, false);
            }
            self.cols = col + 1;
        }
        if row >= self.rows.len() {
            let count = row + 1 - self.rows.len();
            for _ in 0..count {
                self.rows.push(vec![false; self.cols]);
            }
        }
    }

    fn area_free(&self, row: usize, col: usize, row_span: usize, col_span: usize) -> bool {
        for r in row..row + row_span {
            if let Some(cells) = self.rows.get(r) {
                for c in col..col + col_span {
                    if cells.get(c).copied().unwrap_or(false) {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn occupy(&mut self, row: usize, col: usize, row_span: usize, col_span: usize) {
        self.ensure(row + row_span - 1, col + col_span - 1);
        for row_cells in self.rows.iter_mut().skip(row).take(row_span) {
            for cell in row_cells.iter_mut().skip(col).take(col_span) {
                *cell = true;
            }
        }
    }
}

struct GridItem {
    node_id: NodeId,
    is_text: bool,
    style: Option<ResolvedStyle>,
    order: i32,
    col_start: Option<usize>,
    col_span: usize,
    row_start: Option<usize>,
    row_span: usize,
    placed_col: usize,
    placed_row: usize,
    margin_left: f32,
    margin_right: f32,
    margin_top: f32,
    margin_bottom: f32,
    margin_left_auto: bool,
    margin_right_auto: bool,
    margin_top_auto: bool,
    margin_bottom_auto: bool,
    border_padding_w: f32,
    border_padding_h: f32,
    specified_width: Option<f32>,
    specified_height: Option<f32>,
    min_w: f32,
    max_w: f32,
    min_h: f32,
    max_h: f32,
    justify_self: String,
    align_self: String,
    provisional: Option<Placed>,
}

fn is_auto_kw(val: &Value) -> bool {
    matches!(val, Value::Keyword(kw) if kw.eq_ignore_ascii_case("auto"))
}

fn effective_self(container_value: &str, item_value: &str) -> String {
    let value = if item_value == "auto" {
        container_value
    } else {
        item_value
    };
    match value {
        "normal" => "stretch".to_string(),
        "start" => "flex-start".to_string(),
        "end" => "flex-end".to_string(),
        other => other.to_string(),
    }
}

fn text_grid_item(node_id: NodeId, container_style: &ResolvedStyle) -> GridItem {
    GridItem {
        node_id,
        is_text: true,
        style: None,
        order: 0,
        col_start: None,
        col_span: 1,
        row_start: None,
        row_span: 1,
        placed_col: 0,
        placed_row: 0,
        margin_left: 0.0,
        margin_right: 0.0,
        margin_top: 0.0,
        margin_bottom: 0.0,
        margin_left_auto: false,
        margin_right_auto: false,
        margin_top_auto: false,
        margin_bottom_auto: false,
        border_padding_w: 0.0,
        border_padding_h: 0.0,
        specified_width: None,
        specified_height: None,
        min_w: 0.0,
        max_w: f32::INFINITY,
        min_h: 0.0,
        max_h: f32::INFINITY,
        justify_self: effective_self(&container_style.justify_items, "auto"),
        align_self: effective_self(&container_style.align_items, "auto"),
        provisional: None,
    }
}

fn subgrid_info_for(
    item_style: &ResolvedStyle,
    col_sizes: &[f32],
    row_sizes: &[f32],
    col_start: usize,
    col_span: usize,
    row_start: usize,
    row_span: usize,
) -> Option<SubgridInfo> {
    let cols_sub = is_subgrid_template(&item_style.grid_template_columns);
    let rows_sub = is_subgrid_template(&item_style.grid_template_rows);
    if !cols_sub && !rows_sub {
        return None;
    }
    let columns = if cols_sub {
        col_sizes
            .iter()
            .skip(col_start)
            .take(col_span)
            .copied()
            .collect()
    } else {
        Vec::new()
    };
    let rows = if rows_sub {
        row_sizes
            .iter()
            .skip(row_start)
            .take(row_span)
            .copied()
            .collect()
    } else {
        Vec::new()
    };
    Some(SubgridInfo {
        column_sizes: columns,
        row_sizes: rows,
    })
}

/// Lay out a grid container (see module docs).
pub(crate) fn layout_grid(input: GridInput) -> Result<GridResult> {
    let GridInput {
        ctx,
        dom,
        container_id,
        container_style,
        content_x,
        content_top,
        content_width,
        content_height,
        subgrid,
    } = input;

    let column_gap = crate::block::resolve_length(&container_style.column_gap, content_width);
    let row_gap = crate::block::resolve_length(&container_style.row_gap, content_width);
    let dense = container_style
        .grid_auto_flow
        .split_whitespace()
        .any(|w| w == "dense");
    let column_flow = container_style.grid_auto_flow.starts_with("column");

    // Explicit tracks (subgrid inherits its parent's sizes).
    // Template parsing also yields the named lines and
    // expands auto-repeats against the definite axis size.
    let (subgrid_cols, col_line_names): (Vec<TrackSize>, Vec<Vec<String>>) =
        match (&container_style.grid_template_columns, &subgrid) {
            _ if is_subgrid_template(&container_style.grid_template_columns) => (
                subgrid
                    .as_ref()
                    .map(|info| {
                        info.column_sizes
                            .iter()
                            .map(|size| TrackSize::Fixed(*size))
                            .collect()
                    })
                    .unwrap_or_default(),
                Vec::new(),
            ),
            _ => parse_track_list(
                &container_style.grid_template_columns,
                Some(content_width),
                column_gap,
            ),
        };
    let (subgrid_rows, row_line_names): (Vec<TrackSize>, Vec<Vec<String>>) =
        match (&container_style.grid_template_rows, &subgrid) {
            _ if is_subgrid_template(&container_style.grid_template_rows) => (
                subgrid
                    .as_ref()
                    .map(|info| {
                        info.row_sizes
                            .iter()
                            .map(|size| TrackSize::Fixed(*size))
                            .collect()
                    })
                    .unwrap_or_default(),
                Vec::new(),
            ),
            _ => parse_track_list(&container_style.grid_template_rows, content_height, row_gap),
        };
    let explicit_cols = subgrid_cols.len();
    let explicit_rows = subgrid_rows.len();
    let (auto_cols, _) = parse_track_list(&container_style.grid_auto_columns, None, column_gap);
    let (auto_rows, _) = parse_track_list(&container_style.grid_auto_rows, None, row_gap);

    // Collect items.
    let children = dom.get_children(container_id).unwrap_or_default();
    let mut pending: Vec<PendingAbspos> = Vec::new();
    let mut items: Vec<GridItem> = Vec::new();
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
            // no grid item (Grid §6). Preserved whitespace
            // under `pre`-like modes is content.
            let whitespace_only = match dom.get_node(*child_id) {
                Some(Node::Text(t)) => !crate::measure::white_space_has_content(
                    &t.content,
                    crate::measure::white_space_mode_for(dom, *child_id, &ctx.style_cache),
                ),
                _ => false,
            };
            if !whitespace_only {
                items.push(text_grid_item(*child_id, container_style));
            }
            continue;
        }
        let (col_start, col_span) = resolve_axis(
            parse_line_value(&style.grid_column_start),
            parse_line_value(&style.grid_column_end),
            explicit_cols,
            &col_line_names,
        );
        let (row_start, row_span) = resolve_axis(
            parse_line_value(&style.grid_row_start),
            parse_line_value(&style.grid_row_end),
            explicit_rows,
            &row_line_names,
        );
        let (bp_w, _) = crate::measure::horizontal_extras(&style, content_width);
        let (bp_h, _) = crate::measure::vertical_extras(&style, content_width);
        items.push(GridItem {
            node_id: *child_id,
            is_text: false,
            order: style.order,
            style: Some(style.clone()),
            col_start,
            col_span,
            row_start,
            row_span,
            placed_col: 0,
            placed_row: 0,
            margin_left: non_auto_length(&style.margin_left, content_width),
            margin_right: non_auto_length(&style.margin_right, content_width),
            margin_top: non_auto_length(&style.margin_top, content_width),
            margin_bottom: non_auto_length(&style.margin_bottom, content_width),
            margin_left_auto: is_auto_kw(&style.margin_left),
            margin_right_auto: is_auto_kw(&style.margin_right),
            margin_top_auto: is_auto_kw(&style.margin_top),
            margin_bottom_auto: is_auto_kw(&style.margin_bottom),
            border_padding_w: bp_w,
            border_padding_h: bp_h,
            specified_width: specified_content_width(&style, content_width),
            specified_height: specified_content_height(&style, content_width, content_height),
            min_w: min_width_content(&style, content_width),
            max_w: max_width_content(&style, content_width).unwrap_or(f32::INFINITY),
            min_h: min_height_content(&style, content_width, content_height),
            max_h: max_height_content(&style, content_width, content_height)
                .unwrap_or(f32::INFINITY),
            justify_self: effective_self(&container_style.justify_items, &style.justify_self),
            align_self: effective_self(&container_style.align_items, &style.align_self),
            provisional: None,
        });
    }
    items.sort_by_key(|item| item.order);

    // ---- Placement ----
    let mut total_cols = explicit_cols.max(1);
    for item in &items {
        if let Some(start) = item.col_start {
            total_cols = total_cols.max(start + item.col_span);
        }
    }
    if !column_flow {
        // Fully automatic items may extend implicit columns when
        // their span exceeds the current grid width.
        for item in &items {
            if item.col_start.is_none() {
                total_cols = total_cols.max(item.col_span);
            }
        }
    }
    let mut occupancy = Occupancy::new();

    // Phase A: both axes definite.
    for item in items.iter_mut() {
        if let (Some(col), Some(row)) = (item.col_start, item.row_start) {
            item.placed_col = col;
            item.placed_row = row;
            occupancy.occupy(row, col, item.row_span, item.col_span);
        }
    }
    // Phase B: definite row, automatic column.
    for item in items.iter_mut() {
        if let (Some(row), None) = (item.row_start, item.col_start) {
            let col_span = item.col_span;
            let row_span = item.row_span;
            let mut col = 0;
            loop {
                occupancy.ensure(row + row_span - 1, col + col_span - 1);
                if col + col_span > total_cols.max(occupancy.cols)
                    || occupancy.area_free(row, col, row_span, col_span)
                {
                    break;
                }
                col += 1;
            }
            item.placed_col = col;
            item.placed_row = row;
            occupancy.occupy(row, col, row_span, col_span);
        }
    }
    // Phase C+D: definite-column and fully automatic items.
    let (mut cursor_row, mut cursor_col) = (0usize, 0usize);
    for item in items.iter_mut() {
        if item.row_start.is_some() {
            continue; // placed in A or B
        }
        let col_def = item.col_start;
        let col_span = item.col_span;
        let row_span = item.row_span;
        if column_flow {
            // Column-major scan within the explicit row count.
            let row_limit = explicit_rows.max(1);
            let start = if dense {
                (0, 0)
            } else {
                (cursor_row, cursor_col)
            };
            let (mut row, mut col) = start;
            loop {
                if let Some(def_col) = col_def {
                    col = def_col;
                    if row + row_span > row_limit && explicit_rows > 0 {
                        // Column-locked overflow stays in its
                        // column, extending rows.
                        if occupancy.area_free(row, col, row_span, col_span) {
                            break;
                        }
                        row += 1;
                        continue;
                    }
                    if occupancy.area_free(row, col, row_span, col_span) {
                        break;
                    }
                    row += 1;
                    continue;
                }
                if explicit_rows > 0 && row + row_span > row_limit {
                    row = 0;
                    col += 1;
                    continue;
                }
                occupancy.ensure(row + row_span - 1, col + col_span - 1);
                if occupancy.area_free(row, col, row_span, col_span) {
                    break;
                }
                row += 1;
                if explicit_rows > 0 && row >= row_limit {
                    row = 0;
                    col += 1;
                }
            }
            item.placed_row = row;
            item.placed_col = col;
            occupancy.occupy(row, col, row_span, col_span);
            cursor_row = row + row_span;
            cursor_col = col;
            continue;
        }
        // Row flow.
        let start = if dense {
            (0, 0)
        } else {
            (cursor_row, cursor_col)
        };
        let (mut row, mut col) = start;
        loop {
            if let Some(def_col) = col_def {
                col = def_col;
                if occupancy.area_free(row, col, row_span, col_span) {
                    break;
                }
                row += 1;
                continue;
            }
            if col + col_span > total_cols {
                col = 0;
                row += 1;
                continue;
            }
            if occupancy.area_free(row, col, row_span, col_span) {
                break;
            }
            col += 1;
        }
        item.placed_row = row;
        item.placed_col = col;
        occupancy.occupy(row, col, row_span, col_span);
        cursor_row = row;
        cursor_col = col + col_span;
    }

    total_cols = total_cols.max(occupancy.cols);
    for item in &items {
        total_cols = total_cols.max(item.placed_col + item.col_span);
    }
    let total_rows = items
        .iter()
        .map(|item| item.placed_row + item.row_span)
        .fold(explicit_rows, usize::max);

    // ---- Column track sizing ----
    let mut col_content = vec![0.0_f32; total_cols];
    let mut col_spanning: Vec<(usize, usize, f32)> = Vec::new();
    for item in &items {
        let outer = item_outer_measure(ctx, dom, item, content_width, true);
        if item.col_span == 1 {
            let idx = item.placed_col.min(total_cols - 1);
            col_content[idx] = col_content[idx].max(outer);
        } else {
            col_spanning.push((item.placed_col, item.col_span, outer));
        }
    }
    let stretch_cols =
        container_style.justify_content == "normal" || container_style.justify_content == "stretch";
    let col_sizes = size_axis_tracks(
        &subgrid_cols,
        &auto_cols,
        total_cols,
        Some(content_width),
        column_gap,
        &col_content,
        &col_spanning,
        stretch_cols,
    );

    // Provisional layouts at column widths (for row sizing).
    for item in items.iter_mut() {
        let area_w = track_area(&col_sizes, column_gap, item.placed_col, item.col_span);
        let placed = layout_grid_item(
            ctx,
            dom,
            item,
            content_x,
            content_top,
            area_w,
            None,
            content_width,
            content_height,
            &col_sizes,
            &[],
            item.placed_col,
            item.placed_row,
        )?;
        item.provisional = Some(placed);
    }

    // ---- Row track sizing ----
    let mut row_content = vec![0.0_f32; total_rows];
    let mut row_spanning: Vec<(usize, usize, f32)> = Vec::new();
    for item in &items {
        let outer_h = match &item.provisional {
            Some(placed) => {
                let (_, border_h) = border_box_size(&placed.node);
                border_h + item.margin_top + item.margin_bottom
            }
            None => 0.0,
        };
        if item.row_span == 1 {
            if item.placed_row < total_rows {
                row_content[item.placed_row] = row_content[item.placed_row].max(outer_h);
            }
        } else {
            row_spanning.push((item.placed_row, item.row_span, outer_h));
        }
    }
    let stretch_rows =
        container_style.align_content == "normal" || container_style.align_content == "stretch";
    let row_sizes = size_axis_tracks(
        &subgrid_rows,
        &auto_rows,
        total_rows,
        content_height,
        row_gap,
        &row_content,
        &row_spanning,
        stretch_rows,
    );

    // ---- Track positions with container distribution ----
    let (col_starts, _col_extra) = track_starts(
        &col_sizes,
        column_gap,
        Some(content_width),
        &container_style.justify_content,
    );
    let (row_starts, _row_extra) = track_starts(
        &row_sizes,
        row_gap,
        content_height,
        &container_style.align_content,
    );

    // ---- Final item layout and placement ----
    let mut nodes: Vec<crate::LayoutNode> = Vec::new();
    for item in &mut items {
        let area_x = content_x + col_starts[item.placed_col];
        let area_w = track_area(&col_sizes, column_gap, item.placed_col, item.col_span)
            + track_extra_span(
                &col_starts,
                &col_sizes,
                column_gap,
                item.placed_col,
                item.col_span,
            );
        let area_y = content_top + row_starts[item.placed_row];
        let area_h = track_area(&row_sizes, row_gap, item.placed_row, item.row_span)
            + track_extra_span(
                &row_starts,
                &row_sizes,
                row_gap,
                item.placed_row,
                item.row_span,
            );

        let mut placed = layout_grid_item(
            ctx,
            dom,
            item,
            content_x,
            content_top,
            area_w,
            Some(area_h),
            content_width,
            content_height,
            &col_sizes,
            &row_sizes,
            item.placed_col,
            item.placed_row,
        )?;
        item.provisional = None;

        let bm = placed.node.box_model;
        let (border_w, border_h) = border_box_size(&placed.node);

        // Auto margins absorb free space in the area and win
        // over alignment.
        let (mut eff_ml, mut eff_mr) = (item.margin_left, item.margin_right);
        let (mut eff_mt, mut eff_mb) = (item.margin_top, item.margin_bottom);
        let mut justify_auto = false;
        let free_w = area_w - border_w - eff_ml - eff_mr;
        if (item.margin_left_auto || item.margin_right_auto) && free_w > 0.0 {
            let each =
                free_w / (item.margin_left_auto as usize + item.margin_right_auto as usize) as f32;
            if item.margin_left_auto {
                eff_ml += each;
            }
            if item.margin_right_auto {
                eff_mr += each;
            }
            justify_auto = true;
        }
        let mut align_auto = false;
        let free_h = area_h - border_h - eff_mt - eff_mb;
        if (item.margin_top_auto || item.margin_bottom_auto) && free_h > 0.0 {
            let each =
                free_h / (item.margin_top_auto as usize + item.margin_bottom_auto as usize) as f32;
            if item.margin_top_auto {
                eff_mt += each;
            }
            if item.margin_bottom_auto {
                eff_mb += each;
            }
            align_auto = true;
        }

        let border_x = if justify_auto
            || item.justify_self == "stretch"
            || item.justify_self == "flex-start"
        {
            area_x + eff_ml
        } else if item.justify_self == "center" {
            area_x + (area_w - border_w - eff_ml - eff_mr) / 2.0 + eff_ml
        } else if item.justify_self == "flex-end" {
            area_x + area_w - eff_mr - border_w
        } else {
            area_x + eff_ml
        };
        let border_y =
            if align_auto || item.align_self == "stretch" || item.align_self == "flex-start" {
                area_y + eff_mt
            } else if item.align_self == "center" {
                area_y + (area_h - border_h - eff_mt - eff_mb) / 2.0 + eff_mt
            } else if item.align_self == "flex-end" {
                area_y + area_h - eff_mb - border_h
            } else {
                area_y + eff_mt
            };

        let prov_bx = bm.content.x - bm.padding.left - bm.border.left;
        let prov_by = bm.content.y - bm.padding.top - bm.border.top;
        placed.shift(border_x - prov_bx, border_y - prov_by);
        placed.node.box_model.margin.left = eff_ml;
        placed.node.box_model.margin.right = eff_mr;
        placed.node.box_model.margin.top = eff_mt;
        placed.node.box_model.margin.bottom = eff_mb;
        if let Some(style) = &item.style {
            let style = style.clone();
            apply_relative_shift(&mut placed, &style, content_width, content_height);
        }
        pending.append(&mut placed.pending);
        nodes.push(placed.node);
    }

    let auto_height = if total_rows == 0 {
        0.0
    } else {
        row_sizes.iter().sum::<f32>() + row_gap * (total_rows - 1) as f32
    };

    Ok(GridResult {
        nodes,
        pending,
        auto_height,
    })
}

fn item_outer_measure(
    ctx: &LayoutCtx,
    dom: &Dom,
    item: &GridItem,
    container_width: f32,
    _columns: bool,
) -> f32 {
    if item.is_text {
        return max_content_width_with_cache(
            dom,
            &ctx.style_cache,
            item.node_id,
            container_width,
            ctx.image_sizes,
        );
    }
    let content = max_content_width_with_cache(
        dom,
        &ctx.style_cache,
        item.node_id,
        container_width,
        ctx.image_sizes,
    );
    content + item.border_padding_w + item.margin_left + item.margin_right
}

fn track_area(sizes: &[f32], gap: f32, start: usize, span: usize) -> f32 {
    let end = (start + span).min(sizes.len());
    if start >= sizes.len() {
        return 0.0;
    }
    sizes[start..end].iter().sum::<f32>() + gap * (end - start - 1) as f32
}

/// Extra distribution space inside a spanned area, recovered
/// from the starts array (starts already include distribution).
fn track_extra_span(starts: &[f32], sizes: &[f32], gap: f32, start: usize, span: usize) -> f32 {
    let end = (start + span).min(sizes.len());
    if start >= sizes.len() || end <= start + 1 {
        return 0.0;
    }
    // Distance from first track start to last track end, minus
    // the tracks and base gaps.
    let first = starts[start];
    let last_start = starts[end - 1];
    let last_end = last_start + sizes[end - 1];
    let base = sizes[start..end].iter().sum::<f32>() + gap * (end - start - 1) as f32;
    ((last_end - first) - base).max(0.0)
}

/// Cumulative track start offsets (relative to the container
/// content origin) with container-level distribution applied.
fn track_starts(
    sizes: &[f32],
    gap: f32,
    container_size: Option<f32>,
    distribution_value: &str,
) -> (Vec<f32>, f32) {
    if sizes.is_empty() {
        return (Vec::new(), 0.0);
    }
    let total: f32 = sizes.iter().sum::<f32>() + gap * (sizes.len() - 1) as f32;
    let free = container_size.map(|size| size - total).unwrap_or(0.0);
    let (start_offset, between) = match distribution_value {
        "normal" | "stretch" => (0.0, 0.0),
        "center" => (free.max(0.0) / 2.0, 0.0),
        "flex-end" | "end" | "right" | "bottom" => (free.max(0.0), 0.0),
        "space-between" if sizes.len() > 1 => (0.0, (free.max(0.0)) / (sizes.len() - 1) as f32),
        "space-around" => {
            let unit = free.max(0.0) / sizes.len() as f32;
            (unit / 2.0, unit)
        }
        "space-evenly" => {
            let unit = free.max(0.0) / (sizes.len() + 1) as f32;
            (unit, unit)
        }
        _ => (0.0, 0.0),
    };
    let mut starts = Vec::with_capacity(sizes.len());
    let mut cursor = start_offset;
    for &size in sizes {
        starts.push(cursor);
        cursor += size + gap + between;
    }
    (starts, between)
}

/// Lay out one grid item at the container content origin
/// (provisional), sized for its grid area. `area_h` is `Some` on
/// the final pass (row tracks known), `None` while measuring
/// rows from provisional heights.
#[allow(clippy::too_many_arguments)]
fn layout_grid_item(
    ctx: &LayoutCtx,
    dom: &Dom,
    item: &GridItem,
    origin_x: f32,
    origin_y: f32,
    area_w: f32,
    area_h: Option<f32>,
    container_width: f32,
    container_height: Option<f32>,
    col_sizes: &[f32],
    row_sizes: &[f32],
    placed_col: usize,
    placed_row: usize,
) -> Result<Placed> {
    let (target_w, target_h) = item_target_sizes(item, area_w, area_h);
    if item.is_text {
        let mut placed =
            layout_text_box(ctx, dom, item.node_id, origin_x, origin_y, area_w, target_w)?;
        if let Some(height) = target_h {
            placed.node.box_model.content.height = height;
        }
        return Ok(placed);
    }
    let Some(style) = item.style.clone() else {
        return Err(Error::Layout(
            "grid element item without a resolved style".to_string(),
        ));
    };
    let subgrid = subgrid_info_for(
        &style,
        col_sizes,
        row_sizes,
        placed_col,
        item.col_span,
        placed_row,
        item.row_span,
    );
    let hint = Hint {
        forced_width: target_w,
        forced_height: target_h,
        shrink_to_fit: target_w.is_none(),
        blockify: true,
        collapse_blocked: true,
        subgrid,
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

/// Final content sizes for an item in its area: specified sizes
/// win, stretch fills the area minus margins/extras, anything
/// else is natural (`None` → shrink-to-fit / content height).
fn item_target_sizes(
    item: &GridItem,
    area_w: f32,
    area_h: Option<f32>,
) -> (Option<f32>, Option<f32>) {
    let width = if let Some(specified) = item.specified_width {
        Some(clamp_w(item, specified))
    } else if item.justify_self == "stretch" && !item.margin_left_auto && !item.margin_right_auto {
        Some(clamp_w(
            item,
            (area_w - item.margin_left - item.margin_right - item.border_padding_w).max(0.0),
        ))
    } else {
        None
    };
    let height = match (item.specified_height, area_h) {
        (Some(specified), _) => Some(clamp_h(item, specified)),
        (None, Some(area_h))
            if item.align_self == "stretch"
                && !item.margin_top_auto
                && !item.margin_bottom_auto =>
        {
            Some(clamp_h(
                item,
                (area_h - item.margin_top - item.margin_bottom - item.border_padding_h).max(0.0),
            ))
        }
        _ => None,
    };
    (width, height)
}

fn clamp_w(item: &GridItem, width: f32) -> f32 {
    width.clamp(item.min_w, item.max_w.max(item.min_w))
}

fn clamp_h(item: &GridItem, height: f32) -> f32 {
    height.clamp(item.min_h, item.max_h.max(item.min_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_list_parses_fr_percent_and_auto() {
        let value = Value::List(vec![
            Value::Length(100.0),
            Value::Keyword("1fr".to_string()),
            Value::Percentage(25.0),
            Value::Keyword("auto".to_string()),
            Value::Keyword("2.5fr".to_string()),
        ]);
        let (tracks, _) = parse_track_list(&Some(value), None, 0.0);
        assert_eq!(tracks.len(), 5);
        assert_eq!(tracks[0], TrackSize::Fixed(100.0));
        assert_eq!(tracks[1], TrackSize::Fr(1.0));
        assert_eq!(tracks[2], TrackSize::Percentage(25.0));
        assert_eq!(tracks[3], TrackSize::Auto);
        assert_eq!(tracks[4], TrackSize::Fr(2.5));
    }

    #[test]
    fn repeat_and_minmax_functions_expand() {
        let value = Value::Function(
            "repeat".to_string(),
            vec![
                Value::Number(3.0),
                Value::Length(10.0),
                Value::Keyword("1fr".to_string()),
            ],
        );
        let (tracks, _) = parse_track_list(&Some(value), None, 0.0);
        assert_eq!(tracks.len(), 6);

        let value = Value::Function(
            "minmax".to_string(),
            vec![Value::Length(50.0), Value::Keyword("1fr".to_string())],
        );
        let (tracks, _) = parse_track_list(&Some(value), None, 0.0);
        assert_eq!(
            tracks,
            vec![TrackSize::MinMax(
                Box::new(TrackSize::Fixed(50.0)),
                Box::new(TrackSize::Fr(1.0))
            )]
        );
    }

    #[test]
    fn fr_tracks_share_definite_space() {
        let explicit = vec![
            TrackSize::Fixed(100.0),
            TrackSize::Fr(1.0),
            TrackSize::Fr(2.0),
        ];
        let sizes = size_axis_tracks(
            &explicit,
            &[],
            3,
            Some(700.0),
            0.0,
            &[0.0, 0.0, 0.0],
            &[],
            false,
        );
        assert_eq!(sizes, vec![100.0, 200.0, 400.0]);
    }

    #[test]
    fn fr_tracks_size_to_content_when_indefinite() {
        let explicit = vec![TrackSize::Fr(1.0), TrackSize::Auto];
        let sizes = size_axis_tracks(&explicit, &[], 2, None, 10.0, &[70.0, 40.0], &[], false);
        assert_eq!(sizes, vec![70.0, 40.0]);
    }

    #[test]
    fn axis_resolution_covers_lines_and_spans() {
        assert_eq!(
            resolve_axis(LineValue::Line(2), LineValue::Line(4), 3, &[]),
            (Some(1), 2)
        );
        assert_eq!(
            resolve_axis(LineValue::Line(-1), LineValue::Auto, 3, &[]),
            (Some(3), 1)
        );
        assert_eq!(
            resolve_axis(LineValue::Span(2), LineValue::Line(4), 3, &[]),
            (Some(1), 2)
        );
        assert_eq!(
            resolve_axis(LineValue::Auto, LineValue::Span(3), 3, &[]),
            (None, 3)
        );
        assert_eq!(
            resolve_axis(LineValue::Line(1), LineValue::Span(2), 3, &[]),
            (Some(0), 2)
        );
    }

    #[test]
    fn named_lines_resolve_by_name_and_occurrence() {
        // [main-start] 100px [mid] 50px [main-end] 25px [last]
        let value = Value::List(vec![
            Value::Keyword("[main-start]".to_string()),
            Value::Length(100.0),
            Value::Keyword("[mid]".to_string()),
            Value::Length(50.0),
            Value::Keyword("[main-end mid]".to_string()),
            Value::Length(25.0),
            Value::Keyword("[last]".to_string()),
        ]);
        let (tracks, names) = parse_track_list(&Some(value), None, 0.0);
        assert_eq!(tracks.len(), 3);
        assert_eq!(names.len(), 4);
        assert_eq!(names[0], vec!["main-start".to_string()]);
        assert_eq!(names[2], vec!["main-end".to_string(), "mid".to_string()]);
        let named = |text: &str| match text.split_once(' ') {
            Some((name, occurrence)) => parse_line_value(&Some(Value::List(vec![
                Value::Keyword(name.to_string()),
                Value::Number(occurrence.parse::<f32>().expect("occurrence")),
            ]))),
            None => parse_line_value(&Some(Value::Keyword(text.to_string()))),
        };
        // Start/end by name span the middle track.
        assert_eq!(
            resolve_axis(named("main-start"), named("main-end"), 3, &names),
            (Some(0), 2)
        );
        // Occurrence 2 of `mid` is line index 2.
        assert_eq!(
            resolve_axis(named("mid 2"), LineValue::Auto, 3, &names),
            (Some(2), 1)
        );
        // Negative occurrence counts from the last.
        assert_eq!(
            resolve_axis(named("mid -1"), LineValue::Auto, 3, &names),
            (Some(2), 1)
        );
        // `span <name>` finds the next line of that name.
        assert_eq!(
            resolve_axis(
                LineValue::Line(1),
                LineValue::SpanNamed("mid".to_string()),
                3,
                &names
            ),
            (Some(0), 1)
        );
        // Unknown names and zero occurrences fall back
        // to auto placement.
        assert_eq!(
            resolve_axis(named("nope"), LineValue::Auto, 3, &names),
            (None, 1)
        );
        assert_eq!(named("mid 0"), LineValue::Auto);
    }

    #[test]
    fn auto_repeat_expands_to_fill_container() {
        let repeat = |kind: &str, track: Value| {
            Value::Function(
                "repeat".to_string(),
                vec![Value::Keyword(kind.to_string()), track],
            )
        };
        // 100px tracks in a 350px container, gap 0: three
        // fit (a fourth would reach 400px).
        let (tracks, _) = parse_track_list(
            &Some(repeat("auto-fill", Value::Length(100.0))),
            Some(350.0),
            0.0,
        );
        assert_eq!(tracks.len(), 3);
        // With a 10px gap: 3*100 + 2*10 = 320 fits, a
        // fourth track makes 430.
        let (tracks, _) = parse_track_list(
            &Some(repeat("auto-fit", Value::Length(100.0))),
            Some(350.0),
            10.0,
        );
        assert_eq!(tracks.len(), 3);
        // Exact fit counts, and a pattern wider than the
        // container still expands once.
        let (tracks, _) = parse_track_list(
            &Some(repeat("auto-fill", Value::Length(100.0))),
            Some(300.0),
            0.0,
        );
        assert_eq!(tracks.len(), 3);
        let (tracks, _) = parse_track_list(
            &Some(repeat("auto-fill", Value::Length(400.0))),
            Some(300.0),
            0.0,
        );
        assert_eq!(tracks.len(), 1);
        // Indefinite container and flexible patterns
        // expand once.
        let (tracks, _) =
            parse_track_list(&Some(repeat("auto-fill", Value::Length(100.0))), None, 0.0);
        assert_eq!(tracks.len(), 1);
        let (tracks, _) = parse_track_list(
            &Some(repeat("auto-fill", Value::Keyword("1fr".to_string()))),
            Some(350.0),
            0.0,
        );
        assert_eq!(tracks.len(), 1);
        // A fixed track ahead of the repeat consumes
        // its share of the container.
        let value = Value::List(vec![
            Value::Length(50.0),
            repeat("auto-fill", Value::Length(100.0)),
        ]);
        let (tracks, _) = parse_track_list(&Some(value), Some(350.0), 0.0);
        assert_eq!(tracks.len(), 4);
    }
}
