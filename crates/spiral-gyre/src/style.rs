//! Style resolution and selector matching for the Gyre layout engine.

use spiral_dom::{Dom, NodeId};
use spiral_fmt::{
    AttributeCase, AttributeMatcher, Combinator, ComplexSelector, ComplexSelectorStep,
    CompoundSelector, Declaration, Rule, Specificity, Stylesheet, TypeSelector, Value,
};
use std::collections::HashMap;

/// Resolved CSS properties for a layout node.
#[derive(Debug, Clone)]
pub struct ResolvedStyle {
    pub display: String,
    pub width: Option<Value>,
    pub height: Option<Value>,
    pub min_width: Option<Value>,
    pub max_width: Option<Value>,
    pub min_height: Option<Value>,
    pub max_height: Option<Value>,
    pub box_sizing: String,
    pub margin_top: Value,
    pub margin_right: Value,
    pub margin_bottom: Value,
    pub margin_left: Value,
    pub padding_top: Value,
    pub padding_right: Value,
    pub padding_bottom: Value,
    pub padding_left: Value,
    pub border_top_width: Value,
    pub border_right_width: Value,
    pub border_bottom_width: Value,
    pub border_left_width: Value,
    /// `position` keyword (`static` unless specified).
    pub position: String,
    pub top: Option<Value>,
    pub right: Option<Value>,
    pub bottom: Option<Value>,
    pub left: Option<Value>,
    /// `float` keyword: `none`, `left`, or `right` (`inline-start` /
    /// `inline-end` are mapped under the left-to-right assumption).
    pub float: String,
    /// `clear` keyword: `none`, `left`, `right`, or `both`.
    pub clear: String,
    pub overflow_x: String,
    pub overflow_y: String,
    pub flex_direction: String,
    pub flex_wrap: String,
    pub justify_content: String,
    pub align_items: String,
    pub align_content: String,
    pub align_self: String,
    pub justify_self: String,
    pub justify_items: String,
    pub row_gap: Value,
    pub column_gap: Value,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Option<Value>,
    pub order: i32,
    pub grid_template_columns: Option<Value>,
    pub grid_template_rows: Option<Value>,
    pub grid_auto_columns: Option<Value>,
    pub grid_auto_rows: Option<Value>,
    pub grid_auto_flow: String,
    pub grid_column_start: Option<Value>,
    pub grid_column_end: Option<Value>,
    pub grid_row_start: Option<Value>,
    pub grid_row_end: Option<Value>,
    pub font_size: Option<Value>,
    pub line_height: Option<Value>,
    /// `text-align` keyword, empty when not specified on this element
    /// or inherited from an ancestor (see `resolve`).
    pub text_align: String,
    /// `vertical-align` keyword (`baseline` when unspecified);
    /// length/percentage offsets are not retained.
    pub vertical_align: String,
}

impl Default for ResolvedStyle {
    fn default() -> Self {
        Self {
            display: "block".to_string(),
            width: None,
            height: None,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            box_sizing: "content-box".to_string(),
            margin_top: Value::Length(0.0),
            margin_right: Value::Length(0.0),
            margin_bottom: Value::Length(0.0),
            margin_left: Value::Length(0.0),
            padding_top: Value::Length(0.0),
            padding_right: Value::Length(0.0),
            padding_bottom: Value::Length(0.0),
            padding_left: Value::Length(0.0),
            border_top_width: Value::Length(0.0),
            border_right_width: Value::Length(0.0),
            border_bottom_width: Value::Length(0.0),
            border_left_width: Value::Length(0.0),
            position: "static".to_string(),
            top: None,
            right: None,
            bottom: None,
            left: None,
            float: "none".to_string(),
            clear: "none".to_string(),
            overflow_x: "visible".to_string(),
            overflow_y: "visible".to_string(),
            flex_direction: "row".to_string(),
            flex_wrap: "nowrap".to_string(),
            justify_content: "normal".to_string(),
            align_items: "normal".to_string(),
            align_content: "normal".to_string(),
            align_self: "auto".to_string(),
            justify_self: "auto".to_string(),
            justify_items: "normal".to_string(),
            row_gap: Value::Length(0.0),
            column_gap: Value::Length(0.0),
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: None,
            order: 0,
            grid_template_columns: None,
            grid_template_rows: None,
            grid_auto_columns: None,
            grid_auto_rows: None,
            grid_auto_flow: "row".to_string(),
            grid_column_start: None,
            grid_column_end: None,
            grid_row_start: None,
            grid_row_end: None,
            font_size: None,
            line_height: None,
            text_align: String::new(),
            vertical_align: "baseline".to_string(),
        }
    }
}

