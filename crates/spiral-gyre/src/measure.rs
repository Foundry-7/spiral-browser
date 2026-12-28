//! Intrinsic sizing for Gyre: max-content and min-content widths,
//! specified sizes with `box-sizing` and min/max clamping, and the
//! fixed text metrics every formatter shares.
//!
//! Word widths are the shaped advances of the node's
//! resolved bundled font (M3-57, ADR 0047), so layout
//! measures with the face the rasteriser draws; line
//! height keeps the engine's model: a default of 1.25
//! times the font size (a 16px font gives a 20px line
//! height). Percentage
//! sizes encountered during intrinsic measurement resolve against
//! the available width handed in by the caller; with an indefinite
//! containing block that is an approximation, recorded with the
//! other intrinsic-sizing limits in the M2-07 task Result.

use crate::block::resolve_length;
use crate::style::{ResolvedStyle, StyleResolver};
use spiral_dom::{Dom, Node, NodeId};
use spiral_fmt::{Stylesheet, Value};

/// Text metrics for a node: space advance, line height,
/// font size and the resolved bundled font (M3-57) word
/// widths are shaped in (`word_width`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    /// Advance width of one space in `font` (the gap
    /// between words), at `font_size`.
    pub char_width: f32,
    /// Height of one line box of text.
    pub line_height: f32,
    /// Resolved font size in pixels.
    pub font_size: f32,
    /// Resolved bundled font (M3-57).
    pub font: crate::fonts::TextFont,
}

impl TextMetrics {
    /// `text` on a line of this height whose top is `line_top`.
    pub(crate) fn line(&self, x: f32, line_top: f32, text: String) -> crate::TextLine {
        crate::TextLine {
            x,
            y: line_top + (self.line_height - self.font_size) / 2.0,
            font_size: self.font_size,
            font: self.font,
            text,
        }
    }
}

impl Default for TextMetrics {
    fn default() -> Self {
        let font = crate::fonts::TextFont::default();
        Self {
            char_width: crate::fonts::shaped_width_px(" ", font, 16.0),
            line_height: 20.0,
            font_size: 16.0,
            font,
        }
    }
}

/// Effective text metrics for `node_id`, folding `font-size` and
/// `line-height` down the ancestor chain (the only inherited
/// properties intrinsic sizing and line layout need beyond
/// `text-align`, which `ResolvedStyle::resolve` inherits).
#[must_use]
pub fn text_metrics_for(dom: &Dom, node_id: NodeId, stylesheet: &Stylesheet) -> TextMetrics {
    let cache = std::rc::Rc::new(std::cell::RefCell::new(crate::style::OwnedStyleCache::new(
        stylesheet,
    )));
    text_metrics_for_with_cache(dom, node_id, &cache)
}

/// [`text_metrics_for`] resolving through a pass cache
/// (M3-86): the ancestor chain is computed once per pass
/// instead of once per text node.
#[must_use]
pub(crate) fn text_metrics_for_with_cache(
    dom: &Dom,
    node_id: NodeId,
    cache: &StyleResolver,
) -> TextMetrics {
    // Ancestor chain from the root down to (and including) the node.
    let mut chain = Vec::new();
    let mut cursor = Some(node_id);
    while let Some(id) = cursor {
        chain.push(id);
        cursor = dom.get_parent(id);
    }
    chain.reverse();

    // Font size at each chain element (after its own
    // declaration), so a numeric/percentage line-height uses
    // the declaring element's own font size, not the final one.
    let mut font_size = 16.0_f32;
    let mut font_sizes: Vec<f32> = Vec::with_capacity(chain.len());
    for &id in &chain {
        let style = cached_style(dom, id, cache);
        match &style.font_size {
            Some(Value::Length(px)) => font_size = *px,
            Some(Value::Number(n)) => font_size = *n,
            Some(Value::Percentage(pct)) => font_size *= pct / 100.0,
            _ => {}
        }
        font_sizes.push(font_size);
    }

    let mut line_height: Option<f32> = None;
    for (idx, &id) in chain.iter().enumerate().rev() {
        let own_font_size = font_sizes[idx];
        let style = cached_style(dom, id, cache);
        match &style.line_height {
            Some(Value::Length(px)) => line_height = Some(*px),
            Some(Value::Number(n)) => line_height = Some(n * own_font_size),
            Some(Value::Percentage(pct)) => line_height = Some(pct / 100.0 * own_font_size),
            Some(Value::Keyword(kw)) if kw == "normal" => {
                line_height = Some(own_font_size * 1.25);
            }
            _ => {}
        }
        if line_height.is_some() {
            break;
        }
    }

    // The resolved font (M3-57): element styles inherit
    // `font-family`/`weight`/`style` through the cascade,
    // but a text node's own resolved style is the default
    // (style computation only folds elements), so take the
    // nearest element ancestor's resolved font.
    let font = chain
        .iter()
        .rev()
        .find(|&&id| matches!(dom.get_node(id), Some(Node::Element(_))))
        .map(|&id| cached_style(dom, id, cache).text_font())
        .unwrap_or_default();
    TextMetrics {
        char_width: crate::fonts::shaped_width_px(" ", font, font_size),
        line_height: line_height.unwrap_or(font_size * 1.25),
        font_size,
        font,
    }
}

/// Resolve one node's style through a pass cache.
fn cached_style(dom: &Dom, node_id: NodeId, cache: &StyleResolver) -> ResolvedStyle {
    cache.borrow_mut().resolve(dom, node_id)
}

/// An unbreakable piece of a text run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    /// Its characters, without surrounding whitespace.
    pub text: String,
    /// Whether whitespace separates it from the word before. False
    /// for the first word and at breaks inside unspaced text, such
    /// as after a hyphen or between ideographs.
    pub space_before: bool,
}

/// Whitespace-collapsed words of a text run (`white-space: normal`
/// collapsing: every whitespace sequence is one space, ends trim).
///
/// M2-12: segmentation is UAX #14 ([`crate::text::break_segments`])
/// rather than a whitespace split, so CJK text with no spaces
/// still breaks between ideographs. Whitespace-only segments are
/// dropped (collapsing), and remaining segments are trimmed of
/// surrounding whitespace; [`Word::space_before`] says where the
/// collapsed text has a space.
#[must_use]
pub fn collapsed_words(content: &str) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut space = false;
    for segment in crate::text::break_segments(content) {
        space |= segment.starts_with(char::is_whitespace);
        let text = segment.trim();
        if !text.is_empty() {
            words.push(Word {
                text: text.to_string(),
                space_before: space && !words.is_empty(),
            });
            space = false;
        }
        space |= segment.ends_with(char::is_whitespace);
    }
    words
}

/// How a text run's whitespace is treated (CSS Text 3 §4.1,
/// single-keyword values; the CSS Text 4 two-keyword syntax
/// is not accepted by style resolution).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WhiteSpaceMode {
    /// Collapse whitespace, trim segment ends, soft-wrap.
    Normal,
    /// Collapse like `normal`, with soft wrapping suppressed
    /// for runs in this mode (a nested run inside a wrapping
    /// container is the M3-78 subset noted in `inline`).
    Nowrap,
    /// Preserve spaces, tabs and segment breaks, with soft
    /// wrapping suppressed for runs in this mode (same
    /// M3-78 subset for nested runs).
    Pre,
    /// Preserve like `pre`, but soft-wrap at break
    /// opportunities.
    PreWrap,
    /// Collapse spaces/tabs like `normal`, but preserve
    /// segment breaks as forced breaks.
    PreLine,
    /// Preserve like `pre-wrap`, with breaks allowed after
    /// any preserved space run (approximated as `pre-wrap`
    /// with space-attached segments).
    BreakSpaces,
}

