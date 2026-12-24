//! Style resolution and selector matching for the Gyre layout engine.
//!
//! This module owns the CSS cascade and computed values for
//! layout. The implemented subset (CSS Cascade 5, CSS
//! Variables 1, CSS Values 4 math) is:
//!
//! - **Origins and importance**, weakest to strongest:
//!   UA normal, user normal, author normal (including the
//!   inline `style` attribute, which outranks selector
//!   rules inside its tranche), author `!important`, user
//!   `!important`, UA `!important`. Specificity then
//!   source order break ties inside a tranche.
//! - **Cascade layers** (`@layer`, including statement
//!   form, dotted/nested and anonymous layers): layer
//!   order outranks specificity, unlayered styles win
//!   over layered ones for normal declarations, and the
//!   whole layer order reverses for `!important`.
//! - **CSS-wide keywords**: `inherit`, `initial`,
//!   `unset`, `revert` (previous origin tranche) and
//!   `revert-layer` (previous layer in the same origin,
//!   else previous tranche).
//! - **Inheritance** for the inherited properties layout
//!   consumes (`font-size`, `line-height`, `text-align`)
//!   plus all custom properties. Percentage `font-size`
//!   and `line-height` compute to absolute lengths at the
//!   element that declares them, as the spec requires;
//!   a unitless `line-height` inherits as a number.
//! - **Custom properties and `var()`**: substitution at
//!   computed-value time on the element whose declaration
//!   wins, fallbacks, and guaranteed-invalid handling for
//!   undefined and cyclic references (a cyclic reference
//!   uses its fallback at the use site, but a custom
//!   property that is itself part of a dependency cycle
//!   is guaranteed-invalid).
//! - **`calc()` / `min()` / `max()` / `clamp()`** folding
//!   for homogeneous values (all lengths, all
//!   percentages, or all numbers), with `*` / `/` typing.
//!   Mixed length-percentage sums and units the parser
//!   does not reduce to px (for example `vw`) cannot fold
//!   without a containing block or viewport, which style
//!   resolution does not have; they are invalid at
//!   computed-value time and behave as `unset`.
//! - **Colours and opacity for painting** (M2-14):
//!   `color` (inherited), `background-color`, per-side
//!   `border-*-color` (also via the `border-color` and
//!   `border` shorthands), and `opacity`. The
//!   `background` shorthand and the `border-<side>`
//!   shorthands are not expanded.
//! - **Vendor prefixes, minimal**: a prefixed property
//!   name whose remainder is a property this engine
//!   knows (`-webkit-flex-direction`, `-moz-box-sizing`,
//!   …) aliases the unprefixed property in the same
//!   cascade slot; `display: -webkit-flex` /
//!   `-webkit-inline-flex` / `-webkit-box` alias
//!   `flex` / `inline-flex` / `flex`, and
//!   `position: -webkit-sticky` aliases `sticky`.
//!   Everything else prefixed is ignored.
//!
//! Conditional at-rules other than `@layer` (`@media`,
//! `@supports`, …) are not evaluated: style resolution
//! has no media or supports context, so their contents
//! never apply. Pseudo-classes are structural only
//! (`:root`, `:first-child`, `:last-child`,
//! `:only-child`, the `nth-*` family, `:empty`);
//! dynamic and unsupported pseudo-classes never match
//! statically, and pseudo-elements never match a real
//! element (Gyre generates no pseudo boxes).

use spiral_core::Color;
use spiral_dom::{Dom, NodeId};
use spiral_fmt::{
    AttributeCase, AttributeMatcher, Combinator, ComplexSelector, ComplexSelectorStep,
    CompoundSelector, Declaration, Rule, Specificity, Stylesheet, TypeSelector, Value,
};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// One side of a box, for per-side border colour
/// lookups (M2-14 paint glue).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderSide {
    /// Top border.
    Top,
    /// Right border.
    Right,
    /// Bottom border.
    Bottom,
    /// Left border.
    Left,
}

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
    /// `font-family` value (M3-57): inherited, `None`
    /// initial resolves to the default sans-serif face.
    pub font_family: Option<Value>,
    /// `font-weight` value (M3-57): inherited, `None`
    /// initial is the regular face.
    pub font_weight: Option<Value>,
    /// `font-style` value (M3-57): inherited, `None`
    /// initial is the upright face.
    pub font_style: Option<Value>,
    pub line_height: Option<Value>,
    /// `text-align` keyword, empty when not specified on this element
    /// or inherited from an ancestor (see `resolve`).
    pub text_align: String,
    /// `vertical-align` keyword (`baseline` when unspecified);
    /// length/percentage offsets are not retained.
    pub vertical_align: String,
    /// `color` value. Inherited; `None` is the initial
    /// value, which painting renders as black.
    pub color: Option<Value>,
    /// `background-color` value. Not inherited; `None`
    /// initial is transparent.
    pub background_color: Option<Value>,
    /// `background-image` URL reference, extracted from a
    /// quoted `url("…")` in the longhand or the `background`
    /// shorthand (M3-52). Not inherited. Unquoted `url(…)`
    /// references fail in the CSS parser and never reach
    /// here (recorded subset, M3-13).
    pub background_image: Option<String>,
    /// `border-top-color` value. Not inherited; `None`
    /// initial is `currentColor`.
    pub border_top_color: Option<Value>,
    /// `border-right-color` value. Not inherited; `None`
    /// initial is `currentColor`.
    pub border_right_color: Option<Value>,
    /// `border-bottom-color` value. Not inherited; `None`
    /// initial is `currentColor`.
    pub border_bottom_color: Option<Value>,
    /// `border-left-color` value. Not inherited; `None`
    /// initial is `currentColor`.
    pub border_left_color: Option<Value>,
    /// `opacity` (not inherited; 1.0 is fully opaque).
    pub opacity: f32,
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
            font_family: None,
            font_weight: None,
            font_style: None,
            line_height: None,
            text_align: String::new(),
            vertical_align: "baseline".to_string(),
            color: None,
            background_color: None,
            background_image: None,
            border_top_color: None,
            border_right_color: None,
            border_bottom_color: None,
            border_left_color: None,
            opacity: 1.0,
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

    /// Border colour value for one side, cloned.
    /// `None` when the side uses its initial value
    /// (`currentColor`); painting substitutes the
    /// element's text colour in that case.
    #[must_use]
    pub fn border_color(&self, side: BorderSide) -> Option<Value> {
        match side {
            BorderSide::Top => self.border_top_color.clone(),
            BorderSide::Right => self.border_right_color.clone(),
            BorderSide::Bottom => self.border_bottom_color.clone(),
            BorderSide::Left => self.border_left_color.clone(),
        }
    }

    /// Font size in pixels: the computed `font-size`
    /// when it is a length/number, else the 16px
    /// initial size. Percentage font sizes were
    /// computed to absolute lengths against the parent
    /// during resolution, so they arrive here as
    /// lengths.
    #[must_use]
    pub fn font_size_px(&self) -> f32 {
        font_size_px(self.font_size.as_ref())
    }

    /// Resolved bundled font for text under this style
    /// (M3-57): family, weight and style folded from the
    /// cascaded values (already inherited during
    /// resolution) onto the default sans-serif face.
    #[must_use]
    pub fn text_font(&self) -> crate::fonts::TextFont {
        crate::fonts::TextFont::from_values(
            self.font_family.as_ref(),
            self.font_weight.as_ref(),
            self.font_style.as_ref(),
        )
    }

    /// Resolve style for a given DOM node against a single author
    /// stylesheet, with Spiral's built-in user-agent stylesheet
    /// beneath it (and the element's inline `style` attribute in
    /// the author origin). This is the entry point layout uses.
    #[must_use]
    pub fn resolve(dom: &Dom, node_id: NodeId, stylesheet: &Stylesheet) -> Self {
        let sheets = CascadeStylesheets {
            user_agent: Some(builtin_user_agent_stylesheet()),
            user: None,
            author: stylesheet,
        };
        Self::resolve_with_stylesheets(dom, node_id, &sheets)
    }

    /// Resolve style against explicit UA, user and author
    /// stylesheets, in cascade-origin order. Unlike
    /// [`Self::resolve`], no built-in UA stylesheet is added:
    /// pass `user_agent: None` for a genuinely empty UA origin.
    /// The inline `style` attribute always participates as
    /// author origin.
    #[must_use]
    pub fn resolve_with_stylesheets(
        dom: &Dom,
        node_id: NodeId,
        sheets: &CascadeStylesheets<'_>,
    ) -> Self {
        compute_style(dom, node_id, sheets).style
    }
}

/// The stylesheets participating in the cascade for one
/// resolution: user-agent, user and author origins, weakest
/// first. Lifetimes tie the sheets to the caller's storage.
#[derive(Debug, Clone, Copy)]
pub struct CascadeStylesheets<'a> {
    /// User-agent origin stylesheet, if any.
    pub user_agent: Option<&'a Stylesheet>,
    /// User origin stylesheet, if any.
    pub user: Option<&'a Stylesheet>,
    /// Author origin stylesheet.
    pub author: &'a Stylesheet,
}

impl<'a> CascadeStylesheets<'a> {
    /// Author origin only: no UA and no user stylesheet. (Use
    /// [`ResolvedStyle::resolve`] to include Spiral's built-in
    /// UA stylesheet under an author sheet.)
    #[must_use]
    pub fn new(author: &'a Stylesheet) -> Self {
        Self {
            user_agent: None,
            user: None,
            author,
        }
    }

    /// All three origins explicitly.
    #[must_use]
    pub fn with_origins(
        user_agent: Option<&'a Stylesheet>,
        user: Option<&'a Stylesheet>,
        author: &'a Stylesheet,
    ) -> Self {
        Self {
            user_agent,
            user,
            author,
        }
    }
}

/// Tags that are `display: block` by default.
const BLOCK_TAGS: &[&str] = &[
    "html", "body", "div", "p", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "li", "section",
    "header", "footer", "nav", "article", "aside", "hr",
];

/// Tags HTML never displays: `display: none` by default.
const HIDDEN_TAGS: &[&str] = &[
    "area", "base", "basefont", "datalist", "head", "link", "meta", "noembed", "noframes", "param",
    "rp", "script", "style", "template", "title",
];

/// The built-in UA stylesheet: the default `display` of each
/// tag, expressed as rules so author and user sheets override
/// it through the ordinary cascade. Font weight/style
/// defaults for emphasis and code elements (M3-57) ride
/// along as ordinary UA rules.
fn builtin_user_agent_stylesheet() -> &'static Stylesheet {
    static UA: OnceLock<Stylesheet> = OnceLock::new();
    UA.get_or_init(|| {
        let css = format!(
            "* {{ display: inline; }}\n{} {{ display: block; }}\n{} {{ display: none; }}",
            BLOCK_TAGS.join(", "),
            HIDDEN_TAGS.join(", "),
        );
        // M3-57 UA text defaults (overridable like any UA
        // rule): emphasis and headings are bold/italic,
        // code elements monospace.
        let css = format!(
            "{css} strong, b, h1, h2, h3, h4, h5, h6 {{ font-weight: bold; }} \
             em, i, dfn, cite, var {{ font-style: italic; }} \
             code, kbd, samp, pre, tt {{ font-family: monospace; }}"
        );
        spiral_fmt::parse_css(&css).expect("built-in UA stylesheet must parse")
    })
}

/// Default `display` by tag, used only when a
/// `display` value is present but is not a keyword this
/// engine recognises.
fn tag_default_display(tag: &str) -> &'static str {
    let is_tag = |known: &&str| known.eq_ignore_ascii_case(tag);
    if BLOCK_TAGS.iter().any(is_tag) {
        "block"
    } else if HIDDEN_TAGS.iter().any(is_tag) {
        "none"
    } else {
        "inline"
    }
}

// ------------------------------------------------------------
// Cascade machinery
// ------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CascadeOrigin {
    UserAgent,
    User,
    Author,
}

/// One declaration after shorthand expansion (or kept raw
/// awaiting `var()` substitution), carrying its full
/// cascade sort key.
#[derive(Debug, Clone)]
struct DeclEntry {
    name: String,
    value: Value,
    origin: CascadeOrigin,
    important: bool,
    inline: bool,
    specificity: Specificity,
    /// Layer index path within its origin (`None` for
    /// unlayered declarations).
    layer: Option<Vec<usize>>,
    order: usize,
}