impl ResolvedStyle {
    /// Whether this box establishes a block formatting context for its
    /// contents: parent/child margin collapsing is blocked through it
    /// and its auto height grows to contain its floats. Covers
    /// `overflow` other than `visible`, floated and out-of-flow boxes,
    /// `inline-block`/`flow-root`, and flex/grid containers.
    #[must_use]
    pub fn forms_block_formatting_context(&self) -> bool {
        self.overflow_x != "visible"
            || self.overflow_y != "visible"
            || self.float != "none"
            || self.position == "absolute"
            || self.position == "fixed"
            || matches!(
                self.display.as_str(),
                "inline-block"
                    | "flow-root"
                    | "flex"
                    | "inline-flex"
                    | "grid"
                    | "inline-grid"
                    | "table-cell"
                    | "table-caption"
            )
    }

    /// Whether this box is out of flow (`absolute` or `fixed`).
    #[must_use]
    pub fn is_out_of_flow(&self) -> bool {
        matches!(self.position.as_str(), "absolute" | "fixed")
    }

    /// Whether this box is floated (floats are ignored on
    /// out-of-flow boxes, per CSS 2.1 §9.7).
    #[must_use]
    pub fn is_floated(&self) -> bool {
        self.float != "none" && !self.is_out_of_flow()
    }

    /// Whether this box is positioned (a containing block candidate
    /// for absolutely positioned descendants).
    #[must_use]
    pub fn is_positioned(&self) -> bool {
        self.position != "static"
    }
}

/// A matched declaration in the CSS cascade.
struct MatchedDeclaration {
    value: Value,
    specificity: Specificity,
    important: bool,
    source_order: usize,
}