impl WhiteSpaceMode {
    /// The mode for a resolved `white-space` keyword.
    /// Unknown keywords behave as `normal` (style
    /// resolution drops them earlier; this is defensive).
    #[must_use]
    pub(crate) fn parse(keyword: &str) -> Self {
        match keyword {
            "nowrap" => Self::Nowrap,
            "pre" => Self::Pre,
            "pre-wrap" => Self::PreWrap,
            "pre-line" => Self::PreLine,
            "break-spaces" => Self::BreakSpaces,
            _ => Self::Normal,
        }
    }

    /// Whether soft wrapping at break opportunities applies.
    #[must_use]
    pub(crate) fn wraps(self) -> bool {
        matches!(
            self,
            Self::Normal | Self::PreWrap | Self::PreLine | Self::BreakSpaces
        )
    }
}

/// One piece of a text run after `white-space` processing:
/// a word (with any preserved leading spaces already in
/// `text`), or an empty piece marking a blank line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WhiteSpaceSegment {
    /// The segment text (may be empty for a blank line).
    pub text: String,
    /// Whether a collapsed space precedes it (modes that
    /// collapse; preserved modes carry their spaces in
    /// `text` instead).
    pub space_before: bool,
    /// Whether a forced break (a preserved segment break)
    /// precedes it.
    pub break_before: bool,
}

/// The `white-space` mode applying to a text node's run:
/// the nearest element ancestor's resolved (already
/// inherited) `white-space`.
#[must_use]
pub(crate) fn white_space_mode_for(
    dom: &Dom,
    node_id: NodeId,
    cache: &StyleResolver,
) -> WhiteSpaceMode {
    let mut cursor = Some(node_id);
    while let Some(id) = cursor {
        if matches!(dom.get_node(id), Some(Node::Element(_))) {
            let style = cached_style(dom, id, cache);
            return WhiteSpaceMode::parse(&style.white_space);
        }
        cursor = dom.get_parent(id);
    }
    WhiteSpaceMode::Normal
}

/// The hard lines of `content`, split on segment breaks
/// (`\n`, `\r`, `\r\n`). A break at the very end of the
/// content does not yield a trailing empty line (the
/// final segment break is removed, as in CSS Text).
fn hard_lines(content: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = content.chars().peekable();
    let mut ended_with_break = false;
    while let Some(ch) = chars.next() {
        ended_with_break = false;
        match ch {
            '\n' => {
                lines.push(std::mem::take(&mut current));
                ended_with_break = true;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut current));
                ended_with_break = true;
            }
            _ => current.push(ch),
        }
    }
    lines.push(current);
    if ended_with_break {
        lines.pop();
    }
    lines
}

/// Whether `content` ends with a segment break. Inline
/// collection uses this to carry a forced break across
/// text-node boundaries (the break itself yields no
/// segment inside its own node when it is last, matching
/// the trailing-break removal in [`hard_lines`]).
#[must_use]
pub(crate) fn ends_with_segment_break(content: &str) -> bool {
    content.ends_with('\n') || content.ends_with('\r')
}

/// Expand tabs in one hard line to the next multiple-of-8
/// tab stop (the default `tab-size`), counting the
/// starting column in display columns of the text before
/// the line in the same run.
fn expand_tabs(line: &str, start_column: usize) -> String {
    let mut out = String::with_capacity(line.len());
    let mut column = start_column;
    for ch in line.chars() {
        if ch == '\t' {
            let count = 8 - (column % 8);
            for _ in 0..count {
                out.push(' ');
            }
            column += count;
        } else {
            out.push(ch);
            column += crate::text::east_asian_width_units(ch) as usize;
        }
    }
    out
}

/// Whether a text run has any content under `mode`:
/// preserved spaces/breaks count as content, collapsed-
/// away whitespace does not. Flex/grid use this to skip
/// whitespace-only text items.
#[must_use]
pub(crate) fn white_space_has_content(content: &str, mode: WhiteSpaceMode) -> bool {
    let segments = white_space_segments(content, mode, 0);
    !(segments.is_empty()
        || (segments.len() == 1 && segments[0].text.is_empty() && !segments[0].break_before))
}

/// The segments of a text run under `mode`: collapsed
/// words for the collapsing modes, preserved-space words
/// for the preserving modes. `start_column` is the
/// display column at which the run's first line begins
/// (for tab-stop expansion); later hard lines restart at
/// column zero. Blank hard lines yield one empty segment.
#[must_use]
pub(crate) fn white_space_segments(
    content: &str,
    mode: WhiteSpaceMode,
    start_column: usize,
) -> Vec<WhiteSpaceSegment> {
    if content.is_empty() {
        return Vec::new();
    }
    let segment = |text: String, space_before: bool, break_before: bool| WhiteSpaceSegment {
        text,
        space_before,
        break_before,
    };
    match mode {
        WhiteSpaceMode::Normal | WhiteSpaceMode::Nowrap => collapsed_words(content)
            .into_iter()
            .map(|word| segment(word.text, word.space_before, false))
            .collect(),
        WhiteSpaceMode::PreLine => {
            let mut out = Vec::new();
            for (index, line) in hard_lines(content).iter().enumerate() {
                let words = collapsed_words(line);
                if words.is_empty() {
                    out.push(segment(String::new(), false, index > 0));
                } else {
                    for (word_index, word) in words.into_iter().enumerate() {
                        out.push(segment(
                            word.text,
                            word.space_before,
                            index > 0 && word_index == 0,
                        ));
                    }
                }
            }
            out
        }
        WhiteSpaceMode::Pre | WhiteSpaceMode::PreWrap | WhiteSpaceMode::BreakSpaces => {
            let mut out = Vec::new();
            for (index, raw_line) in hard_lines(content).iter().enumerate() {
                let line = expand_tabs(raw_line, if index == 0 { start_column } else { 0 });
                let mut pending = String::new();
                let mut emitted = false;
                for raw in crate::text::break_segments(&line) {
                    // The non-whitespace core of this
                    // segment (if any), with its byte span.
                    let mut core: Option<(usize, usize)> = None;
                    for (at, ch) in raw.char_indices() {
                        if !ch.is_whitespace() {
                            let end = at + ch.len_utf8();
                            core = Some(match core {
                                Some((start, _)) => (start, end),
                                None => (at, end),
                            });
                        }
                    }
                    let Some((core_start, core_end)) = core else {
                        pending.push_str(&raw);
                        continue;
                    };
                    pending.push_str(&raw[..core_start]);
                    let mut text = std::mem::take(&mut pending);
                    text.push_str(&raw[core_start..core_end]);
                    out.push(segment(text, false, index > 0 && !emitted));
                    emitted = true;
                    pending = raw[core_end..].to_string();
                }
                if emitted {
                    if let Some(last) = out.last_mut() {
                        last.text.push_str(&pending);
                    }
                } else if pending.is_empty() {
                    out.push(segment(String::new(), false, index > 0));
                } else {
                    out.push(segment(pending, false, index > 0));
                }
            }
            out
        }
    }
}