impl DeclEntry {
    /// Origin-and-importance tranche, weakest (0) to
    /// strongest (5): UA normal, user normal, author
    /// normal, author important, user important, UA
    /// important. `!important` reverses the origin order.
    fn tranche(&self) -> u8 {
        match (self.origin, self.important) {
            (CascadeOrigin::UserAgent, false) => 0,
            (CascadeOrigin::User, false) => 1,
            (CascadeOrigin::Author, false) => 2,
            (CascadeOrigin::Author, true) => 3,
            (CascadeOrigin::User, true) => 4,
            (CascadeOrigin::UserAgent, true) => 5,
        }
    }
}

/// Compare two entries by the full cascade sort, weakest
/// first: tranche, element-attached (inline) style, layer
/// (reversed inside important tranches), specificity,
/// source order (Cascade 5 §6.1: element-attached styles
/// rank above layers).
fn compare_entries(a: &DeclEntry, b: &DeclEntry) -> Ordering {
    a.tranche()
        .cmp(&b.tranche())
        .then_with(|| a.inline.cmp(&b.inline))
        .then_with(|| layer_priority_cmp(a, b))
        .then_with(|| a.specificity.cmp(&b.specificity))
        .then_with(|| a.order.cmp(&b.order))
}

/// Layer ordering within one tranche. For normal
/// declarations earlier-declared layers are weaker and
/// unlayered styles are strongest; for `!important` the
/// order reverses entirely (Cascade 5 §4.3).
fn layer_priority_cmp(a: &DeclEntry, b: &DeclEntry) -> Ordering {
    let ord = compare_layer_normal(a.layer.as_deref(), b.layer.as_deref());
    if a.tranche() >= 3 {
        ord.reverse()
    } else {
        ord
    }
}

fn compare_layer_normal(a: Option<&[usize]>, b: Option<&[usize]>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            for (xi, yi) in x.iter().zip(y.iter()) {
                match xi.cmp(yi) {
                    Ordering::Equal => continue,
                    other => return other,
                }
            }
            // A parent layer's own rules sort after its
            // sublayers, mirroring unlayered-after-layered.
            y.len().cmp(&x.len())
        }
    }
}

/// The strongest declaration for `name` satisfying
/// `accept`, if any.
fn winning_entry<'a>(
    pool: &'a [DeclEntry],
    name: &str,
    accept: impl Fn(&DeclEntry) -> bool,
) -> Option<&'a DeclEntry> {
    pool.iter()
        .filter(|entry| entry.name == name && accept(entry))
        .max_by(|a, b| compare_entries(a, b))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WideKeyword {
    Inherit,
    Initial,
    Unset,
    Revert,
    RevertLayer,
}

fn wide_keyword(value: &Value) -> Option<WideKeyword> {
    let Value::Keyword(kw) = value else {
        return None;
    };
    match kw.to_ascii_lowercase().as_str() {
        "inherit" => Some(WideKeyword::Inherit),
        "initial" => Some(WideKeyword::Initial),
        "unset" => Some(WideKeyword::Unset),
        "revert" => Some(WideKeyword::Revert),
        "revert-layer" => Some(WideKeyword::RevertLayer),
        _ => None,
    }
}

/// The outcome of resolving CSS-wide keywords for one
/// property: a concrete value, or the inherited/initial
/// default.
#[derive(Debug, Clone)]
enum EffectiveValue {
    Initial,
    Inherited,
    Concrete(Value),
}

/// Resolve CSS-wide keywords on the winning declaration
/// for `name` (including `revert` / `revert-layer`
/// rollback through `pool`) down to an `EffectiveValue`.
fn effective_value(pool: &[DeclEntry], name: &str, inherited: bool) -> EffectiveValue {
    let Some(winner) = winning_entry(pool, name, |_| true).cloned() else {
        return if inherited {
            EffectiveValue::Inherited
        } else {
            EffectiveValue::Initial
        };
    };
    let mut current = winner;
    loop {
        match wide_keyword(&current.value) {
            None => return EffectiveValue::Concrete(current.value.clone()),
            Some(WideKeyword::Inherit) => return EffectiveValue::Inherited,
            Some(WideKeyword::Initial) => return EffectiveValue::Initial,
            Some(WideKeyword::Unset) => {
                return if inherited {
                    EffectiveValue::Inherited
                } else {
                    EffectiveValue::Initial
                };
            }
            Some(WideKeyword::Revert) => {
                match winning_entry(pool, name, |d| d.tranche() < current.tranche()).cloned() {
                    Some(next) => current = next,
                    None => {
                        return if inherited {
                            EffectiveValue::Inherited
                        } else {
                            EffectiveValue::Initial
                        };
                    }
                }
            }
            Some(WideKeyword::RevertLayer) => {
                let cur = current.clone();
                let next = winning_entry(pool, name, |d| {
                    d.tranche() == cur.tranche() && layer_priority_cmp(d, &cur) == Ordering::Less
                })
                .cloned()
                .or_else(|| winning_entry(pool, name, |d| d.tranche() < cur.tranche()).cloned());
                match next {
                    Some(next) => current = next,
                    None => {
                        return if inherited {
                            EffectiveValue::Inherited
                        } else {
                            EffectiveValue::Initial
                        };
                    }
                }
            }
        }
    }
}

/// `effective_value` plus math folding: a concrete value
/// whose `calc()` / `min()` / `max()` / `clamp()` cannot
/// fold is invalid at computed-value time and behaves
/// as `unset`.
fn effective_folded(pool: &[DeclEntry], name: &str, inherited: bool) -> EffectiveValue {
    match effective_value(pool, name, inherited) {
        EffectiveValue::Concrete(value) => match resolve_math_value(&value) {
            Some(folded) => EffectiveValue::Concrete(folded),
            None => {
                if inherited {
                    EffectiveValue::Inherited
                } else {
                    EffectiveValue::Initial
                }
            }
        },
        other => other,
    }
}

// ------------------------------------------------------------
// Declaration collection (origins, layers, inline style)
// ------------------------------------------------------------

/// Properties this engine reads or expands. A vendor
/// prefix is stripped only when the remainder is one of
/// these, so `-webkit-flex-direction` aliases
/// `flex-direction` but an unknown prefixed property
/// stays unknown (and therefore unread).
const KNOWN_PROPERTIES: &[&str] = &[
    "display",
    "width",
    "height",
    "min-width",
    "max-width",
    "min-height",
    "max-height",
    "box-sizing",
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border",
    "border-width",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-color",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "color",
    "background-color",
    "background-image",
    "opacity",
    "position",
    "top",
    "right",
    "bottom",
    "left",
    "float",
    "clear",
    "overflow",
    "overflow-x",
    "overflow-y",
    "flex",
    "flex-grow",
    "flex-shrink",
    "flex-basis",
    "flex-direction",
    "flex-wrap",
    "flex-flow",
    "justify-content",
    "align-items",
    "align-content",
    "align-self",
    "justify-self",
    "justify-items",
    "order",
    "gap",
    "row-gap",
    "column-gap",
    "grid-template-columns",
    "grid-template-rows",
    "grid-auto-columns",
    "grid-auto-rows",
    "grid-auto-flow",
    "grid-column",
    "grid-row",
    "grid-area",
    "grid-column-start",
    "grid-column-end",
    "grid-row-start",
    "grid-row-end",
    "font-size",
    "line-height",
    "text-align",
    "vertical-align",
];

/// Canonical cascade name for a declared property:
/// custom properties keep their (case-sensitive)
/// spelling, known vendor-prefixed names lose the
/// prefix, legacy `grid-*-gap` aliases map to their
/// modern names, and everything else is lower-cased.
fn canonical_property_name(raw: &str) -> String {
    if raw.starts_with("--") {
        return raw.to_string();
    }
    let lower = raw.to_ascii_lowercase();
    for prefix in ["-webkit-", "-moz-", "-ms-", "-o-"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if KNOWN_PROPERTIES.contains(&rest) {
                return rest.to_string();
            }
        }
    }
    match lower.as_str() {
        "grid-gap" => "gap".to_string(),
        "grid-row-gap" => "row-gap".to_string(),
        "grid-column-gap" => "column-gap".to_string(),
        _ => lower,
    }
}

/// The longhands a shorthand expands to, when it is one
/// of the shorthands this engine expands.
fn shorthand_longhands(name: &str) -> Option<Vec<String>> {
    let four = |top: &str, right: &str, bottom: &str, left: &str| {
        vec![
            top.to_string(),
            right.to_string(),
            bottom.to_string(),
            left.to_string(),
        ]
    };
    match name {
        "margin" => Some(four(
            "margin-top",
            "margin-right",
            "margin-bottom",
            "margin-left",
        )),
        "padding" => Some(four(
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        )),
        "border-width" => Some(four(
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        )),
        "border-color" => Some(four(
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        )),
        "border" => Some(vec![
            "border-top-width".to_string(),
            "border-right-width".to_string(),
            "border-bottom-width".to_string(),
            "border-left-width".to_string(),
            "border-top-color".to_string(),
            "border-right-color".to_string(),
            "border-bottom-color".to_string(),
            "border-left-color".to_string(),
        ]),
        "overflow" => Some(vec!["overflow-x".to_string(), "overflow-y".to_string()]),
        "flex-flow" => Some(vec!["flex-direction".to_string(), "flex-wrap".to_string()]),
        "flex" => Some(vec![
            "flex-grow".to_string(),
            "flex-shrink".to_string(),
            "flex-basis".to_string(),
        ]),
        "gap" => Some(vec!["row-gap".to_string(), "column-gap".to_string()]),
        "grid-column" => Some(vec![
            "grid-column-start".to_string(),
            "grid-column-end".to_string(),
        ]),
        "grid-row" => Some(vec![
            "grid-row-start".to_string(),
            "grid-row-end".to_string(),
        ]),
        "grid-area" => Some(four(
            "grid-row-start",
            "grid-column-start",
            "grid-row-end",
            "grid-column-end",
        )),
        _ => None,
    }
}