impl ResolvedStyle {
    /// Resolve style for a given DOM node against the stylesheet.
    pub fn resolve(dom: &Dom, node_id: NodeId, stylesheet: &Stylesheet) -> Self {
        let node = match dom.get_node(node_id) {
            Some(spiral_dom::Node::Element(el)) => el,
            _ => return ResolvedStyle::default(),
        };

        // Collect all matched qualified rules in the stylesheet
        let mut raw_decls: Vec<(Declaration, Specificity, usize)> = Vec::new();
        let mut source_order = 0;

        for rule in &stylesheet.rules {
            if let Rule::Qualified(q_rule) = rule {
                let mut matches = false;
                let mut best_specificity = Specificity::default();

                for selector in &q_rule.selector.alternatives {
                    if matches_selector(dom, node_id, selector) {
                        matches = true;
                        if selector.specificity > best_specificity {
                            best_specificity = selector.specificity;
                        }
                    }
                }

                if matches {
                    for decl in &q_rule.declarations {
                        raw_decls.push((decl.clone(), best_specificity, source_order));
                    }
                }
                source_order += 1;
            }
        }

        // Apply cascading rules to resolve final properties
        let mut cascade: HashMap<String, MatchedDeclaration> = HashMap::new();

        for (decl, specificity, order) in raw_decls {
            let name = decl.name.to_lowercase();
            let new_matched = MatchedDeclaration {
                value: decl.value,
                specificity,
                important: decl.important,
                source_order: order,
            };

            if let Some(existing) = cascade.get(&name) {
                if is_higher_priority(&new_matched, existing) {
                    cascade.insert(name, new_matched);
                }
            } else {
                cascade.insert(name, new_matched);
            }
        }

        // Shorthand expansion helpers
        let get_prop = |name: &str, cascade: &HashMap<String, MatchedDeclaration>| {
            cascade.get(name).map(|m| m.value.clone())
        };

        let mut style = ResolvedStyle::default();

        // 1. Resolve Display (including the two-keyword syntax,
        // e.g. `display: inline flex`).
        if let Some(val) = get_prop("display", &cascade) {
            if let Some(disp) = resolve_display_value(&val) {
                style.display = disp;
            }
        } else {
            // Default inline vs block depending on tag name
            let tag = node.tag.to_lowercase();
            if matches!(
                tag.as_str(),
                "div"
                    | "p"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "ul"
                    | "ol"
                    | "li"
                    | "section"
                    | "header"
                    | "footer"
                    | "nav"
                    | "article"
                    | "aside"
                    | "hr"
            ) {
                style.display = "block".to_string();
            } else {
                style.display = "inline".to_string();
            }
        }

        // 2. Resolve width and height
        style.width = get_prop("width", &cascade);
        style.height = get_prop("height", &cascade);

        // 3. Resolve Margins
        if let Some(val) = get_prop("margin", &cascade) {
            let (t, r, b, l) = expand_four_sides(&val);
            style.margin_top = t;
            style.margin_right = r;
            style.margin_bottom = b;
            style.margin_left = l;
        }
        if let Some(t) = get_prop("margin-top", &cascade) {
            style.margin_top = t;
        }
        if let Some(r) = get_prop("margin-right", &cascade) {
            style.margin_right = r;
        }
        if let Some(b) = get_prop("margin-bottom", &cascade) {
            style.margin_bottom = b;
        }
        if let Some(l) = get_prop("margin-left", &cascade) {
            style.margin_left = l;
        }

        // 4. Resolve Padding
        if let Some(val) = get_prop("padding", &cascade) {
            let (t, r, b, l) = expand_four_sides(&val);
            style.padding_top = t;
            style.padding_right = r;
            style.padding_bottom = b;
            style.padding_left = l;
        }
        if let Some(t) = get_prop("padding-top", &cascade) {
            style.padding_top = t;
        }
        if let Some(r) = get_prop("padding-right", &cascade) {
            style.padding_right = r;
        }
        if let Some(b) = get_prop("padding-bottom", &cascade) {
            style.padding_bottom = b;
        }
        if let Some(l) = get_prop("padding-left", &cascade) {
            style.padding_left = l;
        }

        // 5. Resolve Border Width
        if let Some(val) = get_prop("border", &cascade) {
            let width = extract_border_width(&val);
            style.border_top_width = width.clone();
            style.border_right_width = width.clone();
            style.border_bottom_width = width.clone();
            style.border_left_width = width;
        }
        if let Some(val) = get_prop("border-width", &cascade) {
            let (t, r, b, l) = expand_four_sides(&val);
            style.border_top_width = t;
            style.border_right_width = r;
            style.border_bottom_width = b;
            style.border_left_width = l;
        }
        if let Some(t) = get_prop("border-top-width", &cascade) {
            style.border_top_width = t;
        }
        if let Some(r) = get_prop("border-right-width", &cascade) {
            style.border_right_width = r;
        }
        if let Some(b) = get_prop("border-bottom-width", &cascade) {
            style.border_bottom_width = b;
        }
        if let Some(l) = get_prop("border-left-width", &cascade) {
            style.border_left_width = l;
        }

        // 6. Sizing constraints and box sizing.
        style.min_width = get_prop("min-width", &cascade);
        style.max_width = get_prop("max-width", &cascade);
        style.min_height = get_prop("min-height", &cascade);
        style.max_height = get_prop("max-height", &cascade);
        if let Some(kw) = keyword_prop("box-sizing", &cascade) {
            style.box_sizing = kw;
        }

        // 7. Positioning, floats, clearance, and overflow.
        if let Some(kw) = keyword_prop("position", &cascade) {
            style.position = kw;
        }
        style.top = get_prop("top", &cascade);
        style.right = get_prop("right", &cascade);
        style.bottom = get_prop("bottom", &cascade);
        style.left = get_prop("left", &cascade);
        if let Some(kw) = keyword_prop("float", &cascade) {
            style.float = map_float_keyword(&kw);
        }
        if let Some(kw) = keyword_prop("clear", &cascade) {
            style.clear = kw;
        }
        if let Some(val) = get_prop("overflow", &cascade) {
            let kws = keyword_words(&val);
            if let Some(first) = kws.first() {
                style.overflow_x = first.clone();
            }
            style.overflow_y = kws
                .get(1)
                .cloned()
                .unwrap_or_else(|| style.overflow_x.clone());
        }
        if let Some(kw) = keyword_prop("overflow-x", &cascade) {
            style.overflow_x = kw;
        }
        if let Some(kw) = keyword_prop("overflow-y", &cascade) {
            style.overflow_y = kw;
        }

        // 8. Flex container and item properties.
        if let Some(kw) = keyword_prop("flex-direction", &cascade) {
            style.flex_direction = kw;
        }
        if let Some(kw) = keyword_prop("flex-wrap", &cascade) {
            style.flex_wrap = kw;
        }
        if let Some(val) = get_prop("flex-flow", &cascade) {
            for word in keyword_words(&val) {
                match word.as_str() {
                    "row" | "row-reverse" | "column" | "column-reverse" => {
                        style.flex_direction = word;
                    }
                    "nowrap" | "wrap" | "wrap-reverse" => {
                        style.flex_wrap = word;
                    }
                    _ => {}
                }
            }
        }
        if let Some(kw) = keyword_prop("justify-content", &cascade) {
            style.justify_content = kw;
        }
        if let Some(kw) = keyword_prop("align-items", &cascade) {
            style.align_items = kw;
        }
        if let Some(kw) = keyword_prop("align-content", &cascade) {
            style.align_content = kw;
        }
        if let Some(kw) = keyword_prop("align-self", &cascade) {
            style.align_self = kw;
        }
        if let Some(kw) = keyword_prop("justify-self", &cascade) {
            style.justify_self = kw;
        }
        if let Some(kw) = keyword_prop("justify-items", &cascade) {
            style.justify_items = kw;
        }
        if let Some(val) = get_prop("flex", &cascade) {
            apply_flex_shorthand(&val, &mut style);
        }
        if let Some(num) = number_prop("flex-grow", &cascade) {
            style.flex_grow = num.max(0.0);
        }
        if let Some(num) = number_prop("flex-shrink", &cascade) {
            style.flex_shrink = num.max(0.0);
        }
        if let Some(basis) = get_prop("flex-basis", &cascade) {
            style.flex_basis = Some(basis);
        }
        if let Some(num) = number_prop("order", &cascade) {
            style.order = num as i32;
        }

        // 9. Gaps (`gap` shorthand, then longhands and legacy aliases).
        if let Some(val) = get_prop("gap", &cascade).or_else(|| get_prop("grid-gap", &cascade)) {
            let parts = value_parts(&val);
            if let Some(first) = parts.first() {
                style.row_gap = first.clone();
                style.column_gap = parts.get(1).cloned().unwrap_or_else(|| first.clone());
            }
        }
        if let Some(v) =
            get_prop("row-gap", &cascade).or_else(|| get_prop("grid-row-gap", &cascade))
        {
            style.row_gap = v;
        }
        if let Some(v) =
            get_prop("column-gap", &cascade).or_else(|| get_prop("grid-column-gap", &cascade))
        {
            style.column_gap = v;
        }

        // 10. Grid container templates and auto placement.
        style.grid_template_columns = get_prop("grid-template-columns", &cascade);
        style.grid_template_rows = get_prop("grid-template-rows", &cascade);
        style.grid_auto_columns = get_prop("grid-auto-columns", &cascade);
        style.grid_auto_rows = get_prop("grid-auto-rows", &cascade);
        if let Some(val) = get_prop("grid-auto-flow", &cascade) {
            let words = keyword_words(&val);
            if !words.is_empty() {
                style.grid_auto_flow = words.join(" ");
            }
        }

        // 11. Grid item placement (shorthands first, longhands win).
        if let Some(val) = get_prop("grid-column", &cascade) {
            let (start, end) = parse_line_shorthand(&val);
            style.grid_column_start = start;
            style.grid_column_end = end;
        }
        if let Some(val) = get_prop("grid-row", &cascade) {
            let (start, end) = parse_line_shorthand(&val);
            style.grid_row_start = start;
            style.grid_row_end = end;
        }
        if let Some(val) = get_prop("grid-area", &cascade) {
            let parts = split_on_slash(&value_parts(&val));
            if !parts.is_empty() {
                style.grid_row_start = parts.first().cloned();
                style.grid_column_start = parts.get(1).cloned().or_else(|| parts.first().cloned());
                style.grid_row_end = parts.get(2).cloned().or_else(|| parts.first().cloned());
                style.grid_column_end = parts
                    .get(3)
                    .cloned()
                    .or_else(|| parts.get(1).cloned())
                    .or_else(|| parts.first().cloned());
            }
        }
        if let Some(v) = get_prop("grid-column-start", &cascade) {
            style.grid_column_start = Some(v);
        }
        if let Some(v) = get_prop("grid-column-end", &cascade) {
            style.grid_column_end = Some(v);
        }
        if let Some(v) = get_prop("grid-row-start", &cascade) {
            style.grid_row_start = Some(v);
        }
        if let Some(v) = get_prop("grid-row-end", &cascade) {
            style.grid_row_end = Some(v);
        }

        // 12. Text properties. `text-align` inherits; the recursion
        // terminates at the document root, whose children resolve
        // against a parentless default.
        style.font_size = get_prop("font-size", &cascade);
        style.line_height = get_prop("line-height", &cascade);
        if let Some(kw) = keyword_prop("text-align", &cascade) {
            style.text_align = kw;
        } else if let Some(parent_id) = dom.get_parent(node_id) {
            let parent_style = ResolvedStyle::resolve(dom, parent_id, stylesheet);
            style.text_align = parent_style.text_align;
        }
        if let Some(kw) = keyword_prop("vertical-align", &cascade) {
            style.vertical_align = kw;
        }

        style
    }
}