/// Width of one word under `metrics`: the shaped advance
/// sum in the metrics' bundled font (M3-57), so layout
/// measures with the face the rasteriser draws — including
/// zero for zero-advance runs (zero-width spaces,
/// combining-only), which draw with no advance either
/// (M3-57 review round 1: no separate fallback model to
/// diverge from the draw).
#[must_use]
pub fn word_width(word: &str, metrics: TextMetrics) -> f32 {
    crate::fonts::shaped_width_px(word, metrics.font, metrics.font_size)
}

/// Intrinsic width of one text run under its
/// `white-space` mode: collapsed measuring for the
/// collapsing modes, longest preserved hard line for
/// `pre` (min- and max-content alike, since it does not
/// wrap), and per-line collapsed/word measures for
/// `pre-line`/`pre-wrap`/`break-spaces`.
fn intrinsic_text_width(
    content: &str,
    mode: WhiteSpaceMode,
    metrics: TextMetrics,
    min_mode: bool,
) -> f32 {
    let collapsed_width = |line: &str| -> f32 {
        let words = collapsed_words(line);
        let text_width: f32 = words.iter().map(|w| word_width(&w.text, metrics)).sum();
        let spaces = words.iter().filter(|w| w.space_before).count();
        text_width + metrics.char_width * spaces as f32
    };
    let longest_word = |line: &str| -> f32 {
        collapsed_words(line)
            .iter()
            .map(|w| word_width(&w.text, metrics))
            .fold(0.0, f32::max)
    };
    match mode {
        WhiteSpaceMode::Normal => {
            if min_mode {
                longest_word(content)
            } else {
                collapsed_width(content)
            }
        }
        // For a text run in `nowrap` mode, intrinsic sizing
        // treats it as unwrappable, so its min-content is
        // its full collapsed width. (Line breaking in a
        // wrapping container can still split such a run at
        // its leaves; per-leaf soft-break gating is owned
        // by M3-78.)
        WhiteSpaceMode::Nowrap => collapsed_width(content),
        WhiteSpaceMode::PreLine => {
            if min_mode {
                hard_lines(content)
                    .iter()
                    .map(|line| longest_word(line))
                    .fold(0.0, f32::max)
            } else {
                hard_lines(content)
                    .iter()
                    .map(|line| collapsed_width(line))
                    .fold(0.0, f32::max)
            }
        }
        WhiteSpaceMode::Pre => hard_lines(content)
            .iter()
            .map(|line| word_width(&expand_tabs(line, 0), metrics))
            .fold(0.0, f32::max),
        WhiteSpaceMode::PreWrap | WhiteSpaceMode::BreakSpaces => {
            if min_mode {
                white_space_segments(content, mode, 0)
                    .iter()
                    .map(|seg| word_width(seg.text.trim(), metrics))
                    .fold(0.0, f32::max)
            } else {
                hard_lines(content)
                    .iter()
                    .map(|line| word_width(&expand_tabs(line, 0), metrics))
                    .fold(0.0, f32::max)
            }
        }
    }
}

/// Horizontal border-plus-padding extras of a style, and the
/// non-`auto` horizontal margins, resolved against `containing_width`.
#[must_use]
pub fn horizontal_extras(style: &ResolvedStyle, containing_width: f32) -> (f32, f32) {
    let border_padding = resolve_length(&style.border_left_width, containing_width)
        + resolve_length(&style.padding_left, containing_width)
        + resolve_length(&style.padding_right, containing_width)
        + resolve_length(&style.border_right_width, containing_width);
    let margins = non_auto_length(&style.margin_left, containing_width)
        + non_auto_length(&style.margin_right, containing_width);
    (border_padding, margins)
}

/// Vertical border-plus-padding extras and non-`auto` vertical
/// margins, resolved against `containing_width` (all CSS margin
/// percentages resolve against the containing block's width).
#[must_use]
pub fn vertical_extras(style: &ResolvedStyle, containing_width: f32) -> (f32, f32) {
    let border_padding = resolve_length(&style.border_top_width, containing_width)
        + resolve_length(&style.padding_top, containing_width)
        + resolve_length(&style.padding_bottom, containing_width)
        + resolve_length(&style.border_bottom_width, containing_width);
    let margins = non_auto_length(&style.margin_top, containing_width)
        + non_auto_length(&style.margin_bottom, containing_width);
    (border_padding, margins)
}

/// A margin length with `auto` counting as zero.
#[must_use]
pub fn non_auto_length(val: &Value, containing_width: f32) -> f32 {
    if matches!(val, Value::Keyword(kw) if kw.eq_ignore_ascii_case("auto")) {
        0.0
    } else {
        resolve_length(val, containing_width)
    }
}

/// Whether a size value is the `auto` (or `none`, for max sizes)
/// keyword, meaning "no specified size".
#[must_use]
pub fn is_auto_size(val: &Value) -> bool {
    matches!(val, Value::Keyword(kw) if kw.eq_ignore_ascii_case("auto") || kw.eq_ignore_ascii_case("none"))
}

/// Whether the node is an `<img>` element (M3-52 replaced
/// sizing).
pub(crate) fn is_img_element(dom: &Dom, node_id: NodeId) -> bool {
    dom.get_tag(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("img"))
}

/// A form control's kind (M3-55): drives replaced sizing
/// here, painting in `spiral-paint`, and field interaction
/// in the renderer. Unknown input types are text, per HTML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    /// Single-line text input (also search/email/url/tel/…).
    Text,
    /// Password input (value masked when painted).
    Password,
    /// `type=hidden`: carries a value, never laid out.
    Hidden,
    /// Checkbox.
    Checkbox,
    /// Radio button.
    Radio,
    /// `<textarea>`.
    Textarea,
    /// `<select>`.
    Select,
    /// Submit button (`input[type=submit]`, or a `<button>`
    /// whose type is submit/default inside a form).
    Submit,
    /// Push/reset button (never submits successfully).
    Button,
}

/// The form-control kind of `node_id`, if it is one.
#[must_use]
pub fn control_kind(dom: &Dom, node_id: NodeId) -> Option<ControlKind> {
    let tag = dom.get_tag(node_id)?;
    match tag.to_ascii_lowercase().as_str() {
        "input" => {
            let kind = dom
                .get_attribute(node_id, "type")
                .unwrap_or("text")
                .trim()
                .to_ascii_lowercase();
            Some(match kind.as_str() {
                "checkbox" => ControlKind::Checkbox,
                "radio" => ControlKind::Radio,
                "hidden" => ControlKind::Hidden,
                "password" => ControlKind::Password,
                "submit" => ControlKind::Submit,
                "button" | "reset" => ControlKind::Button,
                _ => ControlKind::Text,
            })
        }
        "textarea" => Some(ControlKind::Textarea),
        "select" => Some(ControlKind::Select),
        "button" => {
            let kind = dom
                .get_attribute(node_id, "type")
                .unwrap_or("submit")
                .trim()
                .to_ascii_lowercase();
            Some(if kind == "button" || kind == "reset" {
                ControlKind::Button
            } else {
                ControlKind::Submit
            })
        }
        _ => None,
    }
}