/// Expand one declaration into longhand `(name, value)`
/// pairs. A shorthand carrying a CSS-wide keyword gives
/// that keyword to every longhand (so `margin: inherit`
/// inherits each margin). Unknown and longhand
/// properties pass through unchanged.
fn expand_declaration(name: &str, value: &Value) -> Vec<(String, Value)> {
    if wide_keyword(value).is_some() {
        if let Some(longhands) = shorthand_longhands(name) {
            return longhands
                .into_iter()
                .map(|longhand| (longhand, value.clone()))
                .collect();
        }
        return vec![(name.to_string(), value.clone())];
    }
    match name {
        "margin" => {
            let (t, r, b, l) = expand_four_sides(value);
            vec![
                ("margin-top".to_string(), t),
                ("margin-right".to_string(), r),
                ("margin-bottom".to_string(), b),
                ("margin-left".to_string(), l),
            ]
        }
        "padding" => {
            let (t, r, b, l) = expand_four_sides(value);
            vec![
                ("padding-top".to_string(), t),
                ("padding-right".to_string(), r),
                ("padding-bottom".to_string(), b),
                ("padding-left".to_string(), l),
            ]
        }
        "border-width" => {
            let (t, r, b, l) = expand_four_sides(value);
            vec![
                ("border-top-width".to_string(), t),
                ("border-right-width".to_string(), r),
                ("border-bottom-width".to_string(), b),
                ("border-left-width".to_string(), l),
            ]
        }
        "border-color" => {
            let (t, r, b, l) = expand_four_sides(value);
            vec![
                ("border-top-color".to_string(), t),
                ("border-right-color".to_string(), r),
                ("border-bottom-color".to_string(), b),
                ("border-left-color".to_string(), l),
            ]
        }
        "border" => {
            let width = extract_border_width(value);
            // The shorthand resets each side's colour:
            // the colour token when present, else the
            // initial `currentColor` (painting resolves
            // that against the text colour).
            let colour = extract_border_color(value);
            vec![
                ("border-top-width".to_string(), width.clone()),
                ("border-right-width".to_string(), width.clone()),
                ("border-bottom-width".to_string(), width.clone()),
                ("border-left-width".to_string(), width),
                ("border-top-color".to_string(), colour.clone()),
                ("border-right-color".to_string(), colour.clone()),
                ("border-bottom-color".to_string(), colour.clone()),
                ("border-left-color".to_string(), colour),
            ]
        }
        "overflow" => {
            let parts = value_parts(value);
            if parts.is_empty() {
                Vec::new()
            } else {
                vec![
                    ("overflow-x".to_string(), parts[0].clone()),
                    (
                        "overflow-y".to_string(),
                        parts.get(1).cloned().unwrap_or_else(|| parts[0].clone()),
                    ),
                ]
            }
        }
        "flex-flow" => {
            let mut out = Vec::new();
            for word in keyword_words(value) {
                match word.as_str() {
                    "row" | "row-reverse" | "column" | "column-reverse" => {
                        out.push(("flex-direction".to_string(), Value::Keyword(word)));
                    }
                    "nowrap" | "wrap" | "wrap-reverse" => {
                        out.push(("flex-wrap".to_string(), Value::Keyword(word)));
                    }
                    _ => {}
                }
            }
            out
        }
        "flex" => {
            let (grow, shrink, basis) = flex_shorthand_parts(value);
            let mut out = vec![
                ("flex-grow".to_string(), Value::Number(grow)),
                ("flex-shrink".to_string(), Value::Number(shrink)),
            ];
            if let Some(basis) = basis {
                out.push(("flex-basis".to_string(), basis));
            }
            out
        }
        "gap" => {
            let parts = value_parts(value);
            if parts.is_empty() {
                Vec::new()
            } else {
                vec![
                    ("row-gap".to_string(), parts[0].clone()),
                    (
                        "column-gap".to_string(),
                        parts.get(1).cloned().unwrap_or_else(|| parts[0].clone()),
                    ),
                ]
            }
        }
        "grid-column" | "grid-row" => {
            let (start, end) = parse_line_shorthand(value);
            let (start_name, end_name) = if name == "grid-column" {
                ("grid-column-start", "grid-column-end")
            } else {
                ("grid-row-start", "grid-row-end")
            };
            let mut out = Vec::new();
            if let Some(start) = start {
                out.push((start_name.to_string(), start));
            }
            if let Some(end) = end {
                out.push((end_name.to_string(), end));
            }
            out
        }
        "grid-area" => {
            let parts = split_on_slash(&value_parts(value));
            let mut out = Vec::new();
            if !parts.is_empty() {
                let mut push = |name: &str, part: Option<Value>| {
                    if let Some(part) = part {
                        out.push((name.to_string(), part));
                    }
                };
                push("grid-row-start", parts.first().cloned());
                push(
                    "grid-column-start",
                    parts.get(1).cloned().or_else(|| parts.first().cloned()),
                );
                push(
                    "grid-row-end",
                    parts.get(2).cloned().or_else(|| parts.first().cloned()),
                );
                push(
                    "grid-column-end",
                    parts
                        .get(3)
                        .cloned()
                        .or_else(|| parts.get(1).cloned())
                        .or_else(|| parts.first().cloned()),
                );
            }
            out
        }
        _ => vec![(name.to_string(), value.clone())],
    }
}

/// Push one parsed declaration into the pool, expanding
/// shorthands now unless the value contains `var()`
/// (expansion must wait until after substitution, when
/// the substituted components are known).
#[allow(clippy::too_many_arguments)]
fn push_expanded(
    out: &mut Vec<DeclEntry>,
    decl: Declaration,
    origin: CascadeOrigin,
    inline: bool,
    specificity: Specificity,
    layer: Option<Vec<usize>>,
    order: usize,
) {
    let name = canonical_property_name(&decl.name);
    if !name.starts_with("--") && contains_var(&decl.value) && shorthand_longhands(&name).is_some()
    {
        out.push(DeclEntry {
            name,
            value: decl.value,
            origin,
            important: decl.important,
            inline,
            specificity,
            layer,
            order,
        });
        return;
    }
    for (longhand, value) in expand_declaration(&name, &decl.value) {
        out.push(DeclEntry {
            name: longhand,
            value,
            origin,
            important: decl.important,
            inline,
            specificity,
            layer: layer.clone(),
            order,
        });
    }
}

/// Layer registration state for one stylesheet: layer
/// identity is the name path; the index path records
/// first-appearance order at each naming level.
#[derive(Default)]
struct LayerFlatten {
    registry: HashMap<Vec<String>, Vec<usize>>,
    child_counts: HashMap<Vec<String>, usize>,
    anonymous: usize,
}

impl LayerFlatten {
    /// Index path for `segment` newly added (or already
    /// present) under the layer named by `parent_names`.
    fn ensure_layer(&mut self, parent_names: &[String], segment: &str) -> Vec<usize> {
        let mut full = parent_names.to_vec();
        full.push(segment.to_string());
        if let Some(path) = self.registry.get(&full) {
            return path.clone();
        }
        let count = self.child_counts.entry(parent_names.to_vec()).or_insert(0);
        let index = *count;
        *count += 1;
        let mut path = self.registry.get(parent_names).cloned().unwrap_or_default();
        path.push(index);
        self.registry.insert(full, path.clone());
        path
    }

    /// Register a (possibly dotted) layer name under
    /// `parent_names`, returning the full name path and
    /// index path of the innermost layer.
    fn register_name(
        &mut self,
        parent_names: &[String],
        dotted: &str,
    ) -> (Vec<String>, Vec<usize>) {
        let mut names = parent_names.to_vec();
        let mut path = self.registry.get(parent_names).cloned().unwrap_or_default();
        for segment in dotted.split('.').filter(|s| !s.is_empty()) {
            path = self.ensure_layer(&names, segment);
            names.push(segment.to_string());
        }
        (names, path)
    }
}

#[derive(Debug, Clone, Default)]
struct LayerContext {
    name_path: Vec<String>,
    index_path: Option<Vec<usize>>,
}

/// Render an at-rule prelude back to text. The token
/// type lives in a private module; its `Display` impl
/// is enough to recover layer names (idents, dots,
/// commas, whitespace).
fn render_prelude(prelude: &[impl std::fmt::Display]) -> String {
    prelude.iter().map(ToString::to_string).collect()
}

/// Walk a rule list, appending this element's matched
/// declarations from `origin`. `@layer` blocks recurse
/// with a layer context; other at-rules are skipped
/// (see the module docs).
#[allow(clippy::too_many_arguments)]
fn collect_rules(
    dom: &Dom,
    node_id: NodeId,
    rules: &[Rule],
    origin: CascadeOrigin,
    layer: &LayerContext,
    flatten: &mut LayerFlatten,
    seq: &mut usize,
    out: &mut Vec<DeclEntry>,
) {
    for rule in rules {
        match rule {
            Rule::Qualified(q_rule) => {
                let mut best: Option<Specificity> = None;
                for selector in &q_rule.selector.alternatives {
                    if matches_selector(dom, node_id, selector) {
                        best = Some(match best {
                            None => selector.specificity,
                            Some(current) => current.max(selector.specificity),
                        });
                    }
                }
                let Some(specificity) = best else {
                    continue;
                };
                for decl in &q_rule.declarations {
                    let order = *seq;
                    *seq += 1;
                    push_expanded(
                        out,
                        decl.clone(),
                        origin,
                        false,
                        specificity,
                        layer.index_path.clone(),
                        order,
                    );
                }
            }
            Rule::At(at_rule) if at_rule.name == "layer" => {
                let rendered = render_prelude(&at_rule.prelude);
                if let Some(block) = &at_rule.block {
                    let first = rendered.split(',').next().unwrap_or("").trim();
                    let (name_path, index_path) = if first.is_empty() {
                        flatten.anonymous += 1;
                        let segment = format!("\u{0}anonymous-{}", flatten.anonymous);
                        flatten.register_name(&layer.name_path, &segment)
                    } else {
                        flatten.register_name(&layer.name_path, first)
                    };
                    let child = LayerContext {
                        name_path,
                        index_path: Some(index_path),
                    };
                    collect_rules(
                        dom,
                        node_id,
                        &block.rules,
                        origin,
                        &child,
                        flatten,
                        seq,
                        out,
                    );
                } else {
                    // Statement form: `@layer a, b;`
                    // registers those layers in order.
                    for part in rendered.split(',') {
                        let part = part.trim();
                        if !part.is_empty() {
                            flatten.register_name(&layer.name_path, part);
                        }
                    }
                }
            }
            Rule::At(_) => {
                // @media / @supports / @keyframes / …:
                // not evaluated without a media context.
            }
        }
    }
}

/// Collect every declaration targeting `node_id` from
/// all three origins (weakest first) plus the inline
/// `style` attribute.
fn collect_declarations(
    dom: &Dom,
    node_id: NodeId,
    style_attr: Option<&str>,
    sheets: &CascadeStylesheets<'_>,
) -> Vec<DeclEntry> {
    let mut out = Vec::new();
    let mut seq = 0usize;
    for (origin, sheet) in [
        (CascadeOrigin::UserAgent, sheets.user_agent),
        (CascadeOrigin::User, sheets.user),
        (CascadeOrigin::Author, Some(sheets.author)),
    ] {
        let Some(sheet) = sheet else {
            continue;
        };
        let mut flatten = LayerFlatten::default();
        collect_rules(
            dom,
            node_id,
            &sheet.rules,
            origin,
            &LayerContext::default(),
            &mut flatten,
            &mut seq,
            &mut out,
        );
    }
    if let Some(attr) = style_attr {
        for (order, decl) in Declaration::parse_list(attr).into_iter().enumerate() {
            push_expanded(
                &mut out,
                decl,
                CascadeOrigin::Author,
                true,
                Specificity::default(),
                None,
                order,
            );
        }
    }
    out
}

// ------------------------------------------------------------
// Custom properties and var() substitution
// ------------------------------------------------------------

/// Source of custom-property values for `var()`
/// substitution: a computed map (for regular properties)
/// or the resolving environment (for custom properties
/// themselves).
trait VarSource {
    fn lookup(&mut self, name: &str) -> Option<Value>;
}

struct MapVarSource<'a> {
    map: &'a HashMap<String, Value>,
}

impl VarSource for MapVarSource<'_> {
    fn lookup(&mut self, name: &str) -> Option<Value> {
        self.map.get(name).cloned()
    }
}

/// Whether the value tree contains a `var()` call.
fn contains_var(value: &Value) -> bool {
    match value {
        Value::Function(name, args) => {
            name.eq_ignore_ascii_case("var") || args.iter().any(contains_var)
        }
        Value::List(parts) => parts.iter().any(contains_var),
        _ => false,
    }
}

/// Substitute `var()` calls in a value tree. Returns
/// `None` when substitution fails (undefined or
/// guaranteed-invalid reference without a fallback, or
/// a malformed `var()` name), making the declaration
/// invalid at computed-value time. Fallbacks are
/// substituted recursively and may themselves contain
/// `var()`.
fn substitute_vars<S: VarSource>(value: &Value, src: &mut S) -> Option<Value> {
    match value {
        Value::Function(name, args) if name.eq_ignore_ascii_case("var") => {
            let Value::Keyword(prop) = args.first()? else {
                return None;
            };
            if !prop.starts_with("--") {
                return None;
            }
            if let Some(found) = src.lookup(prop) {
                return Some(found);
            }
            let fallback = &args[1..];
            if fallback.is_empty() {
                return None;
            }
            if fallback.len() == 1 {
                return substitute_vars(&fallback[0], src);
            }
            let mut out = Vec::with_capacity(fallback.len());
            for arg in fallback {
                out.push(substitute_vars(arg, src)?);
            }
            Some(Value::List(out))
        }
        Value::Function(name, args) => {
            let mut out = Vec::with_capacity(args.len());
            for arg in args {
                out.push(substitute_vars(arg, src)?);
            }
            Some(Value::Function(name.clone(), out))
        }
        Value::List(parts) => {
            let mut out = Vec::with_capacity(parts.len());
            for part in parts {
                out.push(substitute_vars(part, src)?);
            }
            Some(Value::List(out))
        }
        _ => Some(value.clone()),
    }
}

/// Resolution environment for one element's own custom
/// properties: inherited values arrive already computed
/// (`base`), the element's own winning declarations are
/// substituted against the union (`raw_own`) with cycle
/// detection. A name in a dependency cycle is
/// guaranteed-invalid even when the cyclic reference
/// carries a fallback.
struct CustomEnv {
    base: HashMap<String, Value>,
    raw_own: HashMap<String, Value>,
    cache: HashMap<String, Option<Value>>,
    visiting: Vec<String>,
    cyclic: HashSet<String>,
}