/// Helper to sort matched declarations in cascade priority order.
fn is_higher_priority(new_decl: &MatchedDeclaration, existing: &MatchedDeclaration) -> bool {
    if new_decl.important != existing.important {
        return new_decl.important; // important overrides non-important
    }
    if new_decl.specificity != existing.specificity {
        return new_decl.specificity > existing.specificity;
    }
    new_decl.source_order >= existing.source_order
}

/// Helper to expand 1, 2, 3, or 4 sides of shorthand values.
fn expand_four_sides(val: &Value) -> (Value, Value, Value, Value) {
    match val {
        Value::List(list) if !list.is_empty() => match list.len() {
            1 => (
                list[0].clone(),
                list[0].clone(),
                list[0].clone(),
                list[0].clone(),
            ),
            2 => (
                list[0].clone(),
                list[1].clone(),
                list[0].clone(),
                list[1].clone(),
            ),
            3 => (
                list[0].clone(),
                list[1].clone(),
                list[2].clone(),
                list[1].clone(),
            ),
            _ => (
                list[0].clone(),
                list[1].clone(),
                list[2].clone(),
                list[3].clone(),
            ),
        },
        single => (
            single.clone(),
            single.clone(),
            single.clone(),
            single.clone(),
        ),
    }
}

/// Helper to extract border-width from `border: 1px solid black` shorthands.
fn extract_border_width(val: &Value) -> Value {
    match val {
        Value::List(list) => {
            for item in list {
                if matches!(item, Value::Length(_) | Value::Number(_)) {
                    return item.clone();
                }
            }
            Value::Length(0.0)
        }
        single @ (Value::Length(_) | Value::Number(_)) => single.clone(),
        _ => Value::Length(0.0),
    }
}