/// Whether the node is a form control (M3-55).
#[must_use]
pub fn is_form_control(dom: &Dom, node_id: NodeId) -> bool {
    control_kind(dom, node_id).is_some()
}

fn collect_text_content(dom: &Dom, node_id: NodeId, out: &mut String) {
    if let Some(Node::Text(text)) = dom.get_node(node_id) {
        out.push_str(&text.content);
    }
    for child in dom.child_node_list(node_id).resolve(dom) {
        collect_text_content(dom, child, out);
    }
}

fn collect_elements(dom: &Dom, node_id: NodeId, out: &mut Vec<NodeId>) {
    if matches!(dom.get_node(node_id), Some(Node::Element(_))) {
        out.push(node_id);
    }
    for child in dom.child_node_list(node_id).resolve(dom) {
        collect_elements(dom, child, out);
    }
}

/// `(value, label)` of a `<select>`'s options in document
/// order (M3-55): value is the `value` attribute or the
/// trimmed label text.
#[must_use]
pub fn select_options(dom: &Dom, node_id: NodeId) -> Vec<(String, String)> {
    let mut descendants = Vec::new();
    collect_elements(dom, node_id, &mut descendants);
    descendants
        .into_iter()
        .filter(|id| {
            dom.get_tag(*id)
                .is_some_and(|t| t.eq_ignore_ascii_case("option"))
        })
        .map(|id| {
            let mut label = String::new();
            collect_text_content(dom, id, &mut label);
            let label = label.trim().to_string();
            let value = dom
                .get_attribute(id, "value")
                .map(str::to_string)
                .unwrap_or_else(|| label.clone());
            (value, label)
        })
        .collect()
}

/// The selected option's value: the first option with a
/// `selected` attribute, else the first option, else empty.
#[must_use]
pub fn selected_option_value(dom: &Dom, node_id: NodeId) -> String {
    let mut descendants = Vec::new();
    collect_elements(dom, node_id, &mut descendants);
    let options: Vec<NodeId> = descendants
        .into_iter()
        .filter(|id| {
            dom.get_tag(*id)
                .is_some_and(|t| t.eq_ignore_ascii_case("option"))
        })
        .collect();
    let chosen = options
        .iter()
        .find(|id| dom.get_attribute(**id, "selected").is_some())
        .or_else(|| options.first());
    match chosen {
        Some(id) => {
            if let Some(value) = dom.get_attribute(*id, "value") {
                value.to_string()
            } else {
                let mut label = String::new();
                collect_text_content(dom, *id, &mut label);
                label.trim().to_string()
            }
        }
        None => String::new(),
    }
}

/// A control's initial value from the DOM (M3-55): the
/// `value` attribute for inputs/buttons, text content for
/// `<textarea>`, the selected option's value for `<select>`.
#[must_use]
pub fn initial_control_value(dom: &Dom, node_id: NodeId) -> String {
    match control_kind(dom, node_id) {
        Some(ControlKind::Textarea) => {
            let mut text = String::new();
            collect_text_content(dom, node_id, &mut text);
            text
        }
        Some(ControlKind::Select) => selected_option_value(dom, node_id),
        Some(_) => dom
            .get_attribute(node_id, "value")
            .map(str::to_string)
            .unwrap_or_default(),
        None => String::new(),
    }
}

fn positive_attr(dom: &Dom, node_id: NodeId, name: &str, default: f32) -> f32 {
    dom.get_attribute(node_id, name)
        .and_then(|raw| raw.trim().parse::<f32>().ok())
        .filter(|value| *value > 0.0 && value.is_finite())
        .unwrap_or(default)
}

/// Replaced content size of a form control (M3-55):
/// specified CSS sizes win; otherwise the kind's natural
/// size (text fields from `size`, textareas from
/// `cols`/`rows`, selects from their widest option,
/// checkbox/radio a font-size square). `<button>` returns
/// `None` (sized by its contents like any element).
pub(crate) fn control_content_size(
    dom: &Dom,
    cache: &StyleResolver,
    node_id: NodeId,
    style: &ResolvedStyle,
    containing_width: f32,
    containing_height: Option<f32>,
) -> Option<(f32, f32)> {
    let kind = control_kind(dom, node_id)?;
    // `<button>` elements size from their contents (like
    // any element); only input-type buttons are replaced.
    if dom
        .get_tag(node_id)
        .is_some_and(|t| t.eq_ignore_ascii_case("button"))
    {
        return None;
    }
    let metrics = text_metrics_for_with_cache(dom, node_id, cache);
    let avg_char = crate::fonts::shaped_width_px("x", metrics.font, metrics.font_size);
    let intrinsic = match kind {
        ControlKind::Hidden => (0.0, 0.0),
        ControlKind::Checkbox | ControlKind::Radio => (metrics.font_size, metrics.font_size),
        ControlKind::Textarea => {
            let cols = positive_attr(dom, node_id, "cols", 20.0);
            let rows = positive_attr(dom, node_id, "rows", 2.0);
            (cols * avg_char, rows * metrics.line_height)
        }
        ControlKind::Select => {
            let widest = select_options(dom, node_id)
                .iter()
                .map(|(_, label)| {
                    crate::fonts::shaped_width_px(label, metrics.font, metrics.font_size)
                })
                .fold(0.0f32, f32::max);
            (widest + 3.0 * avg_char, metrics.line_height)
        }
        ControlKind::Submit => {
            let label = initial_control_value(dom, node_id);
            let label = if label.is_empty() {
                "Submit".to_string()
            } else {
                label
            };
            let width = crate::fonts::shaped_width_px(&label, metrics.font, metrics.font_size)
                + 2.0 * avg_char;
            (width, metrics.line_height)
        }
        ControlKind::Text | ControlKind::Password | ControlKind::Button => {
            let size = positive_attr(dom, node_id, "size", 20.0);
            (size * avg_char, metrics.line_height)
        }
    };
    let width = specified_content_width(style, containing_width).unwrap_or(intrinsic.0);
    let height =
        specified_content_height(style, containing_width, containing_height).unwrap_or(intrinsic.1);
    Some((width.max(0.0), height.max(0.0)))
}

/// An HTML dimension attribute (`width`/`height` on
/// `<img>`) as a pixel length: the leading numeric prefix,
/// when positive and finite. Percentage dimensions are out
/// of the subset and read as absent (M3-52).
pub(crate) fn dimension_attr(dom: &Dom, node_id: NodeId, name: &str) -> Option<f32> {
    let raw = dom.get_attribute(node_id, name)?.trim();
    if raw.ends_with('%') {
        return None;
    }
    let prefix: String = raw
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let value: f32 = prefix.parse().ok()?;
    (value > 0.0 && value.is_finite()).then_some(value)
}

/// Content-box width from a specified CSS `width`, honouring
/// `box-sizing`. `None` when `width` is `auto` or unsupported.
/// Percentages resolve against `containing_width`.
#[must_use]
pub fn specified_content_width(style: &ResolvedStyle, containing_width: f32) -> Option<f32> {
    let raw = style.width.as_ref()?;
    if is_auto_size(raw) {
        return None;
    }
    let specified = resolve_length(raw, containing_width);
    Some(adjust_for_box_sizing_width(
        style,
        containing_width,
        specified,
    ))
}