impl CustomEnv {
    fn resolve_custom(&mut self, name: &str) -> Option<Value> {
        if let Some(cached) = self.cache.get(name) {
            return cached.clone();
        }
        if let Some(idx) = self.visiting.iter().position(|n| n == name) {
            for cyclic_name in self.visiting[idx..].iter().cloned() {
                self.cyclic.insert(cyclic_name);
            }
            return None;
        }
        if let Some(raw) = self.raw_own.get(name).cloned() {
            self.visiting.push(name.to_string());
            let result = substitute_vars(&raw, self);
            self.visiting.pop();
            let result = if self.cyclic.contains(name) {
                None
            } else {
                result
            };
            self.cache.insert(name.to_string(), result.clone());
            return result;
        }
        let inherited = self.base.get(name).cloned();
        self.cache.insert(name.to_string(), inherited.clone());
        inherited
    }

    /// The computed custom-property map for inheritance
    /// by descendants: every resolvable name, with
    /// `var()` already substituted.
    fn computed_map(&mut self) -> HashMap<String, Value> {
        let mut names: Vec<String> = self
            .base
            .keys()
            .chain(self.raw_own.keys())
            .cloned()
            .collect();
        names.sort();
        names.dedup();
        let mut out = HashMap::new();
        for name in names {
            if let Some(value) = self.resolve_custom(&name) {
                out.insert(name, value);
            }
        }
        out
    }
}

impl VarSource for CustomEnv {
    fn lookup(&mut self, name: &str) -> Option<Value> {
        self.resolve_custom(name)
    }
}

/// Build the custom-property environment for one
/// element from the declaration pool and its parent's
/// computed custom map, honouring CSS-wide keywords
/// (custom properties inherit, so `unset` behaves as
/// `inherit`; `initial` is the guaranteed-invalid
/// value, i.e. absence).
fn build_custom_env(pool: &[DeclEntry], parent_custom: &HashMap<String, Value>) -> CustomEnv {
    let mut base = parent_custom.clone();
    let mut raw_own: HashMap<String, Value> = HashMap::new();
    let mut cache: HashMap<String, Option<Value>> = HashMap::new();
    let names: HashSet<String> = pool
        .iter()
        .filter(|entry| entry.name.starts_with("--"))
        .map(|entry| entry.name.clone())
        .collect();
    for name in names {
        let Some(winner) = winning_entry(pool, &name, |_| true).cloned() else {
            continue;
        };
        let mut current = winner;
        loop {
            match wide_keyword(&current.value) {
                None => {
                    raw_own.insert(name.clone(), current.value.clone());
                    break;
                }
                Some(WideKeyword::Inherit | WideKeyword::Unset) => {
                    if !base.contains_key(&name) {
                        cache.insert(name.clone(), None);
                    }
                    break;
                }
                Some(WideKeyword::Initial) => {
                    base.remove(&name);
                    cache.insert(name.clone(), None);
                    break;
                }
                Some(WideKeyword::Revert) => {
                    match winning_entry(pool, &name, |d| d.tranche() < current.tranche()).cloned() {
                        Some(next) => current = next,
                        None => {
                            base.remove(&name);
                            cache.insert(name.clone(), None);
                            break;
                        }
                    }
                }
                Some(WideKeyword::RevertLayer) => {
                    let cur = current.clone();
                    let next = winning_entry(pool, &name, |d| {
                        d.tranche() == cur.tranche()
                            && layer_priority_cmp(d, &cur) == Ordering::Less
                    })
                    .cloned()
                    .or_else(|| {
                        winning_entry(pool, &name, |d| d.tranche() < cur.tranche()).cloned()
                    });
                    match next {
                        Some(next) => current = next,
                        None => {
                            base.remove(&name);
                            cache.insert(name.clone(), None);
                            break;
                        }
                    }
                }
            }
        }
    }
    CustomEnv {
        base,
        raw_own,
        cache,
        visiting: Vec::new(),
        cyclic: HashSet::new(),
    }
}

/// Prepare the regular (non-custom) pool for winner
/// selection: substitute `var()` against the computed
/// custom map (failure becomes `unset`, the
/// invalid-at-computed-value-time behaviour), then
/// expand any shorthand that was held back for that
/// substitution.
fn prepare_regular_pool(
    raw_pool: Vec<DeclEntry>,
    computed_custom: &HashMap<String, Value>,
) -> Vec<DeclEntry> {
    let mut src = MapVarSource {
        map: computed_custom,
    };
    let mut out = Vec::new();
    for entry in raw_pool {
        if entry.name.starts_with("--") {
            continue;
        }
        let value = if contains_var(&entry.value) {
            substitute_vars(&entry.value, &mut src)
                .unwrap_or_else(|| Value::Keyword("unset".to_string()))
        } else {
            entry.value.clone()
        };
        if shorthand_longhands(&entry.name).is_some() {
            for (longhand, longhand_value) in expand_declaration(&entry.name, &value) {
                let mut expanded = entry.clone();
                expanded.name = longhand;
                expanded.value = longhand_value;
                out.push(expanded);
            }
        } else {
            let mut substituted = entry;
            substituted.value = value;
            out.push(substituted);
        }
    }
    out
}

// ------------------------------------------------------------
// calc() / math-function folding
// ------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Quantity {
    Number(f32),
    Length(f32),
    Percentage(f32),
}

impl Quantity {
    fn value(self) -> f32 {
        match self {
            Quantity::Number(n) | Quantity::Length(n) | Quantity::Percentage(n) => n,
        }
    }

    fn scaled(self, factor: f32) -> Quantity {
        match self {
            Quantity::Number(n) => Quantity::Number(n * factor),
            Quantity::Length(n) => Quantity::Length(n * factor),
            Quantity::Percentage(n) => Quantity::Percentage(n * factor),
        }
    }

    fn with_value(self, value: f32) -> Quantity {
        match self {
            Quantity::Number(_) => Quantity::Number(value),
            Quantity::Length(_) => Quantity::Length(value),
            Quantity::Percentage(_) => Quantity::Percentage(value),
        }
    }

    fn to_value(self) -> Value {
        match self {
            Quantity::Number(n) => Value::Number(n),
            Quantity::Length(n) => Value::Length(n),
            Quantity::Percentage(n) => Value::Percentage(n),
        }
    }
}

fn is_math_function(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "calc" | "min" | "max" | "clamp"
    )
}

/// Fold math functions in a value: the top-level
/// function when the value itself is one, and each
/// part of a list (so `grid-template-columns:
/// calc(10px + 5px) 1fr` folds its first track).
/// Returns `None` when any math function cannot fold.
fn resolve_math_value(value: &Value) -> Option<Value> {
    match value {
        Value::Function(name, args) if is_math_function(name) => {
            eval_math_function(name, args).map(Quantity::to_value)
        }
        Value::List(parts) => {
            let mut out = Vec::with_capacity(parts.len());
            for part in parts {
                out.push(resolve_math_value(part)?);
            }
            Some(Value::List(out))
        }
        _ => Some(value.clone()),
    }
}

fn quantity_of_value(value: &Value) -> Option<Quantity> {
    match value {
        Value::Number(n) => Some(Quantity::Number(*n)),
        Value::Length(n) => Some(Quantity::Length(*n)),
        Value::Percentage(n) => Some(Quantity::Percentage(*n)),
        Value::Function(name, args) if is_math_function(name) => eval_math_function(name, args),
        _ => None,
    }
}

fn eval_math_function(name: &str, args: &[Value]) -> Option<Quantity> {
    match name.to_ascii_lowercase().as_str() {
        "calc" => {
            let mut parser = CalcParser { args, pos: 0 };
            let quantity = parser.parse_expr()?;
            if parser.pos == args.len() {
                Some(quantity)
            } else {
                None
            }
        }
        "min" | "max" => {
            if args.is_empty() {
                return None;
            }
            let mut quantities = Vec::with_capacity(args.len());
            for arg in args {
                quantities.push(quantity_of_value(arg)?);
            }
            let first = quantities[0];
            if quantities
                .iter()
                .any(|q| std::mem::discriminant(q) != std::mem::discriminant(&first))
            {
                return None;
            }
            let folded = if name.eq_ignore_ascii_case("min") {
                quantities
                    .iter()
                    .map(|q| q.value())
                    .fold(f32::INFINITY, f32::min)
            } else {
                quantities
                    .iter()
                    .map(|q| q.value())
                    .fold(f32::NEG_INFINITY, f32::max)
            };
            Some(first.with_value(folded))
        }
        "clamp" => {
            if args.len() != 3 {
                return None;
            }
            let bounds = [
                quantity_of_value(&args[0])?,
                quantity_of_value(&args[1])?,
                quantity_of_value(&args[2])?,
            ];
            if bounds
                .iter()
                .any(|q| std::mem::discriminant(q) != std::mem::discriminant(&bounds[0]))
            {
                return None;
            }
            let clamped = bounds[0]
                .value()
                .max(bounds[1].value().min(bounds[2].value()));
            Some(bounds[0].with_value(clamped))
        }
        _ => None,
    }
}

/// Recursive-descent evaluator for a `calc()` argument
/// sequence: operands interleaved with `+ - * /`
/// keywords, `*`/`/` binding tighter than `+`/`-`.
struct CalcParser<'a> {
    args: &'a [Value],
    pos: usize,
}

impl CalcParser<'_> {
    fn peek_operator(&self, op: &str) -> bool {
        matches!(self.args.get(self.pos), Some(Value::Keyword(kw)) if kw == op)
    }

    fn parse_expr(&mut self) -> Option<Quantity> {
        let mut lhs = self.parse_term()?;
        loop {
            if self.peek_operator("+") {
                self.pos += 1;
                lhs = quantity_add(lhs, self.parse_term()?, false)?;
            } else if self.peek_operator("-") {
                self.pos += 1;
                lhs = quantity_add(lhs, self.parse_term()?, true)?;
            } else {
                return Some(lhs);
            }
        }
    }

    fn parse_term(&mut self) -> Option<Quantity> {
        let mut lhs = self.parse_factor()?;
        loop {
            if self.peek_operator("*") {
                self.pos += 1;
                lhs = quantity_mul(lhs, self.parse_factor()?)?;
            } else if self.peek_operator("/") {
                self.pos += 1;
                lhs = quantity_div(lhs, self.parse_factor()?)?;
            } else {
                return Some(lhs);
            }
        }
    }

    fn parse_factor(&mut self) -> Option<Quantity> {
        if self.peek_operator("-") {
            self.pos += 1;
            return self.parse_factor().map(|q| q.scaled(-1.0));
        }
        if self.peek_operator("+") {
            self.pos += 1;
            return self.parse_factor();
        }
        let value = self.args.get(self.pos)?;
        self.pos += 1;
        quantity_of_value(value)
    }
}

fn quantity_add(lhs: Quantity, rhs: Quantity, subtract: bool) -> Option<Quantity> {
    let result = if subtract {
        lhs.value() - rhs.value()
    } else {
        lhs.value() + rhs.value()
    };
    match (lhs, rhs) {
        (Quantity::Number(_), Quantity::Number(_)) => Some(Quantity::Number(result)),
        (Quantity::Length(_), Quantity::Length(_)) => Some(Quantity::Length(result)),
        (Quantity::Percentage(_), Quantity::Percentage(_)) => Some(Quantity::Percentage(result)),
        _ => None,
    }
}

fn quantity_mul(lhs: Quantity, rhs: Quantity) -> Option<Quantity> {
    match (lhs, rhs) {
        (Quantity::Number(a), Quantity::Number(b)) => Some(Quantity::Number(a * b)),
        (Quantity::Number(f), other) | (other, Quantity::Number(f)) => Some(other.scaled(f)),
        _ => None,
    }
}

fn quantity_div(lhs: Quantity, rhs: Quantity) -> Option<Quantity> {
    match rhs {
        Quantity::Number(0.0) => None,
        Quantity::Number(divisor) => Some(lhs.scaled(1.0 / divisor)),
        _ => None,
    }
}

// ------------------------------------------------------------
// Computed style assembly
// ------------------------------------------------------------

struct ComputedStyle {
    style: ResolvedStyle,
    custom: HashMap<String, Value>,
}