/// Split a value into its top-level parts (list members, or the
/// value itself as a single part).
fn value_parts(val: &Value) -> Vec<Value> {
    match val {
        Value::List(parts) => parts.clone(),
        single => vec![single.clone()],
    }
}

/// Lower-cased keyword texts of a value's parts, dropping
/// non-keyword parts.
fn keyword_words(val: &Value) -> Vec<String> {
    value_parts(val)
        .iter()
        .filter_map(|part| match part {
            Value::Keyword(kw) => Some(kw.to_lowercase()),
            _ => None,
        })
        .collect()
}

/// The keyword named by property `name` in the cascade (first
/// keyword of a list value), lower-cased.
fn keyword_prop(name: &str, cascade: &HashMap<String, MatchedDeclaration>) -> Option<String> {
    let val = cascade.get(name)?.value.clone();
    keyword_words(&val).into_iter().next()
}

/// The numeric value of property `name` in the cascade, if numeric.
fn number_prop(name: &str, cascade: &HashMap<String, MatchedDeclaration>) -> Option<f32> {
    match &cascade.get(name)?.value {
        Value::Number(n) => Some(*n),
        Value::Length(n) => Some(*n),
        _ => None,
    }
}

/// Map `float` keywords under the left-to-right assumption:
/// `inline-start` is `left`, `inline-end` is `right`.
fn map_float_keyword(kw: &str) -> String {
    match kw {
        "inline-start" => "left".to_string(),
        "inline-end" => "right".to_string(),
        other => other.to_string(),
    }
}