/// Content-box height from a specified CSS `height`. Percentages
/// resolve only against a definite containing height; against an
/// indefinite one the height is `auto` (CSS 2.1 §10.5).
#[must_use]
pub fn specified_content_height(
    style: &ResolvedStyle,
    containing_width: f32,
    containing_height: Option<f32>,
) -> Option<f32> {
    let raw = style.height.as_ref()?;
    if is_auto_size(raw) {
        return None;
    }
    let specified = match raw {
        Value::Percentage(pct) => pct / 100.0 * containing_height?,
        _ => resolve_length(raw, containing_width),
    };
    let vertical = resolve_length(&style.border_top_width, containing_width)
        + resolve_length(&style.padding_top, containing_width)
        + resolve_length(&style.padding_bottom, containing_width)
        + resolve_length(&style.border_bottom_width, containing_width);
    Some(adjust_for_box_sizing(style, vertical, specified))
}

/// Minimum content width from `min-width` (0 when auto/none or
/// absent), converted from the `box-sizing` box.
#[must_use]
pub fn min_width_content(style: &ResolvedStyle, containing_width: f32) -> f32 {
    match &style.min_width {
        Some(min) if !is_auto_size(min) => convert_width_limit(
            style,
            containing_width,
            resolve_length(min, containing_width),
        ),
        _ => 0.0,
    }
}

/// Maximum content width from `max-width` (`None` when
/// auto/none or absent), converted from the `box-sizing` box.
#[must_use]
pub fn max_width_content(style: &ResolvedStyle, containing_width: f32) -> Option<f32> {
    match &style.max_width {
        Some(max) if !is_auto_size(max) => Some(convert_width_limit(
            style,
            containing_width,
            resolve_length(max, containing_width),
        )),
        _ => None,
    }
}

/// Minimum content height from `min-height` (0 when the
/// percentage basis is indefinite), converted from `box-sizing`.
#[must_use]
pub fn min_height_content(
    style: &ResolvedStyle,
    containing_width: f32,
    containing_height: Option<f32>,
) -> f32 {
    match &style.min_height {
        Some(min) if !is_auto_size(min) => {
            resolve_height_value(min, containing_width, containing_height)
                .map(|v| convert_height_limit(style, containing_width, v))
                .unwrap_or(0.0)
        }
        _ => 0.0,
    }
}

/// Maximum content height from `max-height` (`None` when
/// auto/none, absent, or percentage against an indefinite basis).
#[must_use]
pub fn max_height_content(
    style: &ResolvedStyle,
    containing_width: f32,
    containing_height: Option<f32>,
) -> Option<f32> {
    match &style.max_height {
        Some(max) if !is_auto_size(max) => {
            resolve_height_value(max, containing_width, containing_height)
                .map(|v| convert_height_limit(style, containing_width, v))
        }
        _ => None,
    }
}

fn convert_width_limit(style: &ResolvedStyle, containing_width: f32, limit: f32) -> f32 {
    if style.box_sizing == "border-box" {
        let (border_padding, _) = horizontal_extras(style, containing_width);
        (limit - border_padding).max(0.0)
    } else {
        limit
    }
}

fn convert_height_limit(style: &ResolvedStyle, containing_width: f32, limit: f32) -> f32 {
    if style.box_sizing == "border-box" {
        let (border_padding, _) = vertical_extras(style, containing_width);
        (limit - border_padding).max(0.0)
    } else {
        limit
    }
}

/// Clamp a content width by `min-width`/`max-width` (percentages
/// against `containing_width`; `min-width: auto` counts as zero in
/// this engine outside flex main sizing, which applies its own
/// min-content floor). `max-width: none` is unbounded. Limits are
/// specified in the `box-sizing` box, so under `border-box` they
/// convert to content sizes before clamping.
#[must_use]
pub fn clamp_width(style: &ResolvedStyle, containing_width: f32, content_width: f32) -> f32 {
    let mut width = content_width.max(0.0);
    if let Some(max) = max_width_content(style, containing_width) {
        width = width.min(max);
    }
    width = width.max(min_width_content(style, containing_width));
    width.max(0.0)
}

/// Clamp a content height by `min-height`/`max-height`.
/// Percentage minimums against an indefinite containing height are
/// zero; percentage maximums there are unbounded (treated as none).
/// Limits convert from the `box-sizing` box like `clamp_width`.
#[must_use]
pub fn clamp_height(
    style: &ResolvedStyle,
    containing_width: f32,
    containing_height: Option<f32>,
    content_height: f32,
) -> f32 {
    let mut height = content_height.max(0.0);
    if let Some(max) = max_height_content(style, containing_width, containing_height) {
        height = height.min(max);
    }
    height = height.max(min_height_content(
        style,
        containing_width,
        containing_height,
    ));
    height.max(0.0)
}

fn resolve_height_value(
    val: &Value,
    containing_width: f32,
    containing_height: Option<f32>,
) -> Option<f32> {
    match val {
        Value::Percentage(pct) => Some(pct / 100.0 * containing_height?),
        _ => Some(resolve_length(val, containing_width)),
    }
}

fn adjust_for_box_sizing_width(
    style: &ResolvedStyle,
    containing_width: f32,
    specified: f32,
) -> f32 {
    if style.box_sizing == "border-box" {
        let extras = resolve_length(&style.border_left_width, containing_width)
            + resolve_length(&style.padding_left, containing_width)
            + resolve_length(&style.padding_right, containing_width)
            + resolve_length(&style.border_right_width, containing_width);
        (specified - extras).max(0.0)
    } else {
        specified
    }
}

fn adjust_for_box_sizing(style: &ResolvedStyle, extras: f32, specified: f32) -> f32 {
    if style.box_sizing == "border-box" {
        (specified - extras).max(0.0)
    } else {
        specified
    }
}

/// Natural pixel sizes of loaded `<img>` elements by node
/// id (M3-52): threaded into intrinsic measurement so
/// shrink-to-fit wrappers size around the image itself,
/// not zero.
pub(crate) type ImageSizes = std::collections::HashMap<NodeId, (u32, u32)>;

/// Max-content content width of `node_id`: the width it would take
/// with no wrapping, given `available_width` for percentage
/// resolution during the walk. Text is its unwrapped collapsed
/// width; a specified `width` wins; containers combine their
/// in-flow children per their formatting context (flex rows sum,
/// block containers take their widest block or inline run).
#[must_use]
pub fn max_content_width(
    dom: &Dom,
    stylesheet: &Stylesheet,
    node_id: NodeId,
    available_width: f32,
    image_sizes: &ImageSizes,
) -> f32 {
    let cache = std::rc::Rc::new(std::cell::RefCell::new(crate::style::OwnedStyleCache::new(
        stylesheet,
    )));
    max_content_width_with_cache(dom, &cache, node_id, available_width, image_sizes)
}

/// [`max_content_width`] resolving through a pass cache
/// (M3-86).
#[must_use]
pub(crate) fn max_content_width_with_cache(
    dom: &Dom,
    cache: &StyleResolver,
    node_id: NodeId,
    available_width: f32,
    image_sizes: &ImageSizes,
) -> f32 {
    intrinsic_width(dom, cache, node_id, available_width, false, image_sizes)
}