fn compute_style(dom: &Dom, node_id: NodeId, sheets: &CascadeStylesheets<'_>) -> ComputedStyle {
    let element = match dom.get_node(node_id) {
        Some(spiral_dom::Node::Element(el)) => el,
        _ => {
            return ComputedStyle {
                style: ResolvedStyle::default(),
                custom: HashMap::new(),
            };
        }
    };
    let tag = element.tag.clone();
    let style_attr = element
        .attributes
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("style"))
        .map(|(_, v)| v.clone());

    let parent_computed = dom
        .get_parent(node_id)
        .map(|parent_id| compute_style(dom, parent_id, sheets));
    let default_parent = ResolvedStyle::default();
    let parent_style = parent_computed
        .as_ref()
        .map(|parent| &parent.style)
        .unwrap_or(&default_parent);
    let parent_custom = parent_computed
        .as_ref()
        .map(|parent| parent.custom.clone())
        .unwrap_or_default();

    let raw_pool = collect_declarations(dom, node_id, style_attr.as_deref(), sheets);
    let mut custom_env = build_custom_env(&raw_pool, &parent_custom);
    let computed_custom = custom_env.computed_map();
    let pool = prepare_regular_pool(raw_pool, &computed_custom);
    let style = build_style(&pool, parent_style, &tag);
    ComputedStyle {
        style,
        custom: computed_custom,
    }
}

/// Pick a `Value`-typed field: concrete folded value,
/// parent's computed value on `inherit`, or the
/// property's initial value.
fn plain_value(eff: EffectiveValue, parent: Value, initial: Value) -> Value {
    match eff {
        EffectiveValue::Concrete(value) => value,
        EffectiveValue::Inherited => parent,
        EffectiveValue::Initial => initial,
    }
}

fn option_value(
    eff: EffectiveValue,
    parent: Option<Value>,
    initial: Option<Value>,
) -> Option<Value> {
    match eff {
        EffectiveValue::Concrete(value) => Some(value),
        EffectiveValue::Inherited => parent,
        EffectiveValue::Initial => initial,
    }
}

fn keyword_value(eff: EffectiveValue, parent: String, initial: &str) -> String {
    match eff {
        EffectiveValue::Concrete(value) => keyword_words(&value)
            .into_iter()
            .next()
            .unwrap_or_else(|| initial.to_string()),
        EffectiveValue::Inherited => parent,
        EffectiveValue::Initial => initial.to_string(),
    }
}

fn number_field(eff: EffectiveValue, parent: f32, initial: f32) -> f32 {
    match eff {
        EffectiveValue::Concrete(Value::Number(n) | Value::Length(n)) => n,
        EffectiveValue::Inherited => parent,
        _ => initial,
    }
}

/// Absolute font size in px for percentage resolution:
/// the engine's 16px initial when unspecified.
fn font_size_px(value: Option<&Value>) -> f32 {
    match value {
        Some(Value::Length(n) | Value::Number(n)) => *n,
        Some(Value::Percentage(pct)) => 16.0 * pct / 100.0,
        _ => 16.0,
    }
}

/// Assemble the computed style from the prepared pool.
fn build_style(pool: &[DeclEntry], parent: &ResolvedStyle, tag: &str) -> ResolvedStyle {
    let defaults = ResolvedStyle::default();

    // Display. The UA stylesheet supplies `inline`/`block`
    // by tag; `display: initial` is `inline` per spec. A
    // present but unrecognised keyword falls back to the
    // tag default (invalid values are dropped, as at
    // parse time in a full engine).
    let display = match effective_folded(pool, "display", false) {
        EffectiveValue::Inherited => parent.display.clone(),
        EffectiveValue::Initial => "inline".to_string(),
        EffectiveValue::Concrete(value) => {
            resolve_display_value(&value).unwrap_or_else(|| tag_default_display(tag).to_string())
        }
    };
    let mut style = ResolvedStyle {
        display,
        ..ResolvedStyle::default()
    };

    style.width = option_value(
        effective_folded(pool, "width", false),
        parent.width.clone(),
        None,
    );
    style.height = option_value(
        effective_folded(pool, "height", false),
        parent.height.clone(),
        None,
    );
    style.min_width = option_value(
        effective_folded(pool, "min-width", false),
        parent.min_width.clone(),
        None,
    );
    style.max_width = option_value(
        effective_folded(pool, "max-width", false),
        parent.max_width.clone(),
        None,
    );
    style.min_height = option_value(
        effective_folded(pool, "min-height", false),
        parent.min_height.clone(),
        None,
    );
    style.max_height = option_value(
        effective_folded(pool, "max-height", false),
        parent.max_height.clone(),
        None,
    );

    style.margin_top = plain_value(
        effective_folded(pool, "margin-top", false),
        parent.margin_top.clone(),
        defaults.margin_top.clone(),
    );
    style.margin_right = plain_value(
        effective_folded(pool, "margin-right", false),
        parent.margin_right.clone(),
        defaults.margin_right.clone(),
    );
    style.margin_bottom = plain_value(
        effective_folded(pool, "margin-bottom", false),
        parent.margin_bottom.clone(),
        defaults.margin_bottom.clone(),
    );
    style.margin_left = plain_value(
        effective_folded(pool, "margin-left", false),
        parent.margin_left.clone(),
        defaults.margin_left.clone(),
    );
    style.padding_top = plain_value(
        effective_folded(pool, "padding-top", false),
        parent.padding_top.clone(),
        defaults.padding_top.clone(),
    );
    style.padding_right = plain_value(
        effective_folded(pool, "padding-right", false),
        parent.padding_right.clone(),
        defaults.padding_right.clone(),
    );
    style.padding_bottom = plain_value(
        effective_folded(pool, "padding-bottom", false),
        parent.padding_bottom.clone(),
        defaults.padding_bottom.clone(),
    );
    style.padding_left = plain_value(
        effective_folded(pool, "padding-left", false),
        parent.padding_left.clone(),
        defaults.padding_left.clone(),
    );
    style.border_top_width = plain_value(
        effective_folded(pool, "border-top-width", false),
        parent.border_top_width.clone(),
        defaults.border_top_width.clone(),
    );
    style.border_right_width = plain_value(
        effective_folded(pool, "border-right-width", false),
        parent.border_right_width.clone(),
        defaults.border_right_width.clone(),
    );
    style.border_bottom_width = plain_value(
        effective_folded(pool, "border-bottom-width", false),
        parent.border_bottom_width.clone(),
        defaults.border_bottom_width.clone(),
    );
    style.border_left_width = plain_value(
        effective_folded(pool, "border-left-width", false),
        parent.border_left_width.clone(),
        defaults.border_left_width.clone(),
    );

    style.box_sizing = keyword_value(
        effective_folded(pool, "box-sizing", false),
        parent.box_sizing.clone(),
        &defaults.box_sizing,
    );
    let position = keyword_value(
        effective_folded(pool, "position", false),
        parent.position.clone(),
        &defaults.position,
    );
    style.position = if position == "-webkit-sticky" {
        "sticky".to_string()
    } else {
        position
    };
    style.top = option_value(
        effective_folded(pool, "top", false),
        parent.top.clone(),
        None,
    );
    style.right = option_value(
        effective_folded(pool, "right", false),
        parent.right.clone(),
        None,
    );
    style.bottom = option_value(
        effective_folded(pool, "bottom", false),
        parent.bottom.clone(),
        None,
    );
    style.left = option_value(
        effective_folded(pool, "left", false),
        parent.left.clone(),
        None,
    );
    style.float = map_float_keyword(&keyword_value(
        effective_folded(pool, "float", false),
        parent.float.clone(),
        &defaults.float,
    ));
    style.clear = keyword_value(
        effective_folded(pool, "clear", false),
        parent.clear.clone(),
        &defaults.clear,
    );
    style.overflow_x = keyword_value(
        effective_folded(pool, "overflow-x", false),
        parent.overflow_x.clone(),
        &defaults.overflow_x,
    );
    style.overflow_y = keyword_value(
        effective_folded(pool, "overflow-y", false),
        parent.overflow_y.clone(),
        &defaults.overflow_y,
    );

    style.flex_direction = keyword_value(
        effective_folded(pool, "flex-direction", false),
        parent.flex_direction.clone(),
        &defaults.flex_direction,
    );
    style.flex_wrap = keyword_value(
        effective_folded(pool, "flex-wrap", false),
        parent.flex_wrap.clone(),
        &defaults.flex_wrap,
    );
    style.justify_content = keyword_value(
        effective_folded(pool, "justify-content", false),
        parent.justify_content.clone(),
        &defaults.justify_content,
    );
    style.align_items = keyword_value(
        effective_folded(pool, "align-items", false),
        parent.align_items.clone(),
        &defaults.align_items,
    );
    style.align_content = keyword_value(
        effective_folded(pool, "align-content", false),
        parent.align_content.clone(),
        &defaults.align_content,
    );
    style.align_self = keyword_value(
        effective_folded(pool, "align-self", false),
        parent.align_self.clone(),
        &defaults.align_self,
    );
    style.justify_self = keyword_value(
        effective_folded(pool, "justify-self", false),
        parent.justify_self.clone(),
        &defaults.justify_self,
    );
    style.justify_items = keyword_value(
        effective_folded(pool, "justify-items", false),
        parent.justify_items.clone(),
        &defaults.justify_items,
    );
    style.flex_grow = number_field(
        effective_folded(pool, "flex-grow", false),
        parent.flex_grow,
        defaults.flex_grow,
    )
    .max(0.0);
    style.flex_shrink = number_field(
        effective_folded(pool, "flex-shrink", false),
        parent.flex_shrink,
        defaults.flex_shrink,
    )
    .max(0.0);
    style.flex_basis = option_value(
        effective_folded(pool, "flex-basis", false),
        parent.flex_basis.clone(),
        None,
    );
    style.order = number_field(
        effective_folded(pool, "order", false),
        parent.order as f32,
        defaults.order as f32,
    ) as i32;

    style.row_gap = plain_value(
        effective_folded(pool, "row-gap", false),
        parent.row_gap.clone(),
        defaults.row_gap.clone(),
    );
    style.column_gap = plain_value(
        effective_folded(pool, "column-gap", false),
        parent.column_gap.clone(),
        defaults.column_gap.clone(),
    );

    style.grid_template_columns = option_value(
        effective_folded(pool, "grid-template-columns", false),
        parent.grid_template_columns.clone(),
        None,
    );
    style.grid_template_rows = option_value(
        effective_folded(pool, "grid-template-rows", false),
        parent.grid_template_rows.clone(),
        None,
    );
    style.grid_auto_columns = option_value(
        effective_folded(pool, "grid-auto-columns", false),
        parent.grid_auto_columns.clone(),
        None,
    );
    style.grid_auto_rows = option_value(
        effective_folded(pool, "grid-auto-rows", false),
        parent.grid_auto_rows.clone(),
        None,
    );
    style.grid_auto_flow = match effective_folded(pool, "grid-auto-flow", false) {
        EffectiveValue::Concrete(value) => {
            let words = keyword_words(&value);
            if words.is_empty() {
                defaults.grid_auto_flow.clone()
            } else {
                words.join(" ")
            }
        }
        EffectiveValue::Inherited => parent.grid_auto_flow.clone(),
        EffectiveValue::Initial => defaults.grid_auto_flow.clone(),
    };
    style.grid_column_start = option_value(
        effective_folded(pool, "grid-column-start", false),
        parent.grid_column_start.clone(),
        None,
    );
    style.grid_column_end = option_value(
        effective_folded(pool, "grid-column-end", false),
        parent.grid_column_end.clone(),
        None,
    );
    style.grid_row_start = option_value(
        effective_folded(pool, "grid-row-start", false),
        parent.grid_row_start.clone(),
        None,
    );
    style.grid_row_end = option_value(
        effective_folded(pool, "grid-row-end", false),
        parent.grid_row_end.clone(),
        None,
    );

    // Text properties. `font-size`, `line-height` and
    // `text-align` inherit. A percentage font size
    // computes against the parent's font size and a
    // percentage line height against this element's own,
    // both to absolute lengths (spec computed values);
    // a unitless line height inherits as a number.
    let parent_font_px = font_size_px(parent.font_size.as_ref());
    style.font_size = match effective_folded(pool, "font-size", true) {
        EffectiveValue::Inherited => parent.font_size.clone(),
        EffectiveValue::Initial => None,
        EffectiveValue::Concrete(Value::Percentage(pct)) => {
            Some(Value::Length(pct / 100.0 * parent_font_px))
        }
        EffectiveValue::Concrete(value) => Some(value),
    };
    let own_font_px = font_size_px(style.font_size.as_ref());
    style.line_height = match effective_folded(pool, "line-height", true) {
        EffectiveValue::Inherited => parent.line_height.clone(),
        EffectiveValue::Initial => None,
        EffectiveValue::Concrete(Value::Percentage(pct)) => {
            Some(Value::Length(pct / 100.0 * own_font_px))
        }
        EffectiveValue::Concrete(value) => Some(value),
    };
    // `font-family`, `font-weight` and `font-style`
    // inherit (M3-57); resolution onto bundled faces
    // happens in `ResolvedStyle::text_font`.
    style.font_family = option_value(
        effective_folded(pool, "font-family", true),
        parent.font_family.clone(),
        None,
    );
    style.font_weight = option_value(
        effective_folded(pool, "font-weight", true),
        parent.font_weight.clone(),
        None,
    );
    style.font_style = option_value(
        effective_folded(pool, "font-style", true),
        parent.font_style.clone(),
        None,
    );
    style.text_align = keyword_value(
        effective_folded(pool, "text-align", true),
        parent.text_align.clone(),
        &defaults.text_align,
    );
    style.vertical_align = keyword_value(
        effective_folded(pool, "vertical-align", false),
        parent.vertical_align.clone(),
        &defaults.vertical_align,
    );

    // Painting properties (M2-14). `color` inherits;
    // background, border colours and opacity do not
    // (an explicit `inherit` still honours the parent
    // through `option_value`/`number_field`).
    style.color = option_value(
        effective_folded(pool, "color", true),
        parent.color.clone(),
        None,
    );
    style.background_color = option_value(
        effective_folded(pool, "background-color", false),
        parent.background_color.clone(),
        None,
    );
    // `background-image` longhand first, else a quoted
    // `url(…)` component of the (unexpanded) `background`
    // shorthand. `none` and other values extract nothing.
    let from_shorthand = |pool: &[DeclEntry]| match effective_folded(pool, "background", false) {
        EffectiveValue::Concrete(value) => url_from_value(&value),
        _ => None,
    };
    style.background_image = match effective_folded(pool, "background-image", false) {
        EffectiveValue::Inherited => parent.background_image.clone(),
        // A concrete longhand governs even when it extracts
        // nothing (`none`): falling back to the shorthand
        // would resurrect an image the author switched off
        // (bot round 3).
        EffectiveValue::Concrete(value) => url_from_value(&value),
        EffectiveValue::Initial => {
            if winning_entry(pool, "background-image", |_| true).is_some() {
                None // explicit `initial`/`unset`: no shorthand rescue
            } else {
                from_shorthand(pool)
            }
        }
    };
    style.border_top_color = option_value(
        effective_folded(pool, "border-top-color", false),
        parent.border_top_color.clone(),
        None,
    );
    style.border_right_color = option_value(
        effective_folded(pool, "border-right-color", false),
        parent.border_right_color.clone(),
        None,
    );
    style.border_bottom_color = option_value(
        effective_folded(pool, "border-bottom-color", false),
        parent.border_bottom_color.clone(),
        None,
    );
    style.border_left_color = option_value(
        effective_folded(pool, "border-left-color", false),
        parent.border_left_color.clone(),
        None,
    );
    style.opacity = number_field(
        effective_folded(pool, "opacity", false),
        parent.opacity,
        defaults.opacity,
    )
    .clamp(0.0, 1.0);

    style
}