/// Resolve a `display` value, including the two-keyword syntax
/// (`inline flex`, `block flow-root`, …) from CSS Display 3.
fn resolve_display_value(val: &Value) -> Option<String> {
    let words = keyword_words(val);
    match words.len() {
        0 => None,
        1 => Some(words[0].clone()),
        _ => {
            let outer = words[0].as_str();
            let inner = words[1].as_str();
            match inner {
                "flow-root" => Some("flow-root".to_string()),
                "flex" | "grid" | "table" => {
                    if outer == "inline" {
                        Some(format!("inline-{inner}"))
                    } else {
                        Some(inner.to_string())
                    }
                }
                _ => Some(outer.to_string()),
            }
        }
    }
}

/// Apply the `flex` shorthand: `none`, `auto`, a grow factor, a
/// basis, or `<grow> <shrink>? <basis>?` in any order the parser
/// hands us (numbers are grow then shrink; the remaining part is
/// the basis).
fn apply_flex_shorthand(val: &Value, style: &mut ResolvedStyle) {
    let parts = value_parts(val);
    if parts.len() == 1 {
        match &parts[0] {
            Value::Keyword(kw) if kw.eq_ignore_ascii_case("none") => {
                style.flex_grow = 0.0;
                style.flex_shrink = 0.0;
                style.flex_basis = Some(Value::Keyword("auto".to_string()));
                return;
            }
            Value::Keyword(kw) if kw.eq_ignore_ascii_case("auto") => {
                style.flex_grow = 1.0;
                style.flex_shrink = 1.0;
                style.flex_basis = Some(Value::Keyword("auto".to_string()));
                return;
            }
            Value::Number(n) => {
                style.flex_grow = n.max(0.0);
                style.flex_shrink = 1.0;
                style.flex_basis = Some(Value::Percentage(0.0));
                return;
            }
            other => {
                style.flex_grow = 1.0;
                style.flex_shrink = 1.0;
                style.flex_basis = Some(other.clone());
                return;
            }
        }
    }
    let mut numbers = parts.iter().filter_map(|part| match part {
        Value::Number(n) => Some(*n),
        _ => None,
    });
    if let Some(grow) = numbers.next() {
        style.flex_grow = grow.max(0.0);
    }
    if let Some(shrink) = numbers.next() {
        style.flex_shrink = shrink.max(0.0);
    }
    if let Some(basis) = parts.iter().find(|part| !matches!(part, Value::Number(_))) {
        style.flex_basis = Some(basis.clone());
    } else {
        // `flex: <grow> <shrink>` with no basis component means
        // a 0% basis per the shorthand grammar.
        style.flex_basis = Some(Value::Percentage(0.0));
    }
}

/// Split value parts on a `/` separator keyword (the grid
/// shorthand separator). The CSS parser currently rejects `/` in
/// values, so this serves programmatically built values; the
/// longhand properties are the reachable path from parsed CSS.
fn split_on_slash(parts: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for part in parts {
        match part {
            Value::Keyword(kw) if kw == "/" => out.push(Value::Keyword("/".to_string())),
            Value::String(s) if s == "/" => out.push(Value::Keyword("/".to_string())),
            _ => out.push(part.clone()),
        }
    }
    // Collapse `a / b` triples into a marker-free part list split
    // by position is handled by callers via index; here we simply
    // drop the markers, preserving order of the line values.
    out.into_iter()
        .filter(|part| !matches!(part, Value::Keyword(kw) if kw == "/"))
        .collect()
}

/// Parse a `grid-column` / `grid-row` shorthand value into its
/// start and end line values.
fn parse_line_shorthand(val: &Value) -> (Option<Value>, Option<Value>) {
    let parts = split_on_slash(&value_parts(val));
    match parts.len() {
        0 => (None, None),
        1 => (parts.into_iter().next(), None),
        _ => {
            let mut iter = parts.into_iter();
            let start = iter.next();
            let end = iter.next();
            (start, end)
        }
    }
}

/// Match a `ComplexSelector` against a DOM element node.
pub fn matches_selector(dom: &Dom, node_id: NodeId, selector: &ComplexSelector) -> bool {
    if selector.steps.is_empty() {
        return false;
    }
    matches_selector_steps(dom, node_id, &selector.steps, selector.steps.len() - 1)
}