/// Min-content content width of `node_id`: the narrowest width
/// without overflow (longest word, widest unbreakable item).
#[must_use]
pub fn min_content_width(
    dom: &Dom,
    stylesheet: &Stylesheet,
    node_id: NodeId,
    available_width: f32,
    image_sizes: &ImageSizes,
) -> f32 {
    let cache = std::rc::Rc::new(std::cell::RefCell::new(crate::style::OwnedStyleCache::new(
        stylesheet,
    )));
    min_content_width_with_cache(dom, &cache, node_id, available_width, image_sizes)
}

/// [`min_content_width`] resolving through a pass cache
/// (M3-86).
#[must_use]
pub(crate) fn min_content_width_with_cache(
    dom: &Dom,
    cache: &StyleResolver,
    node_id: NodeId,
    available_width: f32,
    image_sizes: &ImageSizes,
) -> f32 {
    intrinsic_width(dom, cache, node_id, available_width, true, image_sizes)
}

/// Content-based min-content width, ignoring a definite `width`
/// on the node itself (descendants keep theirs). This is the
/// flex automatic minimum size basis: a `width` used as the flex
/// base size must not stop the item shrinking below it down to
/// what its contents need.
#[must_use]
pub fn content_min_content_width(
    dom: &Dom,
    stylesheet: &Stylesheet,
    node_id: NodeId,
    available_width: f32,
    image_sizes: &ImageSizes,
) -> f32 {
    let cache = std::rc::Rc::new(std::cell::RefCell::new(crate::style::OwnedStyleCache::new(
        stylesheet,
    )));
    content_min_content_width_with_cache(dom, &cache, node_id, available_width, image_sizes)
}

/// [`content_min_content_width`] resolving through a pass
/// cache (M3-86).
#[must_use]
pub(crate) fn content_min_content_width_with_cache(
    dom: &Dom,
    cache: &StyleResolver,
    node_id: NodeId,
    available_width: f32,
    image_sizes: &ImageSizes,
) -> f32 {
    intrinsic_width_inner(
        dom,
        cache,
        node_id,
        available_width,
        true,
        true,
        image_sizes,
    )
}

fn intrinsic_width(
    dom: &Dom,
    cache: &StyleResolver,
    node_id: NodeId,
    available: f32,
    min_mode: bool,
    image_sizes: &ImageSizes,
) -> f32 {
    intrinsic_width_inner(dom, cache, node_id, available, min_mode, false, image_sizes)
}

fn intrinsic_width_inner(
    dom: &Dom,
    cache: &StyleResolver,
    node_id: NodeId,
    available: f32,
    min_mode: bool,
    ignore_specified_here: bool,
    image_sizes: &ImageSizes,
) -> f32 {
    let node = match dom.get_node(node_id) {
        Some(node) => node,
        None => return 0.0,
    };
    match node {
        Node::Text(text) => {
            let metrics = text_metrics_for_with_cache(dom, node_id, cache);
            let mode = white_space_mode_for(dom, node_id, cache);
            intrinsic_text_width(&text.content, mode, metrics, min_mode)
        }
        Node::Comment(_) => 0.0,
        Node::Document(doc) => doc
            .children
            .iter()
            .map(|&child| outer_intrinsic(dom, cache, child, available, min_mode, image_sizes))
            .fold(0.0, f32::max),
        Node::Element(_) => {
            let style = cached_style(dom, node_id, cache);
            if style.display == "none" {
                return 0.0;
            }
            if !ignore_specified_here {
                if let Some(specified) = specified_content_width(&style, available) {
                    return clamp_width(&style, available, specified);
                }
                // Replaced `<img>` without a CSS width: the
                // `width` attribute is its specified size,
                // else its natural width from the layout
                // context's image map (M3-52) — without it a
                // shrink-to-fit wrapper (float,
                // inline-block) would collapse to zero.
                if is_img_element(dom, node_id) {
                    let attr = dimension_attr(dom, node_id, "width");
                    let natural = image_sizes.get(&node_id).map(|&(w, _)| w as f32);
                    let width = attr.or(natural).unwrap_or(0.0);
                    return clamp_width(&style, available, width);
                }
                // Form controls are replaced boxes (M3-55):
                // intrinsic width is their natural control
                // width, not their (hidden) contents.
                if is_form_control(dom, node_id) {
                    if let Some((width, _)) =
                        control_content_size(dom, cache, node_id, &style, available, None)
                    {
                        return clamp_width(&style, available, width);
                    }
                }
            }
            let children = dom.get_children(node_id).unwrap_or_default();
            let content = match container_kind(&style) {
                ContainerKind::FlexRow => flex_intrinsic(
                    dom,
                    cache,
                    &children,
                    available,
                    min_mode,
                    true,
                    image_sizes,
                ),
                ContainerKind::FlexColumn => flex_intrinsic(
                    dom,
                    cache,
                    &children,
                    available,
                    min_mode,
                    false,
                    image_sizes,
                ),
                ContainerKind::Grid => grid_intrinsic(
                    dom,
                    cache,
                    &style,
                    &children,
                    available,
                    min_mode,
                    image_sizes,
                ),
                ContainerKind::BlockOrInline => {
                    block_intrinsic(dom, cache, &children, available, min_mode, image_sizes)
                }
            };
            clamp_width(&style, available, content)
        }
    }
}

/// The intrinsic formatting classification of an element's contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContainerKind {
    BlockOrInline,
    FlexRow,
    FlexColumn,
    Grid,
}

/// Classify an element's contents by display type. `inline-*`
/// containers classify by their inner formatting context.
#[must_use]
pub(crate) fn container_kind(style: &ResolvedStyle) -> ContainerKind {
    match style.display.as_str() {
        "flex" | "inline-flex" => {
            if style.flex_direction.starts_with("column") {
                ContainerKind::FlexColumn
            } else {
                ContainerKind::FlexRow
            }
        }
        "grid" | "inline-grid" => ContainerKind::Grid,
        _ => ContainerKind::BlockOrInline,
    }
}

/// Whether a child participates in inline formatting inside a block
/// container (text, or an inline-level element that is not floated
/// or out of flow — those are handled as block-level boxes).
#[must_use]
pub fn is_inline_level(dom: &Dom, stylesheet: &Stylesheet, node_id: NodeId) -> bool {
    let cache = std::rc::Rc::new(std::cell::RefCell::new(crate::style::OwnedStyleCache::new(
        stylesheet,
    )));
    is_inline_level_with_cache(dom, &cache, node_id)
}

/// [`is_inline_level`] resolving through a pass cache
/// (M3-86).
#[must_use]
pub(crate) fn is_inline_level_with_cache(
    dom: &Dom,
    cache: &StyleResolver,
    node_id: NodeId,
) -> bool {
    match dom.get_node(node_id) {
        Some(Node::Text(_)) => true,
        Some(Node::Element(_)) => {
            let style = cached_style(dom, node_id, cache);
            !style.is_out_of_flow()
                && !style.is_floated()
                && matches!(
                    style.display.as_str(),
                    "inline" | "inline-block" | "inline-flex" | "inline-grid"
                )
        }
        _ => false,
    }
}