// ------------------------------------------------------------
// Value helpers
// ------------------------------------------------------------

/// Expand 1, 2, 3, or 4 sides of shorthand values.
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

/// The colour component of a `border` shorthand value:
/// the first colour token (`#hex`/named colours arrive
/// as `Value::Color`, `rgb()` as a function,
/// `currentColor` as a keyword), or the initial
/// `currentColor` keyword when the shorthand carries
/// no colour.
fn extract_border_color(val: &Value) -> Value {
    for part in value_parts(val) {
        match &part {
            Value::Color(_) => return part,
            Value::Function(name, _)
                if name.eq_ignore_ascii_case("rgb") || name.eq_ignore_ascii_case("rgba") =>
            {
                return part;
            }
            Value::Keyword(kw) if kw.eq_ignore_ascii_case("currentcolor") => return part,
            _ => {}
        }
    }
    Value::Keyword("currentColor".to_string())
}

/// Extract a `url("…")` reference from a declaration value
/// (M3-52): a `url` function whose first argument is a
/// string (or bare keyword), or the first such function
/// inside a shorthand value list. `none` and every other
/// shape extract nothing.
fn url_from_value(value: &Value) -> Option<String> {
    match value {
        Value::Function(name, args) if name == "url" => match args.first() {
            Some(Value::String(url)) => Some(url.trim().to_string()),
            Some(Value::Keyword(url)) => Some(url.trim().to_string()),
            _ => None,
        },
        Value::List(parts) => parts.iter().find_map(url_from_value),
        _ => None,
    }
}