fn matches_selector_steps(
    dom: &Dom,
    node_id: NodeId,
    steps: &[ComplexSelectorStep],
    idx: usize,
) -> bool {
    if !matches_compound(dom, node_id, &steps[idx].compound) {
        return false;
    }

    if idx == 0 {
        return true;
    }

    let combinator = steps[idx - 1].combinator.unwrap_or(Combinator::Descendant);
    match combinator {
        Combinator::Child => {
            if let Some(parent_id) = dom.get_parent(node_id) {
                matches_selector_steps(dom, parent_id, steps, idx - 1)
            } else {
                false
            }
        }
        Combinator::Descendant => {
            let mut curr = dom.get_parent(node_id);
            while let Some(ancestor_id) = curr {
                if matches_selector_steps(dom, ancestor_id, steps, idx - 1) {
                    return true;
                }
                curr = dom.get_parent(ancestor_id);
            }
            false
        }
        Combinator::NextSibling => {
            if let Some(sibling_id) = get_previous_sibling_element(dom, node_id) {
                matches_selector_steps(dom, sibling_id, steps, idx - 1)
            } else {
                false
            }
        }
        Combinator::SubsequentSibling => {
            let siblings = get_all_previous_sibling_elements(dom, node_id);
            for sibling_id in siblings {
                if matches_selector_steps(dom, sibling_id, steps, idx - 1) {
                    return true;
                }
            }
            false
        }
    }
}

/// Match a `CompoundSelector` against a DOM node.
fn matches_compound(dom: &Dom, node_id: NodeId, compound: &CompoundSelector) -> bool {
    let el = match dom.get_node(node_id) {
        Some(spiral_dom::Node::Element(el)) => el,
        _ => return false,
    };

    // 1. Match type selector (tag name)
    if let Some(type_sel) = &compound.type_selector {
        match type_sel {
            TypeSelector::Universal => {}
            TypeSelector::Element(tag) => {
                if el.tag.to_lowercase() != tag.to_lowercase() {
                    return false;
                }
            }
        }
    }

    // 2. Match ID selectors
    if !compound.ids.is_empty() {
        let id_attr = el
            .attributes
            .iter()
            .find(|(k, _)| k == "id")
            .map(|(_, v)| v);
        for id in &compound.ids {
            if id_attr.map(|s| s.as_str()) != Some(id.as_str()) {
                return false;
            }
        }
    }

    // 3. Match class selectors
    if !compound.classes.is_empty() {
        let class_attr = el
            .attributes
            .iter()
            .find(|(k, _)| k == "class")
            .map(|(_, v)| v);
        let classes: Vec<&str> = match class_attr {
            Some(c) => c.split_whitespace().collect(),
            None => return false,
        };
        for cls in &compound.classes {
            if !classes.contains(&cls.as_str()) {
                return false;
            }
        }
    }

    // 4. Match attribute selectors
    for attr_sel in &compound.attributes {
        let attr_val = el
            .attributes
            .iter()
            .find(|(k, _)| k == &attr_sel.name)
            .map(|(_, v)| v);
        match attr_val {
            Some(val) => {
                if !match_attribute_value(val, &attr_sel.matcher, attr_sel.case) {
                    return false;
                }
            }
            None => return false,
        }
    }

    true
}

fn match_attribute_value(val: &str, matcher: &AttributeMatcher, case: AttributeCase) -> bool {
    let match_val = |v: &str, expected: &str| {
        if case == AttributeCase::Insensitive {
            v.to_lowercase() == expected.to_lowercase()
        } else {
            v == expected
        }
    };

    match matcher {
        AttributeMatcher::Present => true,
        AttributeMatcher::Exact(expected) => match_val(val, expected),
        AttributeMatcher::Includes(expected) => {
            let parts = val.split_whitespace();
            for part in parts {
                if match_val(part, expected) {
                    return true;
                }
            }
            false
        }
        AttributeMatcher::DashMatch(expected) => {
            match_val(val, expected)
                || (val.starts_with(expected) && val.as_bytes().get(expected.len()) == Some(&b'-'))
        }
        AttributeMatcher::Prefix(expected) => {
            if case == AttributeCase::Insensitive {
                val.to_lowercase().starts_with(&expected.to_lowercase())
            } else {
                val.starts_with(expected)
            }
        }
        AttributeMatcher::Suffix(expected) => {
            if case == AttributeCase::Insensitive {
                val.to_lowercase().ends_with(&expected.to_lowercase())
            } else {
                val.ends_with(expected)
            }
        }
        AttributeMatcher::Substring(expected) => {
            if case == AttributeCase::Insensitive {
                val.to_lowercase().contains(&expected.to_lowercase())
            } else {
                val.contains(expected)
            }
        }
    }
}