/// Margin-box intrinsic width of a child: content measure plus its
/// own border/padding and non-auto margins.
fn outer_intrinsic(
    dom: &Dom,
    cache: &StyleResolver,
    node_id: NodeId,
    available: f32,
    min_mode: bool,
    image_sizes: &ImageSizes,
) -> f32 {
    let content = intrinsic_width(dom, cache, node_id, available, min_mode, image_sizes);
    let style = cached_style(dom, node_id, cache);
    let (border_padding, margins) = horizontal_extras(&style, available);
    content + border_padding + margins
}

fn block_intrinsic(
    dom: &Dom,
    cache: &StyleResolver,
    children: &[NodeId],
    available: f32,
    min_mode: bool,
    image_sizes: &ImageSizes,
) -> f32 {
    let mut result = 0.0_f32;
    let mut run_max = 0.0_f32;
    let mut run_min_peak = 0.0_f32;
    let mut in_run = false;

    let flush = |result: &mut f32, run_max: &mut f32, run_min_peak: &mut f32, in_run: &mut bool| {
        if *in_run {
            let run_value = if min_mode { *run_min_peak } else { *run_max };
            *result = result.max(run_value);
            *run_max = 0.0;
            *run_min_peak = 0.0;
            *in_run = false;
        }
    };

    for &child_id in children {
        let style = cached_style(dom, child_id, cache);
        if style.display == "none" {
            continue;
        }
        if style.is_out_of_flow() {
            flush(&mut result, &mut run_max, &mut run_min_peak, &mut in_run);
            continue;
        }
        if is_inline_level_with_cache(dom, cache, child_id) {
            in_run = true;
            run_max += outer_intrinsic(dom, cache, child_id, available, false, image_sizes);
            run_min_peak = run_min_peak.max(outer_intrinsic(
                dom,
                cache,
                child_id,
                available,
                true,
                image_sizes,
            ));
        } else {
            flush(&mut result, &mut run_max, &mut run_min_peak, &mut in_run);
            result = result.max(outer_intrinsic(
                dom,
                cache,
                child_id,
                available,
                min_mode,
                image_sizes,
            ));
        }
    }
    flush(&mut result, &mut run_max, &mut run_min_peak, &mut in_run);
    result
}

fn flex_intrinsic(
    dom: &Dom,
    cache: &StyleResolver,
    children: &[NodeId],
    available: f32,
    min_mode: bool,
    row: bool,
    image_sizes: &ImageSizes,
) -> f32 {
    let mut outers: Vec<f32> = Vec::new();
    for &child_id in children {
        let style = cached_style(dom, child_id, cache);
        if style.display == "none" || style.is_out_of_flow() {
            continue;
        }
        outers.push(flex_item_outer_intrinsic(
            dom,
            cache,
            child_id,
            available,
            min_mode,
            image_sizes,
        ));
    }
    if outers.is_empty() {
        return 0.0;
    }
    // Max-content of a row sums its items (wrapping rows size to
    // their container, which intrinsic measurement cannot know);
    // min-content and column directions take the widest item.
    if row && !min_mode {
        outers.iter().sum()
    } else {
        outers.iter().copied().fold(0.0, f32::max)
    }
}

/// Outer intrinsic width of a flex item, honouring a definite
/// `flex-basis`/`width` as its base size.
fn flex_item_outer_intrinsic(
    dom: &Dom,
    cache: &StyleResolver,
    node_id: NodeId,
    available: f32,
    min_mode: bool,
    image_sizes: &ImageSizes,
) -> f32 {
    let style = cached_style(dom, node_id, cache);
    let (border_padding, margins) = horizontal_extras(&style, available);
    let content = match &style.flex_basis {
        Some(basis) if !matches!(basis, Value::Keyword(kw) if kw == "auto" || kw == "content") => {
            resolve_length(basis, available)
        }
        _ => intrinsic_width(dom, cache, node_id, available, min_mode, image_sizes),
    };
    content + border_padding + margins
}