/// Convert a CSS colour value to a painting colour.
/// Handles `Value::Color` (hex and named colours,
/// resolved by the parser) and `rgb()`/`rgba()`
/// functions whose components are numbers or
/// percentages, clamped to range. Returns `None` for
/// `currentColor`, other keywords and unsupported
/// shapes; callers supply the fallback (the text
/// colour for borders, black for text, transparent
/// for backgrounds).
#[must_use]
pub fn css_color(value: &Value) -> Option<Color> {
    fn channel(value: &Value) -> Option<u8> {
        match value {
            Value::Number(n) => Some(n.round().clamp(0.0, 255.0) as u8),
            Value::Percentage(p) => Some((p / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8),
            Value::Length(n) => Some(n.round().clamp(0.0, 255.0) as u8),
            _ => None,
        }
    }
    fn alpha(value: &Value) -> Option<f32> {
        match value {
            Value::Number(n) => Some(n.clamp(0.0, 1.0)),
            Value::Percentage(p) => Some((p / 100.0).clamp(0.0, 1.0)),
            _ => None,
        }
    }
    match value {
        Value::Color(c) => Some(*c),
        Value::Function(name, args)
            if name.eq_ignore_ascii_case("rgb") || name.eq_ignore_ascii_case("rgba") =>
        {
            if args.len() < 3 {
                return None;
            }
            let r = channel(&args[0])?;
            let g = channel(&args[1])?;
            let b = channel(&args[2])?;
            let a = match args.get(3) {
                Some(v) => alpha(v)?,
                None => 1.0,
            };
            Some(Color { r, g, b, a })
        }
        _ => None,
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

/// Map `float` keywords under the left-to-right assumption:
/// `inline-start` is `left`, `inline-end` is `right`.
fn map_float_keyword(kw: &str) -> String {
    match kw {
        "inline-start" => "left".to_string(),
        "inline-end" => "right".to_string(),
        other => other.to_string(),
    }
}

/// Legacy vendor display keywords aliased to their
/// modern equivalents (the minimal vendor handling
/// documented at the top of this module).
fn display_alias(word: &str) -> &str {
    match word {
        "-webkit-flex" | "-webkit-box" => "flex",
        "-webkit-inline-flex" => "inline-flex",
        other => other,
    }
}

/// Resolve a `display` value, including the two-keyword syntax
/// (`inline flex`, `block flow-root`, …) from CSS Display 3
/// and the minimal legacy vendor aliases (`-webkit-flex`,
/// `-webkit-inline-flex`, `-webkit-box`).
fn resolve_display_value(val: &Value) -> Option<String> {
    let words = keyword_words(val);
    match words.len() {
        0 => None,
        1 => Some(display_alias(&words[0]).to_string()),
        _ => {
            let outer = words[0].as_str();
            let inner = display_alias(&words[1]).to_string();
            match inner.as_str() {
                "flow-root" => Some("flow-root".to_string()),
                "flex" | "grid" | "table" => {
                    if outer == "inline" {
                        Some(format!("inline-{inner}"))
                    } else {
                        Some(inner)
                    }
                }
                _ => Some(outer.to_string()),
            }
        }
    }
}

/// The `flex` shorthand as `(grow, shrink, basis)`:
/// `none`, `auto`, a grow factor, a basis, or
/// `<grow> <shrink>? <basis>?` in any order the parser
/// hands us (numbers are grow then shrink; the remaining
/// part is the basis).
fn flex_shorthand_parts(val: &Value) -> (f32, f32, Option<Value>) {
    let parts = value_parts(val);
    if parts.len() == 1 {
        return match &parts[0] {
            Value::Keyword(kw) if kw.eq_ignore_ascii_case("none") => {
                (0.0, 0.0, Some(Value::Keyword("auto".to_string())))
            }
            Value::Keyword(kw) if kw.eq_ignore_ascii_case("auto") => {
                (1.0, 1.0, Some(Value::Keyword("auto".to_string())))
            }
            Value::Number(n) => (n.max(0.0), 1.0, Some(Value::Percentage(0.0))),
            other => (1.0, 1.0, Some(other.clone())),
        };
    }
    let mut numbers = parts.iter().filter_map(|part| match part {
        Value::Number(n) => Some(*n),
        _ => None,
    });
    let grow = numbers.next().map_or(0.0, |n| n.max(0.0));
    let shrink = numbers.next().map_or(1.0, |n| n.max(0.0));
    let basis = parts
        .iter()
        .find(|part| !matches!(part, Value::Number(_)))
        .cloned();
    // `flex: <grow> <shrink>` with no basis component
    // means a 0% basis per the shorthand grammar.
    (grow, shrink, Some(basis.unwrap_or(Value::Percentage(0.0))))
}

/// Split value parts on a `/` separator keyword (the grid
/// shorthand separator). The CSS parser records `/` as a
/// keyword part; markers are dropped, preserving the
/// order of the line values.
fn split_on_slash(parts: &[Value]) -> Vec<Value> {
    parts
        .iter()
        .filter(|part| !matches!(part, Value::Keyword(kw) if kw == "/"))
        .cloned()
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

// ------------------------------------------------------------
// Selector matching
// ------------------------------------------------------------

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

    // 5. Pseudo-elements style generated boxes, which
    // Gyre does not create: they never match an element.
    if !compound.pseudo_elements.is_empty() {
        return false;
    }

    // 6. Pseudo-classes: structural ones are evaluated
    // against the tree; dynamic/unsupported ones never
    // match in a static resolution.
    for (name, arg) in &compound.pseudo_classes {
        if !matches_pseudo_class(dom, node_id, name, arg.as_deref()) {
            return false;
        }
    }

    true
}

/// Element siblings of `node_id` in document order,
/// optionally restricted to the same tag (`*-of-type`).
fn element_siblings(dom: &Dom, node_id: NodeId, of_type: bool) -> Vec<NodeId> {
    let tag = match dom.get_node(node_id) {
        Some(spiral_dom::Node::Element(el)) => el.tag.to_lowercase(),
        _ => return Vec::new(),
    };
    let mut siblings: Vec<NodeId> = match dom.get_parent(node_id) {
        Some(parent_id) => dom
            .get_children(parent_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|id| matches!(dom.get_node(*id), Some(spiral_dom::Node::Element(_))))
            .collect(),
        None => vec![node_id],
    };
    if of_type {
        siblings.retain(|id| {
            matches!(dom.get_node(*id), Some(spiral_dom::Node::Element(el)) if el.tag.to_lowercase() == tag)
        });
    }
    siblings
}

/// 1-based position of `node_id` in `siblings`, counting
/// from the start (`from_end == false`) or the end.
fn sibling_position(siblings: &[NodeId], node_id: NodeId, from_end: bool) -> Option<usize> {
    let pos = siblings.iter().position(|id| *id == node_id)?;
    Some(if from_end {
        siblings.len() - pos
    } else {
        pos + 1
    })
}

/// Evaluate a structural pseudo-class. The `of S`
/// selector-list form of the `nth-*` family is not
/// supported (its argument fails to parse and the
/// pseudo-class does not match).
fn matches_pseudo_class(dom: &Dom, node_id: NodeId, name: &str, arg: Option<&str>) -> bool {
    match name.to_ascii_lowercase().as_str() {
        "root" => match dom.get_parent(node_id) {
            None => true,
            Some(parent_id) => {
                !matches!(dom.get_node(parent_id), Some(spiral_dom::Node::Element(_)))
            }
        },
        "empty" => dom.get_children(node_id).is_none_or(|c| c.is_empty()),
        "first-child" => {
            sibling_position(&element_siblings(dom, node_id, false), node_id, false) == Some(1)
        }
        "last-child" => {
            sibling_position(&element_siblings(dom, node_id, false), node_id, true) == Some(1)
        }
        "only-child" => element_siblings(dom, node_id, false).len() == 1,
        "first-of-type" => {
            sibling_position(&element_siblings(dom, node_id, true), node_id, false) == Some(1)
        }
        "last-of-type" => {
            sibling_position(&element_siblings(dom, node_id, true), node_id, true) == Some(1)
        }
        "only-of-type" => element_siblings(dom, node_id, true).len() == 1,
        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
            let Some(arg) = arg else {
                return false;
            };
            let Some((a, b)) = parse_an_plus_b(arg) else {
                return false;
            };
            let of_type = name.contains("of-type");
            let from_end = name.contains("last");
            let siblings = element_siblings(dom, node_id, of_type);
            match sibling_position(&siblings, node_id, from_end) {
                Some(index) => nth_matches(a, b, index as i32),
                None => false,
            }
        }
        _ => false,
    }
}

/// Parse an `An+B` micro-syntax argument (`odd`, `even`,
/// an integer, `n`, `-n+3`, `2n+1`, …).
fn parse_an_plus_b(raw: &str) -> Option<(i32, i32)> {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    match compact.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Ok(n) = compact.parse::<i32>() {
        return Some((0, n));
    }
    let (a_part, b_part) = compact.split_once('n')?;
    let a = match a_part {
        "" | "+" => 1,
        "-" => -1,
        other => other.parse::<i32>().ok()?,
    };
    let b = if b_part.is_empty() {
        0
    } else {
        b_part.parse::<i32>().ok()?
    };
    Some((a, b))
}

/// Whether 1-based `index` satisfies `index = a*n + b`
/// for some integer `n >= 0`.
fn nth_matches(a: i32, b: i32, index: i32) -> bool {
    if a == 0 {
        return index == b;
    }
    let diff = index - b;
    diff % a == 0 && (a > 0 && diff >= 0 || a < 0 && diff <= 0)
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

    fn styled_with_origins(
        ua: Option<&str>,
        user: Option<&str>,
        author: &str,
    ) -> (Dom, NodeId, ResolvedStyle) {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let ua_sheet = ua.map(|css| spiral_fmt::parse_css(css).expect("ua css"));
        let user_sheet = user.map(|css| spiral_fmt::parse_css(css).expect("user css"));
        let author_sheet = spiral_fmt::parse_css(author).expect("author css");
        let sheets =
            CascadeStylesheets::with_origins(ua_sheet.as_ref(), user_sheet.as_ref(), &author_sheet);
        let style = ResolvedStyle::resolve_with_stylesheets(&dom, div, &sheets);
        (dom, div, style)
    }

    fn two_elements(
        css: &str,
        parent_tag: &str,
        child_tag: &str,
    ) -> (Dom, NodeId, NodeId, Stylesheet) {
        let mut dom = Dom::new();
        let parent = dom.create_element(parent_tag);
        dom.append_child(dom.root, parent).unwrap();
        let child = dom.create_element(child_tag);
        dom.append_child(parent, child).unwrap();
        let sheet = spiral_fmt::parse_css(css).expect("css parse");
        (dom, parent, child, sheet)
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

    #[test]
    fn ua_defaults_apply_by_tag() {
        let (_, _, style) = styled("");
        assert_eq!(style.display, "block");
        let mut dom = Dom::new();
        let span = dom.create_element("span");
        dom.append_child(dom.root, span).unwrap();
        let empty = Stylesheet::default();
        let style = ResolvedStyle::resolve(&dom, span, &empty);
        assert_eq!(style.display, "inline");
    }

    #[test]
    fn origin_tranches_order_normal_and_important() {
        // author normal > user normal > UA normal.
        let (_, _, style) = styled_with_origins(
            Some("div { width: 1px; }"),
            Some("div { width: 2px; }"),
            "div { width: 3px; }",
        );
        assert_eq!(style.width, Some(Value::Length(3.0)));

        let (_, _, style) = styled_with_origins(
            Some("div { width: 1px; }"),
            Some("div { width: 2px; }"),
            "div { color: red; }",
        );
        assert_eq!(style.width, Some(Value::Length(2.0)));

        // Importance reverses origins: user !important
        // beats author !important, UA !important beats both.
        let (_, _, style) = styled_with_origins(
            Some("div { width: 1px; }"),
            Some("div { width: 2px !important; }"),
            "div { width: 3px !important; }",
        );
        assert_eq!(style.width, Some(Value::Length(2.0)));

        let (_, _, style) = styled_with_origins(
            Some("div { width: 1px !important; }"),
            Some("div { width: 2px !important; }"),
            "div { width: 3px !important; }",
        );
        assert_eq!(style.width, Some(Value::Length(1.0)));
    }

    #[test]
    fn inline_style_wins_within_author_origin() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        dom.set_attribute(div, "class", "box").expect("set class");
        dom.set_attribute(div, "style", "width: 42px")
            .expect("set style");
        let sheet = spiral_fmt::parse_css(".box { width: 10px !important; }").expect("css");
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        // Author !important (selector) still beats the
        // normal inline declaration.
        assert_eq!(style.width, Some(Value::Length(10.0)));

        dom.set_attribute(div, "style", "width: 42px !important")
            .expect("set style");
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        assert_eq!(style.width, Some(Value::Length(42.0)));
    }

    #[test]
    fn inline_important_beats_layered_important() {
        // Review round 1 regression: Cascade 5 §6.1 ranks
        // element-attached styles above layers, so an inline
        // !important must beat a layered !important (the old
        // layer-first sort reversed this inside the important
        // tranche and resolved to 10px).
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        dom.set_attribute(div, "class", "box").expect("set class");
        dom.set_attribute(div, "style", "width: 42px !important")
            .expect("set style");
        let sheet =
            spiral_fmt::parse_css("@layer x { .box { width: 10px !important; } }").expect("css");
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        assert_eq!(style.width, Some(Value::Length(42.0)));

        // Normal inline also outranks layered normal.
        dom.set_attribute(div, "style", "width: 42px")
            .expect("set style");
        let sheet = spiral_fmt::parse_css("@layer x { .box { width: 10px; } }").expect("css");
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        assert_eq!(style.width, Some(Value::Length(42.0)));
    }

    #[test]
    fn inline_style_recovers_from_bad_declaration() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        dom.set_attribute(div, "style", "width: 7px; : broken; height: 9px")
            .expect("set style");
        let sheet = Stylesheet::default();
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        assert_eq!(style.width, Some(Value::Length(7.0)));
        assert_eq!(style.height, Some(Value::Length(9.0)));
    }

    #[test]
    fn shorthand_and_longhand_order_by_source() {
        // Later declaration wins, whichever form it takes.
        let (_, _, style) = styled("div { margin: 10px; margin-top: 3px; }");
        assert_eq!(style.margin_top, Value::Length(3.0));
        assert_eq!(style.margin_right, Value::Length(10.0));

        let (_, _, style) = styled("div { margin-top: 3px; margin: 10px; }");
        assert_eq!(style.margin_top, Value::Length(10.0));

        let (_, _, style) = styled("div { flex-grow: 5; flex: 1; }");
        assert_eq!(style.flex_grow, 1.0);
        let (_, _, style) = styled("div { flex: 1; flex-grow: 5; }");
        assert_eq!(style.flex_grow, 5.0);
    }

    #[test]
    fn layers_order_normal_and_reverse_for_important() {
        // Later-declared layer wins (normal), even
        // against higher specificity in the earlier one.
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        dom.set_attribute(div, "class", "box").expect("class");
        let sheet = spiral_fmt::parse_css(
            "@layer a { .box { width: 1px; } } @layer b { div { width: 2px; } }",
        )
        .expect("css");
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        assert_eq!(style.width, Some(Value::Length(2.0)));

        // Unlayered normal beats layered normal.
        let sheet = spiral_fmt::parse_css("@layer a { .box { width: 1px; } } div { width: 3px; }")
            .expect("css");
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        assert_eq!(style.width, Some(Value::Length(3.0)));

        // Important reverses layers: earlier layer wins,
        // and unlayered important is weakest of all.
        let sheet = spiral_fmt::parse_css(
            "@layer a { div { width: 1px !important; } } \
             @layer b { div { width: 2px !important; } } div { width: 3px !important; }",
        )
        .expect("css");
        let style = ResolvedStyle::resolve(&dom, div, &sheet);
        assert_eq!(style.width, Some(Value::Length(1.0)));
    }

    #[test]
    fn layer_statement_registers_order() {
        let (_, _, style) = styled(
            "@layer b, a; @layer a { div { width: 1px; } } @layer b { div { width: 2px; } }",
        );
        // `b` was declared first by the statement, so
        // `a` is the later (stronger) layer.
        assert_eq!(style.width, Some(Value::Length(1.0)));
    }

    #[test]
    fn css_wide_keywords_apply() {
        let (dom, parent, child, sheet) = two_elements(
            "div { width: 50px; text-align: right; } \
             p { width: inherit; text-align: unset; margin-top: unset; }",
            "div",
            "p",
        );
        let style = ResolvedStyle::resolve(&dom, child, &sheet);
        assert_eq!(style.width, Some(Value::Length(50.0)));
        assert_eq!(style.text_align, "right");
        assert_eq!(style.margin_top, Value::Length(0.0));
        let _ = parent;

        let (_, _, style) = styled("div { text-align: center; } div { text-align: initial; }");
        assert_eq!(style.text_align, "");

        // revert rolls back to the user origin.
        let (_, _, style) = styled_with_origins(
            Some("div { width: 1px; }"),
            Some("div { width: 5px; }"),
            "div { width: revert; }",
        );
        assert_eq!(style.width, Some(Value::Length(5.0)));
    }

    #[test]
    fn font_properties_inherit_as_computed_values() {
        let (dom, _, child, sheet) = two_elements(
            "div { font-size: 200%; line-height: 150%; } p { font-size: 50%; }",
            "div",
            "p",
        );
        let parent_style = ResolvedStyle::resolve(&dom, dom.get_parent(child).unwrap(), &sheet);
        // 200% of the 16px initial root size, computed
        // where declared; line-height % likewise absolute.
        assert_eq!(parent_style.font_size, Some(Value::Length(32.0)));
        assert_eq!(parent_style.line_height, Some(Value::Length(48.0)));

        let child_style = ResolvedStyle::resolve(&dom, child, &sheet);
        // 50% of the parent's computed 32px — not of 16px
        // again, and not the specified percentage.
        assert_eq!(child_style.font_size, Some(Value::Length(16.0)));
        // Inherited line-height is the parent's computed
        // length, not re-percentaged on the child.
        assert_eq!(child_style.line_height, Some(Value::Length(48.0)));
    }

    #[test]
    fn unitless_line_height_inherits_as_number() {
        let (dom, _, child, sheet) = two_elements("div { line-height: 1.5; }", "div", "p");
        let style = ResolvedStyle::resolve(&dom, child, &sheet);
        assert_eq!(style.line_height, Some(Value::Number(1.5)));
    }

    #[test]
    fn var_substitution_fallback_and_undefined() {
        let (_, _, style) = styled(
            "div { --w: 12px; width: var(--w); height: var(--missing, 3px); \
             margin-top: var(--missing); }",
        );
        assert_eq!(style.width, Some(Value::Length(12.0)));
        assert_eq!(style.height, Some(Value::Length(3.0)));
        // Undefined without fallback: invalid at
        // computed-value time, so `unset` -> initial 0.
        assert_eq!(style.margin_top, Value::Length(0.0));
    }

    #[test]
    fn var_fallback_can_reference_other_vars() {
        let (_, _, style) = styled("div { --a: 4px; width: var(--missing, var(--a)); }");
        assert_eq!(style.width, Some(Value::Length(4.0)));
    }

    #[test]
    fn custom_properties_inherit_and_resolve_at_declaration_site() {
        let (dom, _, child, sheet) = two_elements(
            "div { --base: 10px; --derived: var(--base); } \
             p { --base: 99px; width: var(--derived); height: var(--base); }",
            "div",
            "p",
        );
        let style = ResolvedStyle::resolve(&dom, child, &sheet);
        // --derived computed on the parent, where --base
        // was 10px; the child's own --base does not
        // re-resolve the inherited custom property.
        assert_eq!(style.width, Some(Value::Length(10.0)));
        assert_eq!(style.height, Some(Value::Length(99.0)));
    }

    #[test]
    fn custom_properties_are_case_sensitive() {
        let (_, _, style) =
            styled("div { --Gap: 3px; --gap: 9px; width: var(--Gap); height: var(--gap); }");
        assert_eq!(style.width, Some(Value::Length(3.0)));
        assert_eq!(style.height, Some(Value::Length(9.0)));
    }

    #[test]
    fn cyclic_custom_properties_are_guaranteed_invalid() {
        let (_, _, style) = styled(
            "div { --a: var(--b); --b: var(--a); \
             width: var(--a, 6px); height: var(--a); }",
        );
        // The cyclic property is guaranteed-invalid, so
        // the use-site fallback applies; without a
        // fallback the property is unset.
        assert_eq!(style.width, Some(Value::Length(6.0)));
        assert_eq!(style.height, None);
    }

    #[test]
    fn var_in_shorthand_expands_after_substitution() {
        let (_, _, style) = styled("div { --m: 1px 2px; margin: var(--m); }");
        assert_eq!(style.margin_top, Value::Length(1.0));
        assert_eq!(style.margin_right, Value::Length(2.0));
        assert_eq!(style.margin_bottom, Value::Length(1.0));
        assert_eq!(style.margin_left, Value::Length(2.0));
    }

    #[test]
    fn calc_folds_homogeneous_values() {
        let (_, _, style) = styled(
            "div { width: calc(10px + 5px * 2); height: calc(50% - 10%); \
             margin-top: calc((10px + 5px) * 2); padding-left: min(12px, 4px); \
             padding-right: clamp(5px, 20px, 8px); }",
        );
        assert_eq!(style.width, Some(Value::Length(20.0)));
        assert_eq!(style.height, Some(Value::Percentage(40.0)));
        assert_eq!(style.margin_top, Value::Length(30.0));
        assert_eq!(style.padding_left, Value::Length(4.0));
        assert_eq!(style.padding_right, Value::Length(8.0));

        let (_, _, style) = styled("div { width: calc(100px / 4); }");
        assert_eq!(style.width, Some(Value::Length(25.0)));
    }

    #[test]
    fn calc_with_var_folds_after_substitution() {
        let (_, _, style) = styled("div { --w: 20px; width: calc(var(--w) + 10px); }");
        assert_eq!(style.width, Some(Value::Length(30.0)));
    }

    #[test]
    fn calc_invalid_is_unset() {
        // Mixed length/percentage cannot fold without a
        // containing block; division by zero is invalid.
        let (_, _, style) = styled("div { width: calc(50% - 10px); height: calc(10px / 0); }");
        assert_eq!(style.width, None);
        assert_eq!(style.height, None);
    }

    #[test]
    fn structural_pseudo_classes_match() {
        let mut dom = Dom::new();
        let root = dom.create_element("div");
        dom.append_child(dom.root, root).unwrap();
        let mut children = Vec::new();
        for _ in 0..3 {
            let p = dom.create_element("p");
            dom.append_child(root, p).unwrap();
            children.push(p);
        }
        let sheet = spiral_fmt::parse_css(
            ":root { --gap: 7px; } \
             p:first-child { width: var(--gap); } \
             p:nth-child(2n) { height: 2px; } \
             p:last-of-type { margin-top: 1px; }",
        )
        .expect("css");
        let first = ResolvedStyle::resolve(&dom, children[0], &sheet);
        assert_eq!(first.width, Some(Value::Length(7.0)));
        assert_eq!(first.height, None);
        let second = ResolvedStyle::resolve(&dom, children[1], &sheet);
        assert_eq!(second.width, None);
        assert_eq!(second.height, Some(Value::Length(2.0)));
        let third = ResolvedStyle::resolve(&dom, children[2], &sheet);
        assert_eq!(third.margin_top, Value::Length(1.0));
    }

    #[test]
    fn dynamic_and_pseudo_element_selectors_do_not_match_elements() {
        let (_, _, style) = styled("div:hover { width: 1px; } div::before { height: 2px; }");
        assert_eq!(style.width, None);
        assert_eq!(style.height, None);
    }

    #[test]
    fn revert_layer_rolls_back_within_origin() {
        let (_, _, style) = styled(
            "@layer a { div { width: 1px; } } \
             @layer b { div { width: 2px; width: revert-layer; } }",
        );
        assert_eq!(style.width, Some(Value::Length(1.0)));
    }

    #[test]
    fn anonymous_layers_order_by_appearance() {
        let (_, _, style) = styled("@layer { div { width: 1px; } } @layer { div { width: 2px; } }");
        assert_eq!(style.width, Some(Value::Length(2.0)));
    }

    #[test]
    fn media_rules_are_not_evaluated() {
        // Style resolution has no media context, so
        // @media contents never apply (documented subset).
        let (_, _, style) = styled("@media screen { div { width: 5px; } }");
        assert_eq!(style.width, None);
    }

    #[test]
    fn vendor_aliases_apply_minimally() {
        let (_, _, style) = styled(
            "div { -webkit-flex-direction: column; display: -webkit-flex; \
             position: -webkit-sticky; }",
        );
        assert_eq!(style.flex_direction, "column");
        assert_eq!(style.display, "flex");
        assert_eq!(style.position, "sticky");
    }

    #[test]
    fn colours_and_opacity_resolve() {
        let (_, _, style) =
            styled("div { color: #ff0000; background-color: rgb(0, 128, 255); opacity: 0.5; }");
        assert_eq!(
            style.color.as_ref().and_then(css_color),
            Some(Color {
                r: 255,
                g: 0,
                b: 0,
                a: 1.0
            })
        );
        assert_eq!(
            style.background_color.as_ref().and_then(css_color),
            Some(Color {
                r: 0,
                g: 128,
                b: 255,
                a: 1.0
            })
        );
        assert_eq!(style.opacity, 0.5);
    }

    #[test]
    fn background_image_url_is_extracted() {
        // Quoted url() in the longhand (M3-52).
        let (_, _, style) = styled("div { background-image: url(\"/x.png\"); }");
        assert_eq!(style.background_image.as_deref(), Some("/x.png"));
        // Quoted url() inside the `background` shorthand.
        let (_, _, style) = styled("div { background: url(\"/y.png\") red; }");
        assert_eq!(style.background_image.as_deref(), Some("/y.png"));
        // `none` and absence extract nothing.
        let (_, _, style) = styled("div { background-image: none; }");
        assert_eq!(style.background_image, None);
        // A concrete `none` longhand governs over the
        // shorthand instead of falling back to its url.
        let (_, _, style) = styled("div { background: url(\"/y.png\"); background-image: none; }");
        assert_eq!(style.background_image, None);
        let (_, _, style) = styled("div { color: red; }");
        assert_eq!(style.background_image, None);
    }

    #[test]
    fn color_inherits_background_does_not() {
        let (dom, _, child, sheet) = two_elements(
            "div { color: red; background-color: blue; opacity: 0.25; }",
            "div",
            "p",
        );
        let style = ResolvedStyle::resolve(&dom, child, &sheet);
        // `color` inherits; `background-color` and
        // `opacity` take their initial values.
        assert_eq!(
            style.color.as_ref().and_then(css_color),
            Some(Color {
                r: 255,
                g: 0,
                b: 0,
                a: 1.0
            })
        );
        assert_eq!(style.background_color, None);
        assert_eq!(style.opacity, 1.0);
    }

    #[test]
    fn border_colour_from_shorthands() {
        let (_, _, style) = styled("div { border: 2px solid #00ff00; }");
        assert_eq!(style.border_top_width, Value::Length(2.0));
        for side in [
            BorderSide::Top,
            BorderSide::Right,
            BorderSide::Bottom,
            BorderSide::Left,
        ] {
            assert_eq!(
                style.border_color(side).as_ref().and_then(css_color),
                Some(Color {
                    r: 0,
                    g: 255,
                    b: 0,
                    a: 1.0
                }),
                "side {side:?}"
            );
        }

        let (_, _, style) = styled("div { border-color: red blue; }");
        assert_eq!(
            style
                .border_color(BorderSide::Top)
                .as_ref()
                .and_then(css_color),
            Some(Color {
                r: 255,
                g: 0,
                b: 0,
                a: 1.0
            })
        );
        assert_eq!(
            style
                .border_color(BorderSide::Right)
                .as_ref()
                .and_then(css_color),
            Some(Color {
                r: 0,
                g: 0,
                b: 255,
                a: 1.0
            })
        );

        // A later `border` shorthand without a colour
        // token resets the colour to `currentColor`,
        // which `css_color` reports as unresolved.
        let (_, _, style) = styled("div { border-top-color: red; } div { border: 3px solid; }");
        assert_eq!(style.border_top_width, Value::Length(3.0));
        assert_eq!(
            style
                .border_color(BorderSide::Top)
                .as_ref()
                .and_then(css_color),
            None
        );
    }

    #[test]
    fn opacity_is_clamped() {
        let (_, _, style) = styled("div { opacity: 2; }");
        assert_eq!(style.opacity, 1.0);
        let (_, _, style) = styled("div { opacity: -1; }");
        assert_eq!(style.opacity, 0.0);
    }

    #[test]
    fn css_color_conversions() {
        assert_eq!(
            css_color(&Value::Function(
                "rgb".to_string(),
                vec![
                    Value::Percentage(100.0),
                    Value::Number(0.0),
                    Value::Number(128.0),
                ]
            )),
            Some(Color {
                r: 255,
                g: 0,
                b: 128,
                a: 1.0
            })
        );
        assert_eq!(
            css_color(&Value::Function(
                "rgba".to_string(),
                vec![
                    Value::Number(300.0),
                    Value::Number(0.0),
                    Value::Number(0.0),
                    Value::Percentage(50.0),
                ]
            )),
            Some(Color {
                r: 255,
                g: 0,
                b: 0,
                a: 0.5
            })
        );
        assert_eq!(css_color(&Value::Keyword("currentColor".to_string())), None);
        assert_eq!(css_color(&Value::Keyword("solid".to_string())), None);
        assert_eq!(
            css_color(&Value::Function(
                "rgb".to_string(),
                vec![Value::Number(1.0)]
            )),
            None
        );
    }

    #[test]
    fn font_size_px_defaults_and_lengths() {
        let (_, _, style) = styled("");
        assert_eq!(style.font_size_px(), 16.0);
        let (_, _, style) = styled("div { font-size: 20px; }");
        assert_eq!(style.font_size_px(), 20.0);
    }

    #[test]
    fn html_defaults() {
        fn boxed(node: &crate::LayoutNode, id: NodeId) -> Option<&crate::LayoutNode> {
            if node.node_id == id {
                return Some(node);
            }
            node.children.iter().find_map(|child| boxed(child, id))
        }

        let dom = spiral_fmt::parse_html(
            "<html><head><title>Title</title><style>p { color: red }</style>\
             <script>let a;</script></head>\
             <body><h1>Heading</h1><p>Paragraph</p></body></html>",
        )
        .expect("html parse");
        let sheet = spiral_fmt::parse_css("").expect("css parse");
        let layout = crate::LayoutEngine::new(800.0, 600.0)
            .layout(&dom, &sheet)
            .expect("layout");
        let by_tag = |tag: &str| {
            let found = dom.descendants_by_tag(dom.root, tag);
            *found.first().unwrap_or_else(|| panic!("no <{tag}>"))
        };

        let heading = &boxed(&layout, by_tag("h1")).expect("h1 box").box_model;
        let paragraph = &boxed(&layout, by_tag("p")).expect("p box").box_model;
        assert_eq!(heading.content.x, paragraph.content.x);
        assert!(paragraph.content.y >= heading.content.y + heading.content.height);
        for tag in ["head", "title", "style", "script"] {
            assert!(boxed(&layout, by_tag(tag)).is_none(), "<{tag}> laid out");
        }

        // The stylesheet and the fallback for a non-keyword
        // `display` value agree.
        let invalid = spiral_fmt::parse_css("* { display: 1px; }").expect("css parse");
        let blocks = BLOCK_TAGS.iter().map(|tag| (*tag, "block"));
        let hidden = HIDDEN_TAGS.iter().map(|tag| (*tag, "none"));
        for (tag, display) in blocks.chain(hidden).chain([("span", "inline")]) {
            let mut dom = Dom::new();
            let node = dom.create_element(tag);
            dom.append_child(dom.root, node).unwrap();
            for sheet in [&sheet, &invalid] {
                let style = ResolvedStyle::resolve(&dom, node, sheet);
                assert_eq!(style.display, display, "<{tag}>");
            }
        }
    }
}