fn get_previous_sibling_element(dom: &Dom, node_id: NodeId) -> Option<NodeId> {
    let parent_id = dom.get_parent(node_id)?;
    let children = dom.get_children(parent_id)?;
    let pos = children.iter().position(|&id| id == node_id)?;

    for &sibling_id in children[..pos].iter().rev() {
        if let Some(spiral_dom::Node::Element(_)) = dom.get_node(sibling_id) {
            return Some(sibling_id);
        }
    }
    None
}

fn get_all_previous_sibling_elements(dom: &Dom, node_id: NodeId) -> Vec<NodeId> {
    let mut siblings = Vec::new();
    let mut curr = get_previous_sibling_element(dom, node_id);
    while let Some(sibling_id) = curr {
        siblings.push(sibling_id);
        curr = get_previous_sibling_element(dom, sibling_id);
    }
    siblings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styled(css: &str) -> (Dom, NodeId, ResolvedStyle) {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let sheet = spiral_fmt::parse_css(css).expect("css parse");
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        (dom, div, style)
    }

    #[test]
    fn flex_shorthand_and_longhands_resolve() {
        let (_, _, style) = styled("div { display: flex; flex: 2 0 100px; order: 3; }");
        assert_eq!(style.display, "flex");
        assert_eq!(style.flex_grow, 2.0);
        assert_eq!(style.flex_shrink, 0.0);
        assert_eq!(style.flex_basis, Some(Value::Length(100.0)));
        assert_eq!(style.order, 3);

        let (_, _, style) = styled("div { flex: 1; }");
        assert_eq!(style.flex_grow, 1.0);
        assert_eq!(style.flex_shrink, 1.0);
        assert_eq!(style.flex_basis, Some(Value::Percentage(0.0)));

        let (_, _, style) = styled("div { flex: none; }");
        assert_eq!(style.flex_grow, 0.0);
        assert_eq!(style.flex_shrink, 0.0);
        assert_eq!(style.flex_basis, Some(Value::Keyword("auto".to_string())));

        let (_, _, style) = styled("div { flex-flow: column wrap; gap: 4px 8px; }");
        assert_eq!(style.flex_direction, "column");
        assert_eq!(style.flex_wrap, "wrap");
        assert_eq!(style.row_gap, Value::Length(4.0));
        assert_eq!(style.column_gap, Value::Length(8.0));
    }

    #[test]
    fn positioning_float_and_grid_properties_resolve() {
        let (_, _, style) = styled(
            "div { position: absolute; top: 5px; float: inline-start; overflow: hidden; \
             grid-template-columns: 100px 1fr; grid-column-start: 2; grid-row-end: span 2; \
             text-align: center; }",
        );
        assert_eq!(style.position, "absolute");
        assert_eq!(style.top, Some(Value::Length(5.0)));
        assert!(style.is_out_of_flow());
        assert!(style.is_positioned());
        // Floats do not apply to absolutely positioned boxes.
        assert!(!style.is_floated());
        assert!(style.forms_block_formatting_context());
        assert_eq!(
            style.grid_template_columns,
            Some(Value::List(vec![
                Value::Length(100.0),
                Value::Keyword("1fr".to_string())
            ]))
        );
        assert_eq!(style.grid_column_start, Some(Value::Number(2.0)));
        assert_eq!(
            style.grid_row_end,
            Some(Value::List(vec![
                Value::Keyword("span".to_string()),
                Value::Number(2.0)
            ]))
        );
        assert_eq!(style.text_align, "center");
    }

    #[test]
    fn text_align_inherits_from_parent() {
        let mut dom = Dom::new();
        let parent = dom.create_element("div");
        dom.append_child(dom.root, parent).unwrap();
        let child = dom.create_element("p");
        dom.append_child(parent, child).unwrap();
        let sheet = spiral_fmt::parse_css("div { text-align: right; }").expect("css parse");
        let style = ResolvedStyle::resolve(&dom, child, &sheet);
        assert_eq!(style.text_align, "right");
    }

    #[test]
    fn two_keyword_display_resolves() {
        let (_, _, style) = styled("div { display: inline flex; }");
        assert_eq!(style.display, "inline-flex");
        let (_, _, style) = styled("div { display: block flow-root; }");
        assert_eq!(style.display, "flow-root");
        assert!(style.forms_block_formatting_context());
    }
}