fn grid_intrinsic(
    dom: &Dom,
    cache: &StyleResolver,
    style: &ResolvedStyle,
    children: &[NodeId],
    available: f32,
    min_mode: bool,
    image_sizes: &ImageSizes,
) -> f32 {
    let items: Vec<f32> = children
        .iter()
        .filter(|&&child_id| {
            let child_style = cached_style(dom, child_id, cache);
            child_style.display != "none" && !child_style.is_out_of_flow()
        })
        .map(|&child_id| outer_intrinsic(dom, cache, child_id, available, min_mode, image_sizes))
        .collect();
    if items.is_empty() {
        return 0.0;
    }
    // With an explicit template, fixed tracks contribute their
    // sizes; flexible and auto tracks contribute the widest item
    // (an approximation of per-track content sizing, which the
    // grid formatter itself performs exactly during placement).
    let widest = items.iter().copied().fold(0.0, f32::max);
    match &style.grid_template_columns {
        Some(template) => {
            let parts = match template {
                Value::List(parts) => parts.clone(),
                single => vec![single.clone()],
            };
            if parts.is_empty() {
                return widest;
            }
            let mut total = 0.0;
            for part in &parts {
                match part {
                    Value::Length(px) => total += *px,
                    Value::Percentage(pct) => total += pct / 100.0 * available,
                    _ => total += widest,
                }
            }
            total
        }
        None => widest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_fmt::Value as CssValue;

    static NO_IMAGES: std::sync::OnceLock<ImageSizes> = std::sync::OnceLock::new();

    fn no_images() -> &'static ImageSizes {
        NO_IMAGES.get_or_init(ImageSizes::new)
    }

    fn text_dom(content: &str) -> (Dom, NodeId) {
        let mut dom = Dom::new();
        let text = dom.create_text(content);
        dom.append_child(dom.root, text).unwrap();
        (dom, text)
    }

    #[test]
    fn text_metrics_default_and_font_size() {
        let (dom, text) = text_dom("hello");
        let sheet = Stylesheet { rules: Vec::new() };
        let metrics = text_metrics_for(&dom, text, &sheet);
        assert_eq!(metrics.font_size, 16.0);
        // M3-57: char_width is the shaped space advance of
        // the resolved (default sans) font, not 0.5em.
        assert_eq!(
            metrics.char_width,
            crate::fonts::shaped_width_px(" ", crate::fonts::TextFont::default(), 16.0)
        );
        assert_eq!(metrics.line_height, 20.0);

        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let text = dom.create_text("hello");
        dom.append_child(div, text).unwrap();
        let sheet =
            spiral_fmt::parse_css("div { font-size: 20px; line-height: 1.5; }").expect("css parse");
        let metrics = text_metrics_for(&dom, text, &sheet);
        assert_eq!(metrics.font_size, 20.0);
        assert_eq!(
            metrics.char_width,
            crate::fonts::shaped_width_px(" ", crate::fonts::TextFont::default(), 20.0)
        );
        assert_eq!(metrics.line_height, 30.0);
    }

    #[test]
    fn intrinsic_text_widths_collapse_whitespace() {
        let (dom, text) = text_dom("  alpha   beta  gamma ");
        let sheet = Stylesheet { rules: Vec::new() };
        // M3-57: words measure by shaped advances in the
        // default sans face; collapsed runs add one shaped
        // space per internal gap (leading/trailing trim).
        let shaped = |word: &str| {
            crate::fonts::shaped_width_px(word, crate::fonts::TextFont::default(), 16.0)
        };
        let space = shaped(" ");
        let expected_max = shaped("alpha") + shaped("beta") + shaped("gamma") + 2.0 * space;
        let actual_max = max_content_width(&dom, &sheet, text, 800.0, no_images());
        assert!(
            (actual_max - expected_max).abs() < 1e-3,
            "max-content {actual_max} vs shaped {expected_max}"
        );
        let expected_min = ["alpha", "beta", "gamma"]
            .into_iter()
            .map(shaped)
            .fold(0.0f32, f32::max);
        let actual_min = min_content_width(&dom, &sheet, text, 800.0, no_images());
        assert!(
            (actual_min - expected_min).abs() < 1e-3,
            "min-content {actual_min} vs shaped {expected_min}"
        );
    }

    #[test]
    fn breaks_inside_unspaced_text_add_no_space() {
        let sheet = Stylesheet { rules: Vec::new() };
        let shaped = |word: &str| {
            crate::fonts::shaped_width_px(word, crate::fonts::TextFont::default(), 16.0)
        };
        let (dom, text) = text_dom("well-known");
        // Two unspaced segments measure as their shaped
        // sum with no added space (M3-57 advances).
        let actual = max_content_width(&dom, &sheet, text, 800.0, no_images());
        let expected = shaped("well-") + shaped("known");
        assert!(
            (actual - expected).abs() < 1e-3,
            "well-known max {actual} vs shaped {expected}"
        );
        let actual_min = min_content_width(&dom, &sheet, text, 800.0, no_images());
        let expected_min = shaped("well-").max(shaped("known"));
        assert!(
            (actual_min - expected_min).abs() < 1e-3,
            "well-known min {actual_min} vs shaped {expected_min}"
        );
        // CJK is outside the bundle subset: the two
        // characters measure as `.notdef` advances (the
        // recorded M3-69 fallback gap), not the old
        // double-column model.
        let (dom, text) = text_dom("\u{6f22}\u{5b57}");
        let actual = max_content_width(&dom, &sheet, text, 800.0, no_images());
        let expected = shaped("\u{6f22}\u{5b57}");
        assert!(
            (actual - expected).abs() < 1e-3,
            "CJK max {actual} vs shaped {expected}"
        );
    }

    #[test]
    fn specified_width_honours_box_sizing_and_clamps() {
        let mut style = ResolvedStyle {
            width: Some(CssValue::Length(100.0)),
            padding_left: CssValue::Length(10.0),
            padding_right: CssValue::Length(10.0),
            border_left_width: CssValue::Length(5.0),
            border_right_width: CssValue::Length(5.0),
            ..ResolvedStyle::default()
        };
        assert_eq!(specified_content_width(&style, 800.0), Some(100.0));
        style.box_sizing = "border-box".to_string();
        assert_eq!(specified_content_width(&style, 800.0), Some(70.0));
        // Under border-box the 90px max converts to a 60px
        // content limit (extras are 30px).
        style.max_width = Some(CssValue::Length(90.0));
        assert_eq!(clamp_width(&style, 800.0, 100.0), 60.0);
        style.box_sizing = "content-box".to_string();
        assert_eq!(clamp_width(&style, 800.0, 100.0), 90.0);
        style.min_width = Some(CssValue::Length(120.0));
        assert_eq!(clamp_width(&style, 800.0, 100.0), 120.0);
    }

    #[test]
    fn intrinsic_widths_follow_white_space_mode() {
        // Under `pre` (the UA default for the element),
        // intrinsic widths are the longest preserved hard
        // line, min and max alike; under `nowrap` both are
        // the full collapsed width.
        let mut dom = Dom::new();
        let pre = dom.create_element("pre");
        dom.append_child(dom.root, pre).unwrap();
        let text = dom.create_text("a  b\nc");
        dom.append_child(pre, text).unwrap();
        let sheet = Stylesheet { rules: Vec::new() };
        let metrics = text_metrics_for(&dom, text, &sheet);
        let widest = word_width("a  b", metrics);
        let actual_max = max_content_width(&dom, &sheet, text, 800.0, no_images());
        let actual_min = min_content_width(&dom, &sheet, text, 800.0, no_images());
        assert!(
            (actual_max - widest).abs() < 1e-3,
            "pre max-content {actual_max} vs preserved line {widest}"
        );
        assert!(
            (actual_min - widest).abs() < 1e-3,
            "pre min-content {actual_min} vs preserved line {widest}"
        );
        assert!(
            widest > word_width("a b", metrics),
            "preserved spaces measure wider"
        );

        let sheet = spiral_fmt::parse_css("div { white-space: nowrap; }").expect("css parse");
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let text = dom.create_text("aaaa bbbb");
        dom.append_child(div, text).unwrap();
        let metrics = text_metrics_for(&dom, text, &sheet);
        let full = word_width("aaaa", metrics) + word_width("bbbb", metrics) + metrics.char_width;
        let actual_min = min_content_width(&dom, &sheet, text, 800.0, no_images());
        assert!(
            (actual_min - full).abs() < 1e-3,
            "nowrap min-content {actual_min} vs full collapsed {full}"
        );
    }

    #[test]
    fn intrinsic_block_takes_widest_child_and_sums_inline_runs() {
        let mut dom = Dom::new();
        let container = dom.create_element("div");
        dom.append_child(dom.root, container).unwrap();
        let wide = dom.create_element("div");
        dom.append_child(container, wide).unwrap();
        let wide_text = dom.create_text("abcdefghij");
        dom.append_child(wide, wide_text).unwrap();
        let sheet = Stylesheet { rules: Vec::new() };
        // M3-57: widest child measures by shaped advances.
        let shaped = |word: &str| {
            crate::fonts::shaped_width_px(word, crate::fonts::TextFont::default(), 16.0)
        };
        let actual = max_content_width(&dom, &sheet, container, 800.0, no_images());
        assert!(
            (actual - shaped("abcdefghij")).abs() < 1e-3,
            "widest child {actual} vs shaped {}",
            shaped("abcdefghij")
        );

        // Two inline spans side by side sum in max-content.
        let mut dom = Dom::new();
        let paragraph = dom.create_element("p");
        dom.append_child(dom.root, paragraph).unwrap();
        for word in ["aaaa", "bbbb"] {
            let span = dom.create_element("span");
            dom.append_child(paragraph, span).unwrap();
            let text = dom.create_text(word);
            dom.append_child(span, text).unwrap();
        }
        let actual = max_content_width(&dom, &sheet, paragraph, 800.0, no_images());
        let expected = shaped("aaaa") + shaped("bbbb");
        assert!(
            (actual - expected).abs() < 1e-3,
            "inline sum {actual} vs shaped {expected}"
        );
        let actual_min = min_content_width(&dom, &sheet, paragraph, 800.0, no_images());
        let expected_min = shaped("aaaa").max(shaped("bbbb"));
        assert!(
            (actual_min - expected_min).abs() < 1e-3,
            "inline min {actual_min} vs shaped {expected_min}"
        );
    }
}
