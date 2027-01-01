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
//!   consumes (`font-size`, `line-height`, `text-align`,
//!   `white-space`)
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
//! `@supports`, …) are not evaluated by style resolution
//! itself, which has no media or supports context:
//! `LayoutEngine` evaluates `@media`/`@supports` against
//! its viewport before layout and splices the surviving
//! rules in place (M3-13, `evaluate_conditional_rules`),
//! so resolution proper never sees them. Pseudo-classes
//! are structural only (`:root`, `:first-child`,
//! `:last-child`, `:only-child`, the `nth-*` family,
//! `:empty`), plus the functional `:not()` / `:is()` /
//! `:where()` selector-list pseudo-classes (M3-13);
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
use std::rc::Rc;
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
    /// `white-space` keyword (inherited; `normal` is the
    /// initial value). One of `normal`, `nowrap`, `pre`,
    /// `pre-wrap`, `pre-line` or `break-spaces`; layout
    /// consumes it in `measure`/`inline`.
    pub white_space: String,
    /// `vertical-align` keyword (`baseline` when unspecified);
    /// length/percentage offsets are not retained.
    pub vertical_align: String,
    /// `color` value. Inherited; `None` is the initial
    /// value, which painting renders as black.
    pub color: Option<Value>,
    /// `background-color` value. Not inherited; `None`
    /// initial is transparent.
    pub background_color: Option<Value>,
    /// `background-image` URL reference, extracted from
    /// a `url("…")` or unquoted `url(…)` in the longhand
    /// or the `background` shorthand (M3-52; unquoted
    /// forms tokenise since M3-78). Not inherited.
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
    /// `z-index` integer (`None` is `auto`; not
    /// inherited, initial `auto`). Paint consumes it
    /// for stacking order (M3-78); layout reads it for
    /// nothing (positioning already resolved).
    pub z_index: Option<i32>,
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
            white_space: "normal".to_string(),
            vertical_align: "baseline".to_string(),
            color: None,
            background_color: None,
            background_image: None,
            border_top_color: None,
            border_right_color: None,
            border_bottom_color: None,
            border_left_color: None,
            opacity: 1.0,
            z_index: None,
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
        // One-off resolution: a throwaway cache still
        // resolves the ancestor chain iteratively and
        // shares each ancestor once within the call.
        // Pass-long callers use [`StyleCache`] directly.
        StyleCache::with_stylesheets(*sheets).resolve(dom, node_id)
    }
}

/// Return a copy of `dom` with every element's inline `style`
/// attribute removed (M3-64). Style resolution reads the inline
/// style tranche from the DOM attribute in both layout and
/// paint, so a render pass whose document policy refuses inline
/// style attributes (`style-src-attr`) prepares a filtered view
/// with this helper before passing it to either pass. The live
/// DOM is untouched, and callers with no document CSP do not
/// filter, so attributes apply exactly as before.
#[must_use]
pub fn without_inline_style_attributes(dom: &Dom) -> Dom {
    let mut filtered = dom.clone();
    let ids: Vec<NodeId> = dom.descendants(dom.root).map(|(id, _)| id).collect();
    for id in ids {
        let keys: Vec<String> = dom
            .get_attributes(id)
            .map(|attrs| {
                attrs
                    .iter()
                    .filter(|(name, _)| name.eq_ignore_ascii_case("style"))
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default();
        for key in keys {
            filtered.remove_attribute(id, &key);
        }
    }
    filtered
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

/// Memoised style resolution for one pass over a DOM
/// (M3-86): each node's computed style — including its
/// inherited values and custom properties — is calculated
/// once and shared by every later query in the pass,
/// instead of re-walking the ancestor chain and
/// re-matching every stylesheet rule per query.
///
/// The DOM and the stylesheets must not change while a
/// cache is in use: entries are keyed by node id alone,
/// so a mutation after a node was resolved would serve
/// the pre-mutation style. Layout and paint construct
/// one cache per pass over the immutable snapshot they
/// were handed; single-node callers that cannot
/// guarantee that keep using [`ResolvedStyle::resolve`].
/// Ancestor chains are resolved iteratively (root
/// first), so deep documents cannot overflow the stack
/// through style resolution.
#[derive(Debug, Clone)]
pub struct StyleCache<'a> {
    sheets: CascadeStylesheets<'a>,
    entries: HashMap<NodeId, ComputedStyle>,
}

impl<'a> StyleCache<'a> {
    /// A cache resolving exactly as [`ResolvedStyle::resolve`]
    /// does: Spiral's built-in user-agent stylesheet beneath
    /// `author`, with the inline `style` attribute in the
    /// author origin.
    #[must_use]
    pub fn new(author: &'a Stylesheet) -> Self {
        Self::with_stylesheets(CascadeStylesheets {
            user_agent: Some(builtin_user_agent_stylesheet()),
            user: None,
            author,
        })
    }

    /// A cache resolving against explicit UA, user and
    /// author stylesheets (see
    /// [`ResolvedStyle::resolve_with_stylesheets`]).
    #[must_use]
    pub(crate) fn with_stylesheets(sheets: CascadeStylesheets<'a>) -> Self {
        Self {
            sheets,
            entries: HashMap::new(),
        }
    }

    /// The computed style for `node_id`, reusing entries
    /// resolved earlier in this pass.
    #[must_use]
    pub fn resolve(&mut self, dom: &Dom, node_id: NodeId) -> ResolvedStyle {
        self.computed(dom, node_id).style
    }

    /// The full computed style (including the custom
    /// property environment descendants inherit) for
    /// `node_id`.
    #[must_use]
    pub(crate) fn computed(&mut self, dom: &Dom, node_id: NodeId) -> ComputedStyle {
        compute_cached(dom, node_id, &self.sheets, &mut self.entries)
    }
}

/// Pass cache owning a clone of the author stylesheet
/// (M3-86): the layout pass threads one through
/// `LayoutCtx`, whose lifetime must stay covariant over
/// the borrowed stylesheet — an interior-mutable cache
/// borrowing the sheet would make the context invariant
/// and break every formatter input. Cloning the sheet
/// once per layout pass is the price; resolution results
/// are identical to [`StyleCache::new`] over the same
/// sheet (built-in UA beneath the cloned author sheet).
#[derive(Debug, Clone)]
pub(crate) struct OwnedStyleCache {
    author: Stylesheet,
    entries: HashMap<NodeId, ComputedStyle>,
}

impl OwnedStyleCache {
    /// An owned cache resolving as [`StyleCache::new`]
    /// over a clone of `author`.
    #[must_use]
    pub(crate) fn new(author: &Stylesheet) -> Self {
        Self {
            author: author.clone(),
            entries: HashMap::new(),
        }
    }

    /// The computed style for `node_id`, reusing entries
    /// resolved earlier in this pass.
    #[must_use]
    pub(crate) fn resolve(&mut self, dom: &Dom, node_id: NodeId) -> ResolvedStyle {
        self.computed(dom, node_id).style
    }

    /// The full computed style for `node_id` (see
    /// [`StyleCache::computed`]).
    #[must_use]
    pub(crate) fn computed(&mut self, dom: &Dom, node_id: NodeId) -> ComputedStyle {
        let sheets = CascadeStylesheets {
            user_agent: Some(builtin_user_agent_stylesheet()),
            user: None,
            author: &self.author,
        };
        compute_cached(dom, node_id, &sheets, &mut self.entries)
    }
}

/// Shared interior-mutable owned-cache handle for the
/// layout passes, whose helpers borrow their context
/// immutably. Lifetime-free (the cache owns its sheet),
/// so `LayoutCtx<'a>` stays covariant over `'a`.
pub(crate) type StyleResolver = std::rc::Rc<std::cell::RefCell<OwnedStyleCache>>;

/// Fold the uncached ancestor chain for `node_id` into
/// `entries`, root first, and return its computed style.
fn compute_cached(
    dom: &Dom,
    node_id: NodeId,
    sheets: &CascadeStylesheets<'_>,
    entries: &mut HashMap<NodeId, ComputedStyle>,
) -> ComputedStyle {
    if let Some(cached) = entries.get(&node_id) {
        return cached.clone();
    }
    // Collect the uncached ancestor chain segment,
    // stopping at a cached ancestor (whose computed
    // style seeds the fold) or at a non-element node
    // (which computes to the default style without
    // consulting its own parent, as the recursive
    // original did).
    let mut chain: Vec<NodeId> = Vec::new();
    let mut parent: Option<ComputedStyle> = None;
    let mut cursor = Some(node_id);
    while let Some(id) = cursor {
        if let Some(cached) = entries.get(&id) {
            parent = Some(cached.clone());
            break;
        }
        chain.push(id);
        if !matches!(dom.get_node(id), Some(spiral_dom::Node::Element(_))) {
            break;
        }
        cursor = dom.get_parent(id);
    }
    // Fold root-first so every node's parent entry is
    // ready; the last fold is `node_id` itself.
    for &id in chain.iter().rev() {
        let computed = compute_one(dom, id, sheets, parent.as_ref());
        entries.insert(id, computed.clone());
        parent = Some(computed);
    }
    parent.unwrap_or_else(|| ComputedStyle {
        style: ResolvedStyle::default(),
        custom: Rc::new(HashMap::new()),
    })
}

/// Tags that are `display: block` by default (HTML Standard
/// §15.3.2–15.3.3, §15.3.6–15.3.7, §15.3.12: the page, flow
/// content, sections and headings, lists, and `fieldset`).
const BLOCK_TAGS: &[&str] = &[
    "html",
    "body",
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "legend",
    "listing",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "plaintext",
    "pre",
    "search",
    "section",
    "summary",
    "ul",
    "xmp",
];

/// Table-internal tags and their default `display` (HTML
/// Standard §15.3.8). Gyre has no table formatter yet, so
/// these format as block containers inside their parents;
/// the values still resolve so author sheets see the
/// standard defaults and the tags are not inline.
const TABLE_DISPLAY_TAGS: &[(&str, &str)] = &[
    ("table", "table"),
    ("caption", "table-caption"),
    ("colgroup", "table-column-group"),
    ("col", "table-column"),
    ("thead", "table-header-group"),
    ("tbody", "table-row-group"),
    ("tfoot", "table-footer-group"),
    ("tr", "table-row"),
    ("td", "table-cell"),
    ("th", "table-cell"),
];

/// Tags HTML never displays: `display: none` by default.
const HIDDEN_TAGS: &[&str] = &[
    "area", "base", "basefont", "datalist", "head", "link", "meta", "noembed", "noframes", "param",
    "rp", "script", "style", "template", "title",
];

/// The built-in UA stylesheet: the HTML Standard's
/// suggested default rendering (§15.3) for the elements
/// Gyre can lay out, expressed as rules so author and user
/// sheets override it through the ordinary cascade.
///
/// Font sizes and margins in the standard are stated in
/// `em`, but `spiral-fmt`'s value parser drops `em`/`rem`
/// units to bare numbers (the M3-78 backlog: carrying units
/// to computed-value time), so `em` here would compute as
/// pixels of the bare number. The sheet therefore uses
/// percentages for the heading font sizes relative to the
/// parent's size (which the cascade computes correctly)
/// and pixel equivalents of the standard's `em` margins at
/// each element's default font size (1em = 16px at the
/// initial size): correct at default sizes, and they do
/// not scale with an author-changed `font-size` until
/// units are carried through (M3-78).
fn builtin_user_agent_stylesheet() -> &'static Stylesheet {
    static UA: OnceLock<Stylesheet> = OnceLock::new();
    UA.get_or_init(|| {
        let table_display = TABLE_DISPLAY_TAGS
            .iter()
            .map(|(tag, display)| format!("{tag} {{ display: {display}; }}"))
            .collect::<Vec<_>>()
            .join("\n");
        let css = format!(
            "* {{ display: inline; }}\n\
             {blocks} {{ display: block; }}\n\
             li {{ display: list-item; }}\n\
             {table_display}\n\
             input, button, select, textarea {{ display: inline-block; }}\n\
             {hidden} {{ display: none; }}\n\
             dialog:not([open]) {{ display: none; }}\n\
             body {{ margin-top: 8px; margin-right: 8px; margin-bottom: 8px; margin-left: 8px; }}\n\
             blockquote, figure, listing, p, plaintext, pre, xmp \
             {{ margin-top: 16px; margin-bottom: 16px; }}\n\
             blockquote, figure {{ margin-left: 40px; margin-right: 40px; }}\n\
             dir, dl, menu, ol, ul \
             {{ margin-top: 16px; margin-bottom: 16px; }}\n\
             dir, menu, ol, ul {{ padding-left: 40px; }}\n\
             :is(dir, dl, menu, ol, ul) :is(dir, dl, menu, ol, ul) \
             {{ margin-top: 0px; margin-bottom: 0px; }}\n\
             dd {{ margin-left: 40px; }}\n\
             h1 {{ font-size: 200%; margin-top: 21.44px; margin-bottom: 21.44px; }}\n\
             h2 {{ font-size: 150%; margin-top: 19.92px; margin-bottom: 19.92px; }}\n\
             h3 {{ font-size: 117%; margin-top: 18.72px; margin-bottom: 18.72px; }}\n\
             h4 {{ font-size: 100%; margin-top: 21.28px; margin-bottom: 21.28px; }}\n\
             h5 {{ font-size: 83%; margin-top: 22.18px; margin-bottom: 22.18px; }}\n\
             h6 {{ font-size: 67%; margin-top: 24.98px; margin-bottom: 24.98px; }}\n\
             hr \
             {{ color: gray; border-width: 1px; overflow: hidden; \
                margin-top: 8px; margin-bottom: 8px; \
                margin-left: auto; margin-right: auto; }}\n\
             fieldset \
             {{ margin-left: 2px; margin-right: 2px; \
                padding-top: 5.6px; padding-bottom: 10px; \
                padding-left: 12px; padding-right: 12px; \
                border-width: 2px; }}\n\
             legend {{ padding-left: 2px; padding-right: 2px; }}\n\
             table {{ box-sizing: border-box; }}\n\
             caption {{ text-align: center; }}\n\
             td, th {{ padding: 1px; }}\n\
             center {{ text-align: center; }}",
            blocks = BLOCK_TAGS.join(", "),
            hidden = HIDDEN_TAGS.join(", "),
        );
        // UA text defaults (overridable like any UA rule):
        // emphasis and headings are bold/italic, pre-like
        // elements monospace with preserved whitespace
        // (HTML Standard §15.3.3–15.3.4, §15.3.10).
        let css = format!(
            "{css} strong, b, h1, h2, h3, h4, h5, h6, th {{ font-weight: bold; }} \
             em, i, dfn, cite, var, address {{ font-style: italic; }} \
             code, kbd, samp, tt {{ font-family: monospace; }} \
             listing, plaintext, pre, xmp \
             {{ font-family: monospace; white-space: pre; }} \
             textarea {{ white-space: pre-wrap; }} \
             nobr {{ white-space: nowrap; }} \
             big {{ font-size: larger; }} \
             small {{ font-size: smaller; }} \
             sub {{ vertical-align: sub; font-size: smaller; line-height: normal; }} \
             sup {{ vertical-align: super; font-size: smaller; line-height: normal; }} \
             mark {{ background-color: yellow; color: black; }}"
        );
        spiral_fmt::parse_css(&css).expect("built-in UA stylesheet must parse")
    })
}

/// Default `display` by tag, mirroring the built-in UA
/// stylesheet. Used only as a last resort when a `display`
/// value reaches style assembly unresolved (invalid
/// declarations are dropped before that point; see
/// `push_expanded`).
fn tag_default_display(tag: &str) -> &'static str {
    let is_tag = |known: &&str| known.eq_ignore_ascii_case(tag);
    if BLOCK_TAGS.iter().any(is_tag) {
        "block"
    } else if HIDDEN_TAGS.iter().any(is_tag) {
        "none"
    } else if tag.eq_ignore_ascii_case("li") {
        "list-item"
    } else if tag.eq_ignore_ascii_case("input")
        || tag.eq_ignore_ascii_case("button")
        || tag.eq_ignore_ascii_case("select")
        || tag.eq_ignore_ascii_case("textarea")
    {
        "inline-block"
    } else if let Some((_, display)) = TABLE_DISPLAY_TAGS
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(tag))
    {
        display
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
    if kw.eq_ignore_ascii_case("inherit") {
        Some(WideKeyword::Inherit)
    } else if kw.eq_ignore_ascii_case("initial") {
        Some(WideKeyword::Initial)
    } else if kw.eq_ignore_ascii_case("unset") {
        Some(WideKeyword::Unset)
    } else if kw.eq_ignore_ascii_case("revert") {
        Some(WideKeyword::Revert)
    } else if kw.eq_ignore_ascii_case("revert-layer") {
        Some(WideKeyword::RevertLayer)
    } else {
        None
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
    "z-index",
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
    "white-space",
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

/// Whether `name` is one of the shorthands this engine
/// expands. Allocation-free companion to
/// [`shorthand_longhands`], used on the per-element hot path.
fn is_shorthand(name: &str) -> bool {
    matches!(
        name,
        "margin"
            | "padding"
            | "border-width"
            | "border-color"
            | "border"
            | "overflow"
            | "flex-flow"
            | "flex"
            | "gap"
            | "grid-column"
            | "grid-row"
            | "grid-area"
    )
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
    if !name.starts_with("--") && contains_var(&decl.value) && is_shorthand(&name) {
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
        // CSS drops an invalid declaration at parse time,
        // so an unknown `display`/`white-space` keyword
        // never enters the cascade and an earlier valid
        // declaration still wins. The `var()` exception
        // is handled in `prepare_regular_pool`:
        // a substitution that lands on an invalid keyword
        // is invalid at computed-value time and behaves
        // as `unset` there.
        if matches!(longhand.as_str(), "display" | "white-space")
            && !contains_var(&value)
            && wide_keyword(&value).is_none()
            && !valid_keyword_value(&longhand, &value)
        {
            continue;
        }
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
// Conditional group rules: @media / @supports (M3-13)
// ------------------------------------------------------------

/// The media context layout evaluates `@media` against:
/// a screen medium at the layout viewport size. Style
/// resolution itself (`resolve`) has no viewport, so
/// `LayoutEngine` bakes conditional rules against this
/// context before laying out; see
/// `evaluate_conditional_rules`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MediaContext {
    width: f32,
    height: f32,
}

impl MediaContext {
    /// A screen context at `width` x `height` CSS pixels.
    /// Non-finite or non-positive dimensions become 0 (no
    /// width or height feature can match them).
    pub(crate) fn from_viewport(width: f32, height: f32) -> Self {
        Self {
            width: if width.is_finite() && width > 0.0 {
                width
            } else {
                0.0
            },
            height: if height.is_finite() && height > 0.0 {
                height
            } else {
                0.0
            },
        }
    }
}

/// Whether any rule in the list is, or contains, a
/// conditional group rule. `LayoutEngine` uses this to
/// skip the filtered-sheet clone entirely when a sheet
/// has no `@media`/`@supports` for evaluation to do.
pub(crate) fn rules_contain_conditional(rules: &[Rule]) -> bool {
    rules.iter().any(|rule| match rule {
        Rule::At(at) => {
            at.name.eq_ignore_ascii_case("media")
                || at.name.eq_ignore_ascii_case("supports")
                || at
                    .block
                    .as_ref()
                    .is_some_and(|block| rules_contain_conditional(&block.rules))
        }
        Rule::Qualified(_) => false,
    })
}

/// Splice an author stylesheet's rules for one layout
/// pass: `@media` blocks whose query list matches
/// `media` and `@supports` blocks whose condition holds
/// are replaced, in place, by their (recursively
/// evaluated) contents; the rest are dropped. `@layer`
/// blocks keep their wrapper with evaluated contents,
/// and every other rule passes through unchanged, so
/// cascade order is preserved exactly. Statement-form
/// conditional rules (`@media …;`) carry no rules and
/// are dropped.
///
/// This is the one place conditional rules are
/// evaluated: resolution proper never sees them, which
/// is why direct `ResolvedStyle::resolve` callers
/// without a viewport (paint, find, hit-testing) do not
/// apply `@media`/`@supports` rules. Wiring those
/// callers to a media context is tracked as a follow-up
/// (see the M3-13 Result).
pub(crate) fn evaluate_conditional_rules(rules: &[Rule], media: &MediaContext) -> Vec<Rule> {
    let mut out = Vec::with_capacity(rules.len());
    for rule in rules {
        match rule {
            Rule::Qualified(_) => out.push(rule.clone()),
            Rule::At(at_rule) if at_rule.name.eq_ignore_ascii_case("media") => {
                if let Some(block) = &at_rule.block {
                    let prelude = render_prelude(&at_rule.prelude);
                    if media_query_list_matches(&prelude, media) {
                        out.extend(evaluate_conditional_rules(&block.rules, media));
                    }
                }
            }
            Rule::At(at_rule) if at_rule.name.eq_ignore_ascii_case("supports") => {
                if let Some(block) = &at_rule.block {
                    let prelude = render_prelude(&at_rule.prelude);
                    if supports_condition_matches(&prelude) {
                        out.extend(evaluate_conditional_rules(&block.rules, media));
                    }
                }
            }
            Rule::At(at_rule) if at_rule.name.eq_ignore_ascii_case("layer") => {
                let mut kept = at_rule.clone();
                if let Some(block) = &mut kept.block {
                    block.rules = evaluate_conditional_rules(&block.rules, media);
                }
                out.push(Rule::At(kept));
            }
            Rule::At(_) => out.push(rule.clone()),
        }
    }
    out
}

/// Split on commas that sit outside any parentheses or
/// brackets (media query lists, selector arguments the
/// parser already handled elsewhere are unaffected).
fn split_top_level_commas(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth: i32 = 0;
    let mut current = String::new();
    for ch in text.chars() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    parts.push(current);
    parts
}

/// Whether a rendered `@media` prelude matches `media`.
/// An empty query list matches everything; otherwise
/// any one query in the comma-separated list matching
/// is enough. A malformed query never matches.
fn media_query_list_matches(prelude: &str, media: &MediaContext) -> bool {
    if prelude.trim().is_empty() {
        return true;
    }
    split_top_level_commas(prelude)
        .iter()
        .any(|query| media_query_matches(query, media).unwrap_or(false))
}

/// Evaluate one media query: `[only|not]? (type |
/// condition) (and condition)*`. Returns `None` for a
/// malformed query (which then never matches, `not`
/// included); an unsupported but well-formed condition
/// evaluates to false before negation.
fn media_query_matches(query: &str, media: &MediaContext) -> Option<bool> {
    #[derive(Debug, PartialEq)]
    enum Tok {
        Word(String),
        Cond(String),
    }
    let chars: Vec<char> = query.chars().collect();
    let mut toks: Vec<Tok> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '(' {
            let mut depth: i32 = 0;
            let start = i;
            while i < chars.len() {
                match chars[i] {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            if depth != 0 {
                return None;
            }
            toks.push(Tok::Cond(chars[start + 1..i].iter().collect()));
            i += 1;
            continue;
        }
        if c == ')' {
            return None;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '(' && chars[i] != ')' {
            i += 1;
        }
        toks.push(Tok::Word(
            chars[start..i]
                .iter()
                .collect::<String>()
                .to_ascii_lowercase(),
        ));
    }
    if toks.is_empty() {
        return None;
    }
    let mut idx = 0;
    let mut negate = false;
    if let Some(Tok::Word(word)) = toks.first() {
        if word == "only" {
            idx = 1;
        } else if word == "not" {
            negate = true;
            idx = 1;
        }
    }
    let mut result = match toks.get(idx) {
        Some(Tok::Word(word)) if word != "and" => {
            idx += 1;
            media_type_matches(word)
        }
        Some(Tok::Cond(cond)) => {
            idx += 1;
            media_condition_matches(cond, media)?
        }
        _ => return None,
    };
    while idx < toks.len() {
        match (&toks[idx], toks.get(idx + 1)) {
            (Tok::Word(word), Some(Tok::Cond(cond))) if word == "and" => {
                result = media_condition_matches(cond, media)? && result;
                idx += 2;
            }
            _ => return None,
        }
    }
    Some(if negate { !result } else { result })
}

/// Whether a media type names this engine's medium: a
/// screen. `all` matches every medium; every other
/// named or unknown type does not match a screen.
fn media_type_matches(media_type: &str) -> bool {
    matches!(media_type, "all" | "screen")
}

/// Evaluate one parenthesised media condition. Returns
/// `None` for malformed or unsupported syntax, which
/// makes the whole query not match; a well-formed
/// condition over an unsupported feature is simply
/// false. Range comparisons (`(width > 600px)`,
/// `(400px < width < 800px)`) evaluate in the range
/// arms below (M3-78).
fn media_condition_matches(cond: &str, media: &MediaContext) -> Option<bool> {
    let cond = cond.trim();
    if cond.is_empty() {
        return None;
    }
    // Range syntax (`(width > 600px)`, `(400px < width)`,
    // chained `(400px <= width < 800px)`).
    if cond.bytes().any(|b| matches!(b, b'<' | b'>' | b'=')) {
        return media_range_condition_matches(cond, media);
    }
    let (feature, raw_value) = match split_first_top_level_colon(cond) {
        Some((name, raw)) => (name.trim(), Some(raw.trim())),
        None => (cond, None),
    };
    let feature = feature.to_ascii_lowercase();
    let feature = feature.as_str();
    // CSS keywords are ASCII case-insensitive; numeric
    // values (lengths, ratios, bit counts) are unaffected
    // by lowercasing, so normalise the whole value once.
    let value_owned = raw_value.map(|value| value.to_ascii_lowercase());
    let value = value_owned.as_deref();
    Some(match feature {
        "width" => return media_length_feature("", media.width, value, media),
        "min-width" => return media_length_feature("min-", media.width, value, media),
        "max-width" => return media_length_feature("max-", media.width, value, media),
        "height" => return media_length_feature("", media.height, value, media),
        "min-height" => return media_length_feature("min-", media.height, value, media),
        "max-height" => return media_length_feature("max-", media.height, value, media),
        "orientation" => match value {
            None => true,
            Some("landscape") => media.width > media.height,
            Some("portrait") => media.height >= media.width,
            Some(_) => return None,
        },
        "aspect-ratio" | "min-aspect-ratio" | "max-aspect-ratio" => {
            let Some(raw) = value else {
                // Bare prefixed forms are invalid; the
                // bare exact form is true when a ratio
                // exists at all.
                return Some(feature == "aspect-ratio" && media.width > 0.0 && media.height > 0.0);
            };
            let (a, b) = parse_media_ratio(raw)?;
            // Compare width/height with a/b by cross
            // multiplication, with a small relative
            // tolerance for the equality form.
            let lhs = media.width * b;
            let rhs = media.height * a;
            let tolerance = 0.01 + 1e-6 * lhs.max(rhs);
            match feature {
                "aspect-ratio" => (lhs - rhs).abs() <= tolerance,
                "min-aspect-ratio" => lhs + tolerance >= rhs,
                _ => lhs <= rhs + tolerance,
            }
        }
        "prefers-color-scheme" => match value {
            None | Some("light") => true,
            Some("dark") => false,
            Some(_) => return None,
        },
        "prefers-reduced-motion" => match value {
            None | Some("no-preference") => true,
            Some("reduce") => false,
            Some(_) => return None,
        },
        "prefers-contrast" => match value {
            None | Some("no-preference") => true,
            Some("less" | "more" | "custom") => false,
            Some(_) => return None,
        },
        "hover" | "any-hover" => match value {
            None | Some("hover") => true,
            Some("none") => false,
            Some(_) => return None,
        },
        "pointer" | "any-pointer" => match value {
            None | Some("fine") => true,
            Some("coarse" | "none") => false,
            Some(_) => return None,
        },
        "color" | "min-color" | "max-color" => {
            // sRGB rendering at 8 bits per component.
            let Some(raw) = value else {
                return Some(feature == "color");
            };
            let bits: f32 = raw.trim().parse().ok()?;
            match feature {
                "color" => bits == 8.0,
                "min-color" => bits <= 8.0,
                _ => bits >= 8.0,
            }
        }
        // Deprecated MQ3 device-* aliases evaluate
        // against the viewport, as browsers keep them.
        "device-width" => return media_length_feature("", media.width, value, media),
        "min-device-width" => {
            return media_length_feature("min-", media.width, value, media);
        }
        "max-device-width" => {
            return media_length_feature("max-", media.width, value, media);
        }
        "device-height" => return media_length_feature("", media.height, value, media),
        "min-device-height" => {
            return media_length_feature("min-", media.height, value, media);
        }
        "max-device-height" => {
            return media_length_feature("max-", media.height, value, media);
        }
        // Resolution: layout works in CSS pixels at
        // the 96dpi anchor, so the density is 1dppx.
        "resolution" | "min-resolution" | "max-resolution" => {
            let Some(raw) = value else {
                return Some(feature == "resolution");
            };
            let limit = parse_media_resolution(raw)?;
            let actual = 1.0_f32;
            if !limit.is_finite() {
                // `resolution: infinite` compares
                // exactly: 1dppx is below infinity,
                // so only the `max-` form matches.
                return Some(match feature {
                    "resolution" => actual == limit,
                    "min-resolution" => actual >= limit,
                    _ => actual <= limit,
                });
            }
            let tolerance = 1e-6 * limit.max(actual).max(1.0);
            match feature {
                "resolution" => (actual - limit).abs() <= tolerance,
                "min-resolution" => actual + tolerance >= limit,
                _ => actual <= limit + tolerance,
            }
        }
        // Bit-depth features this engine renders at
        // zero: not monochrome, no colour index.
        "monochrome" | "min-monochrome" | "max-monochrome" | "color-index" | "min-color-index"
        | "max-color-index" => {
            let Some(raw) = value else {
                return Some(false);
            };
            let bits: f32 = raw.trim().parse().ok()?;
            if bits < 0.0 || !bits.is_finite() {
                return None;
            }
            match feature {
                "monochrome" | "color-index" => bits == 0.0,
                s if s.starts_with("min-") => bits <= 0.0,
                _ => bits >= 0.0,
            }
        }
        // Discrete features with a single known value
        // for this engine (M3-78). A bare feature is
        // the boolean-context form: true when the
        // engine's value is neither `none` nor `0`.
        "grid" => match value {
            None => false,
            Some("0") => true,
            Some("1") => false,
            Some(_) => return None,
        },
        "color-gamut" => match value {
            None | Some("srgb") => true,
            Some("p3" | "rec2020") => false,
            Some(_) => return None,
        },
        "update" => match value {
            None | Some("fast") => true,
            Some("slow" | "none") => false,
            Some(_) => return None,
        },
        "dynamic-range" => match value {
            None | Some("standard") => true,
            Some("high") => false,
            Some(_) => return None,
        },
        "inverted-colors" => match value {
            Some("none") => true,
            None | Some("inverted") => false,
            Some(_) => return None,
        },
        "forced-colors" => match value {
            Some("none") => true,
            None | Some("active") => false,
            Some(_) => return None,
        },
        "environment-blending" => match value {
            None | Some("opaque") => true,
            Some("additive" | "subtractive") => false,
            Some(_) => return None,
        },
        "prefers-reduced-transparency" => match value {
            None | Some("no-preference") => true,
            Some("reduce") => false,
            Some(_) => return None,
        },
        "scan" => match value {
            None | Some("progressive") => true,
            Some("interlace") => false,
            Some(_) => return None,
        },
        // Every other feature (scripting, overflow-*,
        // horizontal/vertical — no such media features
        // exist; only the `*-viewport-segments` forms
        // do, and those stay unsupported here), …) is
        // unsupported: a well-formed condition over it
        // is false.
        _ => false,
    })
}

/// Compare one viewport dimension against a media
/// length for the exact / `min-` / `max-` feature forms.
/// A bare exact feature is true when the dimension is
/// non-zero; bare prefixed features are invalid and
/// never match.
fn media_length_feature(
    prefix: &str,
    dimension: f32,
    value: Option<&str>,
    media: &MediaContext,
) -> Option<bool> {
    let Some(raw) = value else {
        return Some(prefix.is_empty() && dimension > 0.0);
    };
    let limit = parse_media_length(raw, media)?;
    Some(match prefix {
        "min-" => dimension >= limit,
        "max-" => dimension <= limit,
        _ => (dimension - limit).abs() < 1e-3,
    })
}

/// Parse a media-query length to CSS pixels. `em`/`rem`
/// anchor at the initial font size (16px), as media
/// queries require; viewport units use `media`; the
/// absolute units use the CSS 96px-per-inch anchor. A
/// unitless value is valid only for zero, and negative
/// lengths never form a valid width/height query.
fn parse_media_length(text: &str, media: &MediaContext) -> Option<f32> {
    let text = text.trim().to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let mut has_digit = i > digits_start;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let fraction_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        has_digit |= i > fraction_start;
    }
    if !has_digit {
        return None;
    }
    // An exponent counts only when digits (optionally
    // signed) follow the `e`, so `37.5em` keeps its unit.
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'-' || bytes[j] == b'+') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].is_ascii_digit() {
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    let (number, unit) = text.split_at(i);
    let value: f32 = number.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let pixels = match unit.trim() {
        "" => {
            if value == 0.0 {
                0.0
            } else {
                return None;
            }
        }
        "px" => value,
        "em" | "rem" => value * 16.0,
        "vw" | "vi" => value * media.width / 100.0,
        "vh" | "vb" => value * media.height / 100.0,
        "vmin" => value * media.width.min(media.height) / 100.0,
        "vmax" => value * media.width.max(media.height) / 100.0,
        "in" => value * 96.0,
        "cm" => value * 96.0 / 2.54,
        "mm" => value * 96.0 / 25.4,
        "pt" => value * 96.0 / 72.0,
        "pc" => value * 16.0,
        _ => return None,
    };
    Some(pixels)
}

/// Parse an `a/b` media ratio with positive parts.
fn parse_media_ratio(text: &str) -> Option<(f32, f32)> {
    let (a, b) = text.split_once('/')?;
    let a: f32 = a.trim().parse().ok()?;
    let b: f32 = b.trim().parse().ok()?;
    if a > 0.0 && b > 0.0 && a.is_finite() && b.is_finite() {
        Some((a, b))
    } else {
        None
    }
}

/// Parse a media resolution to dppx (device pixels
/// per CSS pixel). `dpi` anchors at 96 per MQ spec;
/// `x` is a synonym for `dppx`; `infinite` is the
/// spec's unbounded value. Unitless and negative
/// values are invalid.
fn parse_media_resolution(text: &str) -> Option<f32> {
    let text = text.trim().to_ascii_lowercase();
    if text == "infinite" {
        return Some(f32::INFINITY);
    }
    let bytes = text.as_bytes();
    let num_end = media_number_end(bytes)?;
    let (number, unit) = text.split_at(num_end);
    let value: f32 = number.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let dppx = match unit.trim() {
        "dppx" | "x" => value,
        "dpi" => value / 96.0,
        "dpcm" => value * 2.54 / 96.0,
        _ => return None,
    };
    Some(dppx)
}

/// Byte index just past the numeric prefix of a media
/// value (optional sign, digits, fraction, exponent),
/// or `None` when no digit is present. Shared by the
/// resolution parser; `parse_media_length` keeps its
/// inline copy.
fn media_number_end(bytes: &[u8]) -> Option<usize> {
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let mut has_digit = i > digits_start;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let fraction_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        has_digit |= i > fraction_start;
    }
    if !has_digit {
        return None;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'-' || bytes[j] == b'+') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].is_ascii_digit() {
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    Some(i)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum RangeOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

impl RangeOp {
    fn apply(self, lhs: f32, rhs: f32) -> bool {
        match self {
            RangeOp::Lt => lhs < rhs,
            RangeOp::Le => lhs <= rhs,
            RangeOp::Gt => lhs > rhs,
            RangeOp::Ge => lhs >= rhs,
            RangeOp::Eq => {
                if !lhs.is_finite() || !rhs.is_finite() {
                    // An infinite operand (`resolution:
                    // infinite`) equates only with itself;
                    // a tolerance against infinity would
                    // equate everything with it.
                    lhs == rhs
                } else {
                    let tolerance = 0.01 + 1e-6 * lhs.abs().max(rhs.abs());
                    (lhs - rhs).abs() <= tolerance
                }
            }
        }
    }
}

/// Evaluate a range media condition such as
/// `(width > 600px)`, `(600px < width)` or the chained
/// `(400px <= width < 800px)`. Exactly one operand is
/// the feature name (the exact, unprefixed name, per
/// MQ4); a well-formed range over an unsupported
/// feature is false, and malformed syntax (no feature,
/// two features, a prefixed feature, an unparseable
/// value) never matches.
fn media_range_condition_matches(cond: &str, media: &MediaContext) -> Option<bool> {
    // Split into operands and operators at nesting
    // depth zero.
    let mut operands: Vec<String> = Vec::new();
    let mut ops: Vec<RangeOp> = Vec::new();
    let chars: Vec<char> = cond.chars().collect();
    let mut current = String::new();
    let mut depth: i32 = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '(' | '[' => {
                depth += 1;
                current.push(c);
            }
            ')' | ']' => {
                depth -= 1;
                current.push(c);
            }
            '<' | '>' | '=' if depth == 0 => {
                let op = match (c, chars.get(i + 1)) {
                    ('<', Some('=')) => {
                        i += 2;
                        RangeOp::Le
                    }
                    ('>', Some('=')) => {
                        i += 2;
                        RangeOp::Ge
                    }
                    ('<', _) => {
                        i += 1;
                        RangeOp::Lt
                    }
                    ('>', _) => {
                        i += 1;
                        RangeOp::Gt
                    }
                    _ => {
                        i += 1;
                        RangeOp::Eq
                    }
                };
                operands.push(std::mem::take(&mut current));
                ops.push(op);
                continue;
            }
            _ => current.push(c),
        }
        i += 1;
    }
    operands.push(current);
    if ops.is_empty() || operands.len() != ops.len() + 1 {
        return None;
    }
    let trimmed: Vec<String> = operands
        .iter()
        .map(|operand| operand.trim().to_ascii_lowercase())
        .collect();
    if trimmed.iter().any(|operand| operand.is_empty()) {
        return None;
    }
    // The feature operand is the one bare name (a
    // single ident token); every other operand must be
    // a value for that feature.
    let is_name = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '-')
            && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let mut feature_positions: Vec<usize> = trimmed
        .iter()
        .enumerate()
        .filter_map(|(idx, text)| is_name(text).then_some(idx))
        .collect();
    // `infinite` is a resolution value, not a second
    // feature: beside a `resolution` operand it parses
    // as that feature's unbounded value.
    if trimmed.iter().any(|text| text == "resolution") {
        feature_positions.retain(|&idx| trimmed[idx] != "infinite");
    }
    if feature_positions.len() != 1 {
        return None;
    }
    let feature_idx = feature_positions[0];
    let feature = trimmed[feature_idx].as_str();
    if feature.starts_with("min-") || feature.starts_with("max-") {
        // Range syntax uses the exact feature name.
        return None;
    }
    // The feature's own numeric value.
    let feature_value = |name: &str| -> Option<f32> {
        match name {
            "width" => Some(media.width),
            "height" => Some(media.height),
            "aspect-ratio" => {
                if media.height > 0.0 {
                    Some(media.width / media.height)
                } else {
                    None
                }
            }
            "resolution" => Some(1.0),
            _ => None,
        }
    };
    let Some(feature_value) = feature_value(feature) else {
        // Well-formed over an unsupported feature.
        return Some(false);
    };
    let other_value = |text: &str| -> Option<f32> {
        match feature {
            "width" | "height" => parse_media_length(text, media),
            "aspect-ratio" => {
                let (a, b) = parse_media_ratio(text)?;
                Some(a / b)
            }
            _ => parse_media_resolution(text),
        }
    };
    let values: Vec<f32> = trimmed
        .iter()
        .enumerate()
        .map(|(idx, text)| {
            if idx == feature_idx {
                Some(feature_value)
            } else {
                other_value(text)
            }
        })
        .collect::<Option<Vec<f32>>>()?;
    Some(
        ops.iter()
            .enumerate()
            .all(|(idx, op)| op.apply(values[idx], values[idx + 1])),
    )
}

/// The first `:` at nesting depth zero, as byte halves
/// of `text`.
fn split_first_top_level_colon(text: &str) -> Option<(&str, &str)> {
    let mut depth: i32 = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ':' if depth == 0 => return Some((&text[..idx], &text[idx + 1..])),
            _ => {}
        }
    }
    None
}

/// Byte index of the `)` matching the `(` at `open`.
fn matching_paren_close(text: &str, open: usize) -> Option<usize> {
    let mut depth: i32 = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in text.char_indices().skip_while(|(i, _)| *i < open) {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether a rendered `@supports` prelude holds in this
/// engine. The supported subset is declaration
/// conditions over properties the cascade knows (values
/// are checked only for non-emptiness), `selector(…)`
/// conditions that re-parse, `style(--prop: value)`
/// custom-property conditions, and `not` / `and` / `or`
/// composition. Anything else is false.
fn supports_condition_matches(prelude: &str) -> bool {
    supports_or(prelude.trim())
}

fn supports_or(text: &str) -> bool {
    let parts = split_top_level_keyword(text, "or");
    if parts.len() > 1 {
        parts.iter().any(|part| supports_and(part))
    } else {
        supports_and(text)
    }
}

fn supports_and(text: &str) -> bool {
    let parts = split_top_level_keyword(text, "and");
    if parts.len() > 1 {
        parts.iter().all(|part| supports_unary(part))
    } else {
        supports_unary(text)
    }
}

fn supports_unary(text: &str) -> bool {
    let text = text.trim();
    if let Some(rest) = strip_keyword(text, "not") {
        return !supports_unary(rest);
    }
    supports_primary(text)
}

fn supports_primary(text: &str) -> bool {
    let text = text.trim();
    if text.starts_with('(') {
        let Some(close) = matching_paren_close(text, 0) else {
            return false;
        };
        if close != text.len() - 1 {
            return false;
        }
        let inner = text[1..close].trim();
        // A nested condition (parenthesised, negated or
        // compound) recurses; a plain `prop: value`
        // inside the parens is a declaration condition.
        // A declaration whose value contains a top-level
        // `and`/`or` word (`font-family: A and B`) is
        // still a declaration: a property name precedes
        // any such keyword, so gate the compound check on
        // the inner text not being a declaration.
        let is_declaration = split_first_top_level_colon(inner).is_some_and(|(prop, _)| {
            let prop = prop.trim();
            !prop.is_empty()
                && prop
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        });
        if inner.starts_with('(')
            || strip_keyword(inner, "not").is_some()
            || (!is_declaration
                && (split_top_level_keyword(inner, "and").len() > 1
                    || split_top_level_keyword(inner, "or").len() > 1))
        {
            return supports_or(inner);
        }
        let Some((prop, value)) = split_first_top_level_colon(inner) else {
            return false;
        };
        return !value.trim().is_empty() && is_supported_property(prop.trim());
    }
    let Some(open) = text.find('(') else {
        return false;
    };
    let name = text[..open].trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return false;
    }
    let Some(close) = matching_paren_close(text, open) else {
        return false;
    };
    if close != text.len() - 1 {
        return false;
    }
    let arg = &text[open + 1..close];
    match name.to_ascii_lowercase().as_str() {
        "selector" => {
            let arg = arg.trim();
            !arg.is_empty() && spiral_fmt::parse_selector_list_str(arg).is_ok()
        }
        "style" => match split_first_top_level_colon(arg) {
            Some((prop, value)) => prop.trim().starts_with("--") && !value.trim().is_empty(),
            None => false,
        },
        _ => false,
    }
}

/// Whether the cascade implements property `prop`, for
/// `@supports` declaration conditions. Custom
/// properties are always supported.
fn is_supported_property(prop: &str) -> bool {
    if prop.starts_with("--") {
        return prop.len() > 2;
    }
    let canonical = canonical_property_name(prop);
    KNOWN_PROPERTIES.contains(&canonical.as_str())
        || matches!(
            canonical.as_str(),
            "background" | "font-family" | "font-weight" | "font-style"
        )
}

/// Split `text` on each top-level `keyword` (nesting
/// depth zero, word-bounded). Returns the whole text as
/// the single part when the keyword never occurs.
fn split_top_level_keyword(text: &str, keyword: &str) -> Vec<String> {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let mut parts = Vec::new();
    let mut depth: i32 = 0;
    let mut start = 0usize;
    let mut k: usize = 0;
    // Byte-wise scan; `keyword` is ASCII, so byte
    // matching and char boundaries agree wherever a
    // boundary check passes.
    let bytes = text.as_bytes();
    let kw = keyword.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    while k + kw.len() <= bytes.len() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if bytes[k] == b'\\' {
                escaped = true;
            } else if bytes[k] == q {
                quote = None;
            }
            k += 1;
            continue;
        }
        if bytes[k] == b'"' || bytes[k] == b'\'' {
            quote = Some(bytes[k]);
            k += 1;
            continue;
        }
        match bytes[k] {
            b'(' | b'[' => {
                depth += 1;
                k += 1;
                continue;
            }
            b')' | b']' => {
                depth -= 1;
                k += 1;
                continue;
            }
            _ => {}
        }
        if depth == 0
            && bytes[k..k + kw.len()].eq_ignore_ascii_case(kw)
            && text[..k].chars().next_back().is_none_or(|c| !is_word(c))
            && text[k + kw.len()..]
                .chars()
                .next()
                .is_none_or(|c| !is_word(c))
        {
            parts.push(text[start..k].to_string());
            k += kw.len();
            start = k;
            continue;
        }
        // Advance one UTF-8 char.
        k += text[k..].chars().next().map_or(1, char::len_utf8);
    }
    if parts.is_empty() {
        return vec![text.to_string()];
    }
    parts.push(text[start..].to_string());
    parts
}

/// Strip a leading whole-word `keyword` from `text`,
/// returning the trimmed remainder.
fn strip_keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let text = text.trim();
    let rest = text
        .get(..keyword.len())
        .filter(|head| head.eq_ignore_ascii_case(keyword))
        .map(|_| &text[keyword.len()..])?;
    let boundary = |c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if rest.is_empty() || rest.chars().next().is_none_or(boundary) {
        Some(rest.trim())
    } else {
        None
    }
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
    /// `var()` already substituted. Reuses `base` (already
    /// a private copy of the inherited map) instead of
    /// building a second map.
    fn computed_map(&mut self) -> HashMap<String, Value> {
        let mut names: Vec<String> = self
            .base
            .keys()
            .chain(self.raw_own.keys())
            .cloned()
            .collect();
        names.sort();
        names.dedup();
        for name in names {
            match self.resolve_custom(&name) {
                Some(value) => {
                    self.base.insert(name, value);
                }
                None => {
                    self.base.remove(&name);
                }
            }
        }
        std::mem::take(&mut self.base)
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
    for mut entry in raw_pool {
        if entry.name.starts_with("--") {
            continue;
        }
        let value = if contains_var(&entry.value) {
            substitute_vars(&entry.value, &mut src)
                .unwrap_or_else(|| Value::Keyword("unset".to_string()))
        } else {
            std::mem::replace(&mut entry.value, Value::Keyword("initial".to_string()))
        };
        // A `var()` substitution that lands on an unknown
        // `display`/`white-space` keyword is invalid at
        // computed-value time: it behaves as `unset`
        // rather than reviving an earlier declaration
        // (literal invalid values were already dropped in
        // `push_expanded`).
        let value = if matches!(entry.name.as_str(), "display" | "white-space")
            && wide_keyword(&value).is_none()
            && !valid_keyword_value(&entry.name, &value)
        {
            Value::Keyword("unset".to_string())
        } else {
            value
        };
        if is_shorthand(&entry.name) {
            for (longhand, longhand_value) in expand_declaration(&entry.name, &value) {
                let mut expanded = entry.clone();
                expanded.name = longhand;
                expanded.value = longhand_value;
                out.push(expanded);
            }
        } else {
            entry.value = value;
            out.push(entry);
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

#[derive(Debug, Clone)]
pub(crate) struct ComputedStyle {
    style: ResolvedStyle,
    custom: Rc<HashMap<String, Value>>,
}

/// Compute one node's style against its already-computed
/// parent (`None` at the top of the chain the caller is
/// folding). Extracted from the former recursive
/// `compute_style` so [`StyleCache`] can fold ancestor
/// chains iteratively; the inheritance and custom
/// property inputs are exactly the parent's computed
/// values the recursion used to thread through.
fn compute_one(
    dom: &Dom,
    node_id: NodeId,
    sheets: &CascadeStylesheets<'_>,
    parent: Option<&ComputedStyle>,
) -> ComputedStyle {
    let element = match dom.get_node(node_id) {
        Some(spiral_dom::Node::Element(el)) => el,
        _ => {
            return ComputedStyle {
                style: ResolvedStyle::default(),
                custom: Rc::new(HashMap::new()),
            };
        }
    };
    let tag = element.tag.clone();
    let style_attr = element
        .attributes
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("style"))
        .map(|(_, v)| v.clone());

    let default_parent = ResolvedStyle::default();
    let parent_style = parent
        .map(|parent| &parent.style)
        .unwrap_or(&default_parent);
    let raw_pool = collect_declarations(dom, node_id, style_attr.as_deref(), sheets);
    let declares_custom = raw_pool.iter().any(|entry| entry.name.starts_with("--"));
    let (computed_custom, pool) = if declares_custom {
        let parent_custom = parent
            .map(|parent| parent.custom.as_ref())
            .unwrap_or_else(|| {
                static EMPTY: OnceLock<HashMap<String, Value>> = OnceLock::new();
                EMPTY.get_or_init(HashMap::new)
            });
        let mut custom_env = build_custom_env(&raw_pool, parent_custom);
        let computed = custom_env.computed_map();
        let pool = prepare_regular_pool(raw_pool, &computed);
        (Rc::new(computed), pool)
    } else {
        let computed_custom = parent
            .map(|parent| Rc::clone(&parent.custom))
            .unwrap_or_else(|| Rc::new(HashMap::new()));
        let pool = prepare_regular_pool(raw_pool, computed_custom.as_ref());
        (computed_custom, pool)
    };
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

    // Display. The UA stylesheet supplies `inline` per
    // tag defaults; `display: initial` is `inline` per
    // spec. Invalid keywords never reach here (dropped in
    // `push_expanded`, or converted to `unset` after
    // `var()` substitution in `prepare_regular_pool`), so
    // the tag-default fallback is only a defensive last
    // resort for values no resolver recognises.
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
    // `z-index` is not inherited and its initial is
    // `auto` (no stacking level); an explicit
    // `inherit` takes the parent's level.
    style.z_index = match effective_folded(pool, "z-index", false) {
        EffectiveValue::Concrete(value) => match &value {
            Value::Number(n) if n.is_finite() && n.fract() == 0.0 => Some(*n as i32),
            _ => None,
        },
        EffectiveValue::Inherited => parent.z_index,
        EffectiveValue::Initial => None,
    };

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
        EffectiveValue::Concrete(Value::Keyword(kw)) => {
            // Absolute and relative font-size keywords
            // (CSS Fonts 4 §2.2; the UA sheet uses
            // `larger`/`smaller` for `big`/`small`/`sub`/
            // `sup`). Relative sizes scale the parent's
            // computed size; absolute sizes are the
            // conventional UA table. An unknown keyword
            // keeps the parent's computed size.
            let lowered = kw.to_ascii_lowercase();
            let px = match lowered.as_str() {
                "xx-small" => Some(9.0),
                "x-small" => Some(10.0),
                "small" => Some(13.0),
                "medium" => Some(16.0),
                "large" => Some(18.0),
                "x-large" => Some(24.0),
                "xx-large" => Some(32.0),
                "xxx-large" => Some(48.0),
                "larger" => Some(parent_font_px * 1.2),
                "smaller" => Some(parent_font_px / 1.2),
                _ => None,
            };
            match px {
                Some(px) => Some(Value::Length(px)),
                None => parent.font_size.clone(),
            }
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
    // `white-space` inherits; an invalid keyword never
    // reaches here (dropped/converted like `display`),
    // and a defensive fallback keeps the parent value.
    style.white_space = match effective_folded(pool, "white-space", true) {
        EffectiveValue::Concrete(value) => {
            resolve_white_space_value(&value).unwrap_or_else(|| parent.white_space.clone())
        }
        EffectiveValue::Inherited => parent.white_space.clone(),
        EffectiveValue::Initial => defaults.white_space.clone(),
    };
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

/// Single-keyword `display` values recognised by this
/// engine (CSS Display 3): the outside/inside keywords it
/// formats with, plus the table, list-item, contents and
/// ruby keywords it passes through as block-level boxes.
/// Anything else (for example `bogus`) is an invalid
/// declaration and is dropped.
const DISPLAY_KEYWORDS: &[&str] = &[
    "none",
    "block",
    "inline",
    "run-in",
    "contents",
    "inline-block",
    "inline-table",
    "inline-flex",
    "inline-grid",
    "inline-flow-root",
    "table",
    "flex",
    "grid",
    "flow-root",
    "table-row-group",
    "table-header-group",
    "table-footer-group",
    "table-row",
    "table-cell",
    "table-column-group",
    "table-column",
    "table-caption",
    "list-item",
    "ruby",
    "ruby-base",
    "ruby-text",
    "ruby-base-container",
    "ruby-text-container",
];

/// Outer keywords of the two-keyword `display` syntax
/// (CSS Display 3 §2.2).
const DISPLAY_OUTSIDE_KEYWORDS: &[&str] = &["block", "inline", "run-in"];

/// Inner keywords of the two-keyword `display` syntax.
const DISPLAY_INSIDE_KEYWORDS: &[&str] = &[
    "flow",
    "flow-root",
    "table",
    "flex",
    "grid",
    "ruby",
    "list-item",
];

/// The `white-space` keywords this engine implements
/// (CSS Text 3 §4.1): the single-keyword values. The
/// two-keyword `white-space-collapse`/`text-wrap-mode`
/// syntax of CSS Text 4 is not accepted.
const WHITE_SPACE_KEYWORDS: &[&str] = &[
    "normal",
    "nowrap",
    "pre",
    "pre-wrap",
    "pre-line",
    "break-spaces",
];

/// Resolve a `display` value, including the two-keyword syntax
/// (`inline flex`, `block flow-root`, …) from CSS Display 3
/// and the minimal legacy vendor aliases (`-webkit-flex`,
/// `-webkit-inline-flex`, `-webkit-box`). Returns `None`
/// for any other shape so callers drop the declaration.
fn resolve_display_value(val: &Value) -> Option<String> {
    let words = keyword_words(val);
    match words.len() {
        0 => None,
        1 => {
            let word = display_alias(&words[0]).to_string();
            DISPLAY_KEYWORDS.contains(&word.as_str()).then_some(word)
        }
        2 => {
            let outer = words[0].as_str();
            let inner = display_alias(&words[1]).to_string();
            if !DISPLAY_OUTSIDE_KEYWORDS.contains(&outer)
                || !DISPLAY_INSIDE_KEYWORDS.contains(&inner.as_str())
            {
                return None;
            }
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
        _ => None,
    }
}

/// Resolve a `white-space` value to its single keyword,
/// or `None` when the value is not one keyword from
/// [`WHITE_SPACE_KEYWORDS`].
fn resolve_white_space_value(val: &Value) -> Option<String> {
    let words = keyword_words(val);
    match words.as_slice() {
        [word] if WHITE_SPACE_KEYWORDS.contains(&word.as_str()) => Some(word.clone()),
        _ => None,
    }
}

/// Whether `value` is a valid literal value for the
/// keyword-checked property `name` (`display` or
/// `white-space`). CSS-wide keywords are the caller's
/// concern and are valid for both properties.
fn valid_keyword_value(name: &str, value: &Value) -> bool {
    match name {
        "display" => resolve_display_value(value).is_some(),
        "white-space" => resolve_white_space_value(value).is_some(),
        _ => true,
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
                if !el.tag.eq_ignore_ascii_case(tag) {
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
        let Some(class_attr) = class_attr else {
            return false;
        };
        for cls in &compound.classes {
            if !class_attr.split_whitespace().any(|w| w == cls.as_str()) {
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
        Some(spiral_dom::Node::Element(el)) => el.tag.as_str(),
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
            matches!(dom.get_node(*id), Some(spiral_dom::Node::Element(el)) if el.tag.eq_ignore_ascii_case(tag))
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

/// Evaluate a pseudo-class. The `of S` selector-list
/// form of the `nth-*` family is not supported (its
/// argument fails to parse and the pseudo-class does not
/// match). `:not()` / `:is()` / `:where()` evaluate
/// their selector-list argument against the element
/// itself (M3-13); `:has()` evaluates its relative
/// selector list against the element's descendants and
/// following siblings (M3-78).
fn matches_pseudo_class(dom: &Dom, node_id: NodeId, name: &str, arg: Option<&str>) -> bool {
    // ASCII-lowercased dispatch without allocating: every
    // recognised pseudo-class name fits the buffer, and a
    // longer name matches none of them (the default arm).
    let mut lowered_buf = [0u8; 32];
    let lowered: &str = if name.len() <= lowered_buf.len() {
        for (dst, src) in lowered_buf.iter_mut().zip(name.bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        std::str::from_utf8(&lowered_buf[..name.len()]).unwrap_or("")
    } else {
        ""
    };
    match lowered {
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
        "not" | "is" | "where" => {
            // Functional selector-list pseudo-classes
            // (M3-13): re-parse the argument string the
            // CSS parser preserved and match each complex
            // selector against this element, combinators
            // included. `:is()`/`:where()` match when any
            // alternative matches; `:not()` when none
            // does. An argument that does not re-parse
            // invalidates the whole selector, so none of
            // the three matches.
            let Some(arg) = arg else {
                return false;
            };
            let Ok(list) = spiral_fmt::parse_selector_list_str(arg) else {
                return false;
            };
            let any = list
                .alternatives
                .iter()
                .any(|selector| matches_selector(dom, node_id, selector));
            if name.eq_ignore_ascii_case("not") {
                !any
            } else {
                any
            }
        }
        "has" => {
            // Relative selector list (M3-78): each
            // alternative is anchored at this element
            // (`:scope` in spec terms) — an implicit
            // descendant combinator, or the leading
            // explicit combinator the argument carries.
            let Some(arg) = arg else {
                return false;
            };
            let Ok(list) = spiral_fmt::parse_selector_list_str(arg) else {
                return false;
            };
            list.alternatives
                .iter()
                .any(|selector| matches_relative_selector(dom, node_id, selector))
        }
        _ => false,
    }
}

/// Whether an element related to `anchor` by `combinator`
/// matches the tail of a `:has()` relative selector,
/// walking the remaining steps outward from the anchor.
fn matches_relative_selector(dom: &Dom, anchor: NodeId, selector: &ComplexSelector) -> bool {
    let steps = &selector.steps;
    if steps.is_empty() {
        return false;
    }
    // The selector parser stores a leading explicit
    // combinator (`:has(> .a)`) as a phantom first step
    // with an empty compound and the combinator joining
    // it to the next step. An argument without one
    // scopes implicitly by descendant.
    let (leading, first) = match steps.first() {
        Some(step)
            if step.compound == CompoundSelector::default()
                && step.combinator.is_some()
                && steps.len() > 1 =>
        {
            (step.combinator.unwrap_or(Combinator::Descendant), 1)
        }
        _ => (Combinator::Descendant, 0),
    };
    has_chain_matches(dom, anchor, steps, first, leading)
}

fn has_chain_matches(
    dom: &Dom,
    from: NodeId,
    steps: &[ComplexSelectorStep],
    idx: usize,
    combinator: Combinator,
) -> bool {
    for candidate in related_elements(dom, from, combinator) {
        if !matches_compound(dom, candidate, &steps[idx].compound) {
            continue;
        }
        if idx + 1 == steps.len() {
            return true;
        }
        let next = steps[idx].combinator.unwrap_or(Combinator::Descendant);
        if has_chain_matches(dom, candidate, steps, idx + 1, next) {
            return true;
        }
    }
    false
}

/// Element nodes related to `node_id` by one combinator
/// step, in document order.
fn related_elements(dom: &Dom, node_id: NodeId, combinator: Combinator) -> Vec<NodeId> {
    let is_element = |id: NodeId| matches!(dom.get_node(id), Some(spiral_dom::Node::Element(_)));
    match combinator {
        Combinator::Child => dom
            .get_children(node_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|id| is_element(*id))
            .collect(),
        Combinator::Descendant => {
            // Iterative pre-order walk: depth here is
            // capped by the DOM, not the call stack.
            let mut out = Vec::new();
            let mut stack: Vec<NodeId> = dom.get_children(node_id).unwrap_or_default();
            stack.reverse();
            while let Some(id) = stack.pop() {
                let mut children = dom.get_children(id).unwrap_or_default();
                children.reverse();
                stack.extend(children);
                if is_element(id) {
                    out.push(id);
                }
            }
            out
        }
        Combinator::NextSibling => match get_next_sibling_element(dom, node_id) {
            Some(sibling) => vec![sibling],
            None => Vec::new(),
        },
        Combinator::SubsequentSibling => {
            let mut out = Vec::new();
            let mut curr = get_next_sibling_element(dom, node_id);
            while let Some(sibling) = curr {
                out.push(sibling);
                curr = get_next_sibling_element(dom, sibling);
            }
            out
        }
    }
}

fn get_next_sibling_element(dom: &Dom, node_id: NodeId) -> Option<NodeId> {
    let parent_id = dom.get_parent(node_id)?;
    let children = dom.get_children(parent_id)?;
    let pos = children.iter().position(|&id| id == node_id)?;
    children[pos + 1..]
        .iter()
        .copied()
        .find(|&sibling_id| matches!(dom.get_node(sibling_id), Some(spiral_dom::Node::Element(_))))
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
    fn style_cache_matches_uncached_resolution() {
        // M3-86: a pass-long StyleCache must return exactly
        // what one-off resolution returns, including values
        // inherited from ancestors resolved earlier in the
        // pass and custom properties substituted through
        // `var()` at the descendant.
        let mut dom = Dom::new();
        let parent = dom.create_element("div");
        dom.append_child(dom.root, parent).unwrap();
        dom.set_attribute(parent, "class", "parent").unwrap();
        let child = dom.create_element("span");
        dom.append_child(parent, child).unwrap();
        let sibling = dom.create_element("span");
        dom.append_child(parent, sibling).unwrap();
        let sheet = spiral_fmt::parse_css(
            ".parent { color: #112233; font-size: 20px; --accent: #445566; } \
             span { color: var(--accent); margin-top: 3px; }",
        )
        .expect("css parse");

        let mut cache = StyleCache::new(&sheet);
        // Resolve the parent first so the simples below are
        // served from entries computed for the pass.
        let cached_parent = cache.resolve(&dom, parent);
        let cached_child = cache.resolve(&dom, child);
        let cached_child_again = cache.resolve(&dom, child);
        let cached_sibling = cache.resolve(&dom, sibling);

        let plain_parent = ResolvedStyle::resolve(&dom, parent, &sheet);
        let plain_child = ResolvedStyle::resolve(&dom, child, &sheet);
        let plain_sibling = ResolvedStyle::resolve(&dom, sibling, &sheet);

        assert_eq!(cached_parent.color, plain_parent.color);
        assert_eq!(cached_parent.font_size, plain_parent.font_size);
        assert_eq!(cached_child.color, plain_child.color);
        assert_eq!(cached_child.font_size, plain_child.font_size);
        assert_eq!(cached_child.margin_top, plain_child.margin_top);
        assert_eq!(cached_sibling.color, plain_sibling.color);
        // The second resolution of the same node reuses the
        // pass entry and agrees with the first.
        assert_eq!(cached_child_again.color, cached_child.color);
        assert_eq!(cached_child_again.font_size, cached_child.font_size);
        assert_eq!(cached_child_again.margin_top, cached_child.margin_top);
    }

    #[test]
    fn style_cache_resolves_deep_chains_iteratively() {
        // M3-86: ancestor chains fold iteratively, so a
        // deep document resolves without growing the call
        // stack per level (the recursive original overflowed
        // on the Windows CI thread in M3-52). Inheritance
        // from the outermost element reaches the deepest.
        const DEPTH: usize = 20_000;
        let mut dom = Dom::new();
        let mut parent = dom.create_element("div");
        dom.append_child(dom.root, parent).unwrap();
        dom.set_attribute(parent, "class", "deep-root").unwrap();
        for _ in 1..DEPTH {
            let next = dom.create_element("div");
            dom.append_child(parent, next).unwrap();
            parent = next;
        }
        let sheet = spiral_fmt::parse_css(".deep-root { color: #010203; font-size: 20px; }")
            .expect("css parse");

        let mut cache = StyleCache::new(&sheet);
        let cached = cache.resolve(&dom, parent);
        let plain = ResolvedStyle::resolve(&dom, parent, &sheet);
        assert_eq!(cached.color, plain.color);
        assert_eq!(cached.font_size, plain.font_size);
        assert_eq!(cached.font_size, Some(Value::Length(20.0)));
        assert!(cached.color.is_some());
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
    fn without_inline_style_attributes_suppresses_the_inline_tranche() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        dom.set_attribute(div, "class", "box").expect("set class");
        dom.set_attribute(div, "style", "width: 42px")
            .expect("set style");
        let sheet = box_width_sheet(10.0);
        assert_eq!(
            ResolvedStyle::resolve(&dom, div, &sheet).width,
            Some(Value::Length(42.0)),
            "the inline attribute wins without filtering"
        );

        let filtered = without_inline_style_attributes(&dom);
        assert_eq!(
            ResolvedStyle::resolve(&filtered, div, &sheet).width,
            Some(Value::Length(10.0)),
            "the filtered view falls back to the selector rule"
        );
        assert_eq!(
            filtered.get_attribute(div, "style"),
            None,
            "the style attribute is gone"
        );
        assert_eq!(
            filtered.get_attribute(div, "class"),
            Some("box"),
            "other attributes survive"
        );
        assert_eq!(
            dom.get_attribute(div, "style"),
            Some("width: 42px"),
            "the original DOM is untouched"
        );

        let mut default_dom = Dom::new();
        let plain = default_dom.create_element("div");
        default_dom.append_child(default_dom.root, plain).unwrap();
        default_dom
            .set_attribute(plain, "style", "height: 8px")
            .expect("set style");
        let default_style = ResolvedStyle::default();
        assert_eq!(
            ResolvedStyle::resolve(
                &without_inline_style_attributes(&default_dom),
                plain,
                &Stylesheet::default()
            )
            .height,
            default_style.height,
            "with no rule and no attribute the height falls back to initial"
        );
    }

    fn box_width_sheet(width: f32) -> Stylesheet {
        spiral_fmt::parse_css(&format!(".box {{ width: {width}px; }}")).expect("css")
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
    fn custom_property_maps_are_shared_without_leaking_to_siblings() {
        // M3-96: nodes that declare no custom properties share
        // their parent's computed custom map by reference; a
        // sibling that redeclares a custom property must get
        // its own map and leave the shared one untouched.
        let mut dom = Dom::new();
        let root = dom.create_element("div");
        dom.append_child(dom.root, root).unwrap();
        dom.set_attribute(root, "class", "root").unwrap();
        let plain = dom.create_element("span");
        dom.append_child(root, plain).unwrap();
        dom.set_attribute(plain, "class", "plain").unwrap();
        let override_child = dom.create_element("span");
        dom.append_child(root, override_child).unwrap();
        dom.set_attribute(override_child, "class", "override")
            .unwrap();
        let grandchild = dom.create_element("em");
        dom.append_child(override_child, grandchild).unwrap();
        let sheet = spiral_fmt::parse_css(
            ".root { --accent: 10px; } \
             .plain { width: var(--accent); } \
             .override { --accent: 25px; } \
             em { height: var(--accent); }",
        )
        .expect("css parse");
        let mut cache = StyleCache::new(&sheet);
        let _ = cache.resolve(&dom, root);
        let plain_style = cache.resolve(&dom, plain);
        let override_style = cache.resolve(&dom, override_child);
        let grandchild_style = cache.resolve(&dom, grandchild);
        assert_eq!(plain_style.width, Some(Value::Length(10.0)));
        assert_eq!(override_style.width, None);
        assert_eq!(grandchild_style.height, Some(Value::Length(25.0)));
        // Resolving the plain sibling after the override still
        // sees the shared root value, not the override's map.
        let plain_again = ResolvedStyle::resolve(&dom, plain, &sheet);
        assert_eq!(plain_again.width, Some(Value::Length(10.0)));
    }

    #[test]
    fn custom_property_initial_removes_inherited_value_for_descendants() {
        let mut dom = Dom::new();
        let parent = dom.create_element("div");
        dom.append_child(dom.root, parent).unwrap();
        dom.set_attribute(parent, "class", "parent").unwrap();
        let child = dom.create_element("span");
        dom.append_child(parent, child).unwrap();
        dom.set_attribute(child, "class", "child").unwrap();
        let grandchild = dom.create_element("em");
        dom.append_child(child, grandchild).unwrap();
        let sheet = spiral_fmt::parse_css(
            ".parent { --accent: 10px; } \
             .child { --accent: initial; width: var(--accent, 4px); } \
             em { height: var(--accent, 6px); }",
        )
        .expect("css parse");
        let child_style = ResolvedStyle::resolve(&dom, child, &sheet);
        let grandchild_style = ResolvedStyle::resolve(&dom, grandchild, &sheet);
        assert_eq!(child_style.width, Some(Value::Length(4.0)));
        assert_eq!(grandchild_style.height, Some(Value::Length(6.0)));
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
    fn not_is_where_match_selector_lists() {
        let mut dom = Dom::new();
        let root = dom.create_element("div");
        dom.append_child(dom.root, root).unwrap();
        let plain = dom.create_element("p");
        dom.append_child(root, plain).unwrap();
        dom.set_attribute(plain, "class", "a b").expect("class");
        let skipped = dom.create_element("p");
        dom.append_child(root, skipped).unwrap();
        dom.set_attribute(skipped, "class", "skip").expect("class");
        let sheet = spiral_fmt::parse_css(
            "p:not(.skip) { width: 11px; } \
             p:is(.a, .missing) { height: 12px; } \
             p:where(.a) { margin-top: 3px; } \
             div p:not(:is(.a)) { padding-top: 4px; } \
             p:not(.a,,) { top: 9px; }",
        )
        .expect("css");
        let plain_style = ResolvedStyle::resolve(&dom, plain, &sheet);
        assert_eq!(plain_style.width, Some(Value::Length(11.0)));
        assert_eq!(plain_style.height, Some(Value::Length(12.0)));
        assert_eq!(plain_style.margin_top, Value::Length(3.0));
        // Nested :not(:is(.a)) excludes the .a element.
        assert_eq!(plain_style.padding_top, Value::Length(0.0));
        // The invalid-argument rule never matches.
        assert_eq!(plain_style.top, None);
        let skipped_style = ResolvedStyle::resolve(&dom, skipped, &sheet);
        assert_eq!(skipped_style.width, None);
        assert_eq!(skipped_style.height, None);
        // No author margin-top matches, so the UA `p`
        // margin (1em at the default size, M3-41) applies.
        assert_eq!(skipped_style.margin_top, Value::Length(16.0));
        // …while :not(:is(.a)) applies to it, combinator
        // in the outer selector included.
        assert_eq!(skipped_style.padding_top, Value::Length(4.0));
    }

    #[test]
    fn not_is_where_pseudo_class_direct() {
        let mut dom = Dom::new();
        let p = dom.create_element("p");
        dom.append_child(dom.root, p).unwrap();
        dom.set_attribute(p, "class", "a").expect("class");
        assert!(matches_pseudo_class(&dom, p, "not", Some(".skip")));
        assert!(!matches_pseudo_class(&dom, p, "not", Some(".a")));
        assert!(matches_pseudo_class(&dom, p, "is", Some(".a, .b")));
        assert!(matches_pseudo_class(&dom, p, "where", Some(".a")));
        // Missing or unparseable arguments never match.
        assert!(!matches_pseudo_class(&dom, p, "not", None));
        assert!(!matches_pseudo_class(&dom, p, "is", Some("")));
        assert!(!matches_pseudo_class(&dom, p, "not", Some(".a,,")));
        // :has() over a childless element matches
        // nothing (there is no descendant or sibling).
        assert!(!matches_pseudo_class(&dom, p, "has", Some("*")));
    }

    #[test]
    fn has_pseudo_class_matches_relatives() {
        // section > (h2, div.wrap > span.deep, p.next)
        let mut dom = Dom::new();
        let section = dom.create_element("section");
        dom.append_child(dom.root, section).unwrap();
        let heading = dom.create_element("h2");
        dom.append_child(section, heading).unwrap();
        let wrap = dom.create_element("div");
        dom.append_child(section, wrap).unwrap();
        dom.set_attribute(wrap, "class", "wrap").expect("class");
        let deep = dom.create_element("span");
        dom.append_child(wrap, deep).unwrap();
        dom.set_attribute(deep, "class", "deep").expect("class");
        let next = dom.create_element("p");
        dom.append_child(section, next).unwrap();
        dom.set_attribute(next, "class", "next").expect("class");

        // Implicit descendant scope, child scope, and
        // chained compounds through a descendant.
        assert!(matches_pseudo_class(&dom, section, "has", Some(".deep")));
        assert!(matches_pseudo_class(&dom, section, "has", Some("> .wrap")));
        assert!(matches_pseudo_class(
            &dom,
            section,
            "has",
            Some(".wrap .deep")
        ));
        assert!(!matches_pseudo_class(&dom, section, "has", Some("> .deep")));
        // The anchor itself is not its own descendant:
        // `.wrap` on the anchor does not satisfy a
        // descendant `.wrap` requirement.
        assert!(matches_pseudo_class(&dom, wrap, "has", Some(".deep")));
        assert!(!matches_pseudo_class(
            &dom,
            wrap,
            "has",
            Some(".wrap .deep")
        ));
        // Sibling scopes from the heading.
        assert!(matches_pseudo_class(&dom, heading, "has", Some("+ .wrap")));
        assert!(matches_pseudo_class(&dom, heading, "has", Some("~ .next")));
        assert!(!matches_pseudo_class(&dom, heading, "has", Some("+ .next")));
        // Selector lists and unparseable arguments.
        assert!(matches_pseudo_class(
            &dom,
            section,
            "has",
            Some(".missing, > .wrap")
        ));
        assert!(!matches_pseudo_class(&dom, section, "has", Some(".a,,")));
        assert!(!matches_pseudo_class(&dom, section, "has", None));
        // Through the cascade: only the section with a
        // matching descendant takes the declaration.
        let sheet = spiral_fmt::parse_css(
            "section:has(> .wrap) { width: 7px; } section:has(.missing) { height: 9px; }",
        )
        .expect("css");
        let style = ResolvedStyle::resolve(&dom, section, &sheet);
        assert_eq!(style.width, Some(Value::Length(7.0)));
        assert_eq!(style.height, None);
    }

    #[test]
    fn is_and_where_specificity_drive_the_cascade() {
        let mut dom = Dom::new();
        let p = dom.create_element("p");
        dom.append_child(dom.root, p).unwrap();
        dom.set_attribute(p, "id", "x").expect("id");
        dom.set_attribute(p, "class", "a").expect("class");
        let sheet = spiral_fmt::parse_css(
            "p:is(#x, .a) { width: 1px; } #x { width: 2px; } \
             p:where(#x) { height: 1px; } .a { height: 2px; }",
        )
        .expect("css");
        let style = ResolvedStyle::resolve(&dom, p, &sheet);
        // :is() specificity is (1,0,1) from its #x
        // argument, beating the later bare #x rule (1,0,0).
        assert_eq!(style.width, Some(Value::Length(1.0)));
        // :where() contributes nothing, so the class rule
        // (0,1,0) beats p:where(#x) at (0,0,1).
        assert_eq!(style.height, Some(Value::Length(2.0)));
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
    fn media_rules_are_not_evaluated_by_resolve_itself() {
        // Style resolution has no media context, so
        // @media contents never apply through resolve();
        // LayoutEngine evaluates @media/@supports against
        // its viewport during layout (M3-13; see the
        // conditional-rule tests below).
        let (_, _, style) = styled("@media screen { div { width: 5px; } }");
        assert_eq!(style.width, None);
    }

    /// Resolve a lone `div` at a conditional-evaluation
    /// viewport: parse, bake conditional rules for the
    /// given viewport size, then resolve.
    fn styled_media(css: &str, width: f32, height: f32) -> ResolvedStyle {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let sheet = spiral_fmt::parse_css(css).expect("css parse");
        let media = MediaContext::from_viewport(width, height);
        let baked = Stylesheet {
            rules: evaluate_conditional_rules(&sheet.rules, &media),
        };
        ResolvedStyle::resolve(&dom, div, &baked)
    }

    #[test]
    fn media_types_and_negation_evaluate() {
        let width = |css: &str| styled_media(css, 1024.0, 768.0).width;
        assert_eq!(
            width("@media screen { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@media all { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@media only screen { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(width("@media print { div { width: 5px; } }"), None);
        assert_eq!(width("@media not screen { div { width: 5px; } }"), None);
        assert_eq!(
            width("@media not print { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(width("@media tv { div { width: 5px; } }"), None);
        // An empty query list matches everything.
        assert_eq!(
            width("@media { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // Comma lists are OR; one match is enough.
        assert_eq!(
            width("@media print, (min-width: 600px) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@media print, (min-width: 2000px) { div { width: 5px; } }"),
            None
        );
        // Malformed queries never match, `not` included.
        assert_eq!(width("@media screen and { div { width: 5px; } }"), None);
        assert_eq!(width("@media not screen and { div { width: 5px; } }"), None);
    }

    #[test]
    fn media_width_height_and_orientation_features_evaluate() {
        let at = |css: &str, w: f32, h: f32| styled_media(css, w, h).width;
        let wide = "@media (min-width: 600px) { div { width: 5px; } }";
        assert_eq!(at(wide, 1024.0, 768.0), Some(Value::Length(5.0)));
        assert_eq!(at(wide, 320.0, 768.0), None);
        assert_eq!(
            at(
                "@media (max-width: 600px) { div { width: 5px; } }",
                320.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            at(
                "@media (width: 1024px) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            at(
                "@media (min-height: 700px) and (max-height: 800px) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        // Bare exact feature: non-zero dimension.
        assert_eq!(
            at("@media (width) { div { width: 5px; } }", 1024.0, 768.0),
            Some(Value::Length(5.0))
        );
        // Orientation at the harness-like viewports.
        let land = "@media (orientation: landscape) { div { width: 5px; } }";
        assert_eq!(at(land, 1024.0, 768.0), Some(Value::Length(5.0)));
        assert_eq!(at(land, 600.0, 900.0), None);
        assert_eq!(
            at(
                "@media (orientation: portrait) { div { width: 5px; } }",
                600.0,
                900.0
            ),
            Some(Value::Length(5.0))
        );
        // Keyword values are ASCII case-insensitive.
        assert_eq!(
            at(
                "@media (orientation: LANDSCAPE) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            at(
                "@media (orientation: PORTRAIT) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            None
        );
        // Aspect ratio by cross multiplication: 1024x768
        // is exactly 4/3.
        assert_eq!(
            at(
                "@media (aspect-ratio: 4/3) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            at(
                "@media (min-aspect-ratio: 16/9) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            None
        );
        // Range syntax evaluates against the viewport
        // (M3-78): value-first, feature-first and
        // chained forms, plus `not` negation.
        assert_eq!(
            at(
                "@media (width > 600px) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            at(
                "@media (width > 2000px) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            None
        );
        assert_eq!(
            at(
                "@media (600px < width) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            at(
                "@media (400px <= width < 1200px) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            at(
                "@media (400px <= width < 1000px) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            None
        );
        assert_eq!(
            at(
                "@media not (width > 2000px) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        // Unknown features are false (and negate cleanly).
        assert_eq!(
            at(
                "@media (unknown-feature: 1) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            None
        );
        assert_eq!(
            at(
                "@media not (unknown-feature: 1) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
    }

    #[test]
    fn media_lengths_anchor_units() {
        let at = |css: &str, w: f32, h: f32| styled_media(css, w, h).width;
        // em/rem in media queries anchor at 16px:
        // 40em = 640px.
        assert_eq!(
            at(
                "@media (min-width: 40em) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            at(
                "@media (min-width: 40em) { div { width: 5px; } }",
                320.0,
                768.0
            ),
            None
        );
        assert_eq!(
            at(
                "@media (min-width: 40rem) { div { width: 5px; } }",
                320.0,
                768.0
            ),
            None
        );
        // Viewport units resolve against the viewport:
        // 50vw at 1024 is 512, so max-width: 50vw fails.
        assert_eq!(
            at(
                "@media (max-width: 50vw) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            None
        );
        assert_eq!(
            at(
                "@media (min-width: 50vw) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        // Absolute units: 10in = 960px.
        assert_eq!(
            at(
                "@media (min-width: 10in) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
        // Unitless non-zero and negative lengths are
        // invalid queries and never match.
        assert_eq!(
            at(
                "@media (min-width: 600) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            None
        );
        assert_eq!(
            at(
                "@media (min-width: -5px) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            None
        );
        assert_eq!(
            at(
                "@media (min-width: 0) { div { width: 5px; } }",
                1024.0,
                768.0
            ),
            Some(Value::Length(5.0))
        );
    }

    #[test]
    fn media_range_and_remaining_features_evaluate() {
        let width = |css: &str| styled_media(css, 1024.0, 768.0).width;
        let yes = |cond: &str| width(&format!("@media {} {{ div {{ width: 5px; }} }}", cond));
        // Height, equality, reversed-chained and
        // aspect-ratio ranges.
        assert_eq!(yes("(height >= 768px)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(height > 768px)"), None);
        assert_eq!(yes("(width = 1024px)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(1200px > width > 400px)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(aspect-ratio > 1/1)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(aspect-ratio < 1/1)"), None);
        // Compact spelling without spaces.
        assert_eq!(yes("(width>600px)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(width<=600px)"), None);
        // Resolution at the 96dpi anchor.
        assert_eq!(yes("(resolution: 1dppx)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(resolution: 96dpi)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(resolution: 2dppx)"), None);
        assert_eq!(yes("(min-resolution: 2dppx)"), None);
        assert_eq!(yes("(max-resolution: 2dppx)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(resolution > 1dppx)"), None);
        assert_eq!(yes("(resolution >= 1dppx)"), Some(Value::Length(5.0)));
        // `infinite` is a valid resolution value: at
        // 1dppx only the `max-` and less-than forms hold.
        assert_eq!(yes("(resolution: infinite)"), None);
        assert_eq!(yes("(min-resolution: infinite)"), None);
        assert_eq!(yes("(max-resolution: infinite)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(resolution < infinite)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(resolution > infinite)"), None);
        assert_eq!(yes("(resolution >= infinite)"), None);
        assert_eq!(yes("(resolution = infinite)"), None);
        assert_eq!(
            width("@media not (resolution: infinite) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // Discrete features at this engine's values.
        assert_eq!(yes("(grid: 0)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(grid: 1)"), None);
        assert_eq!(yes("(grid)"), None);
        assert_eq!(yes("(monochrome: 0)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(min-monochrome: 1)"), None);
        assert_eq!(yes("(color-index: 0)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(color-gamut: srgb)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(color-gamut: p3)"), None);
        assert_eq!(yes("(color-gamut)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(update: fast)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(update: slow)"), None);
        assert_eq!(yes("(dynamic-range: standard)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(dynamic-range: high)"), None);
        // `highest` is no `dynamic-range` value, so the
        // query is malformed and `not` cannot rescue it.
        assert_eq!(yes("(dynamic-range: highest)"), None);
        assert_eq!(
            width("@media not (dynamic-range: highest) { div { width: 5px; } }"),
            None
        );
        assert_eq!(yes("(inverted-colors: none)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(forced-colors: none)"), Some(Value::Length(5.0)));
        assert_eq!(
            yes("(environment-blending: opaque)"),
            Some(Value::Length(5.0))
        );
        assert_eq!(yes("(environment-blending: subtractive)"), None);
        assert_eq!(
            width("@media not (environment-blending: subtractive) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // `multiply` is no `environment-blending` value.
        assert_eq!(yes("(environment-blending: multiply)"), None);
        assert_eq!(
            yes("(prefers-reduced-transparency: no-preference)"),
            Some(Value::Length(5.0))
        );
        // No `horizontal`/`vertical` media features
        // exist: both are unsupported (false) and negate.
        assert_eq!(yes("(horizontal)"), None);
        assert_eq!(yes("(vertical)"), None);
        assert_eq!(
            width("@media not (horizontal) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(yes("(scan: progressive)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(scan: interlace)"), None);
        assert_eq!(
            width("@media not (scan: interlace) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // `interlaced` is no `scan` value.
        assert_eq!(yes("(scan: interlaced)"), None);
        // Deprecated device aliases track the viewport.
        assert_eq!(yes("(min-device-width: 600px)"), Some(Value::Length(5.0)));
        assert_eq!(yes("(max-device-height: 100px)"), None);
        // Malformed ranges never match, `not` included;
        // a prefixed feature in range syntax is
        // malformed; an unknown feature is false and
        // negates.
        assert_eq!(yes("(width >)"), None);
        assert_eq!(yes("(> 600px)"), None);
        assert_eq!(yes("(min-width > 600px)"), None);
        assert_eq!(yes("(width > height)"), None);
        assert_eq!(width("@media not (width >) { div { width: 5px; } }"), None);
        assert_eq!(yes("(unknown-thing > 5px)"), None);
        assert_eq!(
            width("@media not (unknown-thing > 5px) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
    }

    #[test]
    fn media_preference_features_evaluate() {
        let width = |css: &str| styled_media(css, 1024.0, 768.0).width;
        assert_eq!(
            width("@media (prefers-color-scheme: light) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@media (prefers-color-scheme: dark) { div { width: 5px; } }"),
            None
        );
        assert_eq!(
            width("@media (prefers-reduced-motion: no-preference) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@media (prefers-reduced-motion: reduce) { div { width: 5px; } }"),
            None
        );
        assert_eq!(
            width("@media (hover: hover) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(width("@media (hover: none) { div { width: 5px; } }"), None);
        assert_eq!(
            width("@media (pointer: fine) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // Keyword values are ASCII case-insensitive, and
        // a recognised keyword negates instead of
        // invalidating the query.
        assert_eq!(
            width("@media (prefers-color-scheme: LIGHT) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@media (prefers-color-scheme: DARK) { div { width: 5px; } }"),
            None
        );
        assert_eq!(
            width("@media not (prefers-color-scheme: DARK) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@media (prefers-reduced-motion: NO-PREFERENCE) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@media (hover: HOVER) and (pointer: FINE) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
    }

    #[test]
    fn conditional_containment_scan_finds_nested_rules() {
        let contains = |css: &str| {
            let sheet = spiral_fmt::parse_css(css).expect("css parse");
            rules_contain_conditional(&sheet.rules)
        };
        assert!(!contains("div { width: 1px; }"));
        assert!(!contains("@layer a { div { width: 1px; } }"));
        assert!(!contains("@keyframes k { div { width: 1px; } }"));
        assert!(contains("@media screen { div { width: 1px; } }"));
        assert!(contains(
            "@supports (display: flex) { div { width: 1px; } }"
        ));
        assert!(contains(
            "@layer a { @media screen { div { width: 1px; } } }"
        ));
        assert!(contains(
            "@media screen { @layer a { div { width: 1px; } } }"
        ));
    }

    #[test]
    fn conditional_rules_splice_in_place_and_recurse() {
        // Cascade order is preserved: a matching @media
        // earlier than a plain rule loses to it.
        let style = styled_media(
            "@media screen { div { width: 1px; } } div { width: 2px; }",
            1024.0,
            768.0,
        );
        assert_eq!(style.width, Some(Value::Length(2.0)));
        let style = styled_media(
            "div { width: 2px; } @media screen { div { width: 1px; } }",
            1024.0,
            768.0,
        );
        assert_eq!(style.width, Some(Value::Length(1.0)));
        // Nested conditional rules recurse.
        let style = styled_media(
            "@media screen { @media (min-width: 600px) { div { width: 7px; } } }",
            1024.0,
            768.0,
        );
        assert_eq!(style.width, Some(Value::Length(7.0)));
        let style = styled_media(
            "@media screen { @media (min-width: 2000px) { div { width: 7px; } } }",
            1024.0,
            768.0,
        );
        assert_eq!(style.width, None);
        // @layer keeps its wrapper in both directions.
        let style = styled_media(
            "@media screen { @layer a { div { width: 3px; } } }",
            1024.0,
            768.0,
        );
        assert_eq!(style.width, Some(Value::Length(3.0)));
        let style = styled_media(
            "@layer a { @media (min-width: 600px) { div { width: 3px; } } }",
            1024.0,
            768.0,
        );
        assert_eq!(style.width, Some(Value::Length(3.0)));
        let style = styled_media(
            "@layer a { @media (min-width: 2000px) { div { width: 3px; } } }",
            1024.0,
            768.0,
        );
        assert_eq!(style.width, None);
    }

    #[test]
    fn supports_conditions_evaluate() {
        let width = |css: &str| styled_media(css, 1024.0, 768.0).width;
        assert_eq!(
            width("@supports (display: flex) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports (unknown-prop: 1) { div { width: 5px; } }"),
            None
        );
        assert_eq!(
            width("@supports not (unknown-prop: 1) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports (display: flex) and (width: 1px) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports (display: flex) and (unknown-prop: 1) { div { width: 5px; } }"),
            None
        );
        assert_eq!(
            width("@supports (unknown-prop: 1) or (display: flex) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports ((display: flex)) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports (not (unknown-prop: 1)) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // Empty declaration values do not hold.
        assert_eq!(width("@supports (display: ) { div { width: 5px; } }"), None);
        // Custom properties are supported.
        assert_eq!(
            width("@supports (--brand: 1) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports style(--brand: 1) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // selector() holds when the argument parses.
        assert_eq!(
            width("@supports selector(div.a, #b) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(width("@supports selector() { div { width: 5px; } }"), None);
        assert_eq!(
            width("@supports font-tech(color-COLRv1) { div { width: 5px; } }"),
            None
        );
        // Condition keywords are ASCII case-insensitive.
        assert_eq!(
            width("@supports (display: flex) AND (color: red) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports NOT (unknown-prop: 1) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // Quoted strings are skipped when balancing parens and
        // splitting on the declaration colon.
        assert_eq!(
            width("@supports (font-family: \")\") { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports (font-family: \"a:b\") { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports (font-family: \")\") and (display: flex) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // A declaration value containing a top-level
        // `and`/`or` word is still one declaration
        // condition (values are checked non-empty only).
        assert_eq!(
            width("@supports (font-family: A and B) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports (font-family: A or B) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports not (font-family: A and B) { div { width: 5px; } }"),
            None
        );
        assert_eq!(
            width("@supports (font-family: A and B) and (display: flex) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        assert_eq!(
            width("@supports ((font-family: A and B)) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // Vendor-prefixed known properties hold via their
        // canonical alias.
        assert_eq!(
            width("@supports (-webkit-flex-direction: column) { div { width: 5px; } }"),
            Some(Value::Length(5.0))
        );
        // @supports nested in @media recurses both ways.
        assert_eq!(
            width("@media screen { @supports (display: flex) { div { width: 6px; } } }"),
            Some(Value::Length(6.0))
        );
        assert_eq!(
            width("@media print { @supports (display: flex) { div { width: 6px; } } }"),
            None
        );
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
        // Unquoted url() reaches the cascade too (M3-78).
        let (_, _, style) = styled("div { background-image: url(/x.png); }");
        assert_eq!(style.background_image.as_deref(), Some("/x.png"));
        let (_, _, style) = styled("div { background: url(images/y.png) red; }");
        assert_eq!(style.background_image.as_deref(), Some("images/y.png"));
    }

    #[test]
    fn z_index_resolves_integer_auto_and_inherit() {
        let (_, _, style) = styled("div { z-index: -3; }");
        assert_eq!(style.z_index, Some(-3));
        let (_, _, style) = styled("div { z-index: auto; }");
        assert_eq!(style.z_index, None);
        let (_, _, style) = styled("div { width: 1px; }");
        assert_eq!(style.z_index, None);
        // Not inherited by default; explicit inherit
        // takes the parent's level.
        let (dom, _, child, sheet) =
            two_elements("div { z-index: 4; } p { z-index: inherit; }", "div", "p");
        assert_eq!(ResolvedStyle::resolve(&dom, child, &sheet).z_index, Some(4));
        let (dom, _, child, sheet) = two_elements("div { z-index: 4; }", "div", "p");
        assert_eq!(ResolvedStyle::resolve(&dom, child, &sheet).z_index, None);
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
        // `display` value agree. A closed `dialog` is the
        // one block tag that resolves to `none`.
        let invalid = spiral_fmt::parse_css("* { display: 1px; }").expect("css parse");
        let blocks = BLOCK_TAGS
            .iter()
            .filter(|tag| **tag != "dialog")
            .map(|tag| (*tag, "block"));
        let hidden = HIDDEN_TAGS.iter().map(|tag| (*tag, "none"));
        for (tag, display) in blocks
            .chain(hidden)
            .chain([("span", "inline"), ("dialog", "none")])
        {
            let mut dom = Dom::new();
            let node = dom.create_element(tag);
            dom.append_child(dom.root, node).unwrap();
            for sheet in [&sheet, &invalid] {
                let style = ResolvedStyle::resolve(&dom, node, sheet);
                assert_eq!(style.display, display, "<{tag}>");
            }
        }
        // An open `dialog` is a block.
        let mut dom = Dom::new();
        let node = dom.create_element("dialog");
        dom.append_child(dom.root, node).unwrap();
        dom.set_attribute(node, "open", "").expect("open attr");
        assert_eq!(ResolvedStyle::resolve(&dom, node, &sheet).display, "block");
    }

    #[test]
    fn html_default_styles() {
        fn style_for(tag: &str, css: &str) -> ResolvedStyle {
            let mut dom = Dom::new();
            let node = dom.create_element(tag);
            dom.append_child(dom.root, node).unwrap();
            let sheet = spiral_fmt::parse_css(css).expect("css parse");
            ResolvedStyle::resolve(&dom, node, &sheet)
        }
        fn approx(a: f32, b: f32) -> bool {
            (a - b).abs() < 0.01
        }

        // Display defaults (HTML Standard §15.3).
        for tag in [
            "main",
            "figure",
            "blockquote",
            "pre",
            "form",
            "article",
            "aside",
            "nav",
            "section",
            "header",
            "footer",
            "address",
            "fieldset",
            "details",
            "summary",
            "search",
            "center",
            "figcaption",
            "hgroup",
            "listing",
            "plaintext",
            "xmp",
            "dd",
            "dt",
            "dl",
            "menu",
            "dir",
        ] {
            assert_eq!(style_for(tag, "").display, "block", "<{tag}>");
        }
        assert_eq!(style_for("li", "").display, "list-item");
        assert_eq!(style_for("table", "").display, "table");
        assert_eq!(style_for("caption", "").display, "table-caption");
        assert_eq!(style_for("colgroup", "").display, "table-column-group");
        assert_eq!(style_for("col", "").display, "table-column");
        assert_eq!(style_for("thead", "").display, "table-header-group");
        assert_eq!(style_for("tbody", "").display, "table-row-group");
        assert_eq!(style_for("tfoot", "").display, "table-footer-group");
        assert_eq!(style_for("tr", "").display, "table-row");
        assert_eq!(style_for("td", "").display, "table-cell");
        assert_eq!(style_for("th", "").display, "table-cell");
        assert_eq!(style_for("input", "").display, "inline-block");
        assert_eq!(style_for("button", "").display, "inline-block");
        assert_eq!(style_for("select", "").display, "inline-block");
        assert_eq!(style_for("textarea", "").display, "inline-block");
        assert_eq!(style_for("span", "").display, "inline");

        // Heading sizes scale with the parent size, and
        // the standard's block margins apply (pixel
        // equivalents at the default size; see the UA
        // sheet docs for the `em` limitation).
        let headings = [
            ("h1", 32.0, 21.44),
            ("h2", 24.0, 19.92),
            ("h3", 18.72, 18.72),
            ("h4", 16.0, 21.28),
            ("h5", 13.28, 22.18),
            ("h6", 10.72, 24.98),
        ];
        for (tag, px, margin) in headings {
            let style = style_for(tag, "");
            assert!(
                approx(style.font_size_px(), px),
                "<{tag}> font size {} vs {px}",
                style.font_size_px()
            );
            assert_eq!(
                style.margin_top,
                Value::Length(margin),
                "<{tag}> margin-top"
            );
            assert_eq!(
                style.margin_bottom,
                Value::Length(margin),
                "<{tag}> margin-bottom"
            );
        }
        // A heading inside a larger parent scales up.
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        let h1 = dom.create_element("h1");
        dom.append_child(div, h1).unwrap();
        let sheet = spiral_fmt::parse_css("div { font-size: 20px; }").expect("css parse");
        let style = ResolvedStyle::resolve(&dom, h1, &sheet);
        assert!(
            approx(style.font_size_px(), 40.0),
            "h1 in 20px div: {}",
            style.font_size_px()
        );

        // Body and flow-content margins/padding.
        let body = style_for("body", "");
        for margin in [
            body.margin_top.clone(),
            body.margin_right.clone(),
            body.margin_bottom.clone(),
            body.margin_left.clone(),
        ] {
            assert_eq!(margin, Value::Length(8.0));
        }
        for tag in ["p", "blockquote", "figure", "pre", "listing", "xmp"] {
            let style = style_for(tag, "");
            assert_eq!(style.margin_top, Value::Length(16.0), "<{tag}> margin-top");
            assert_eq!(
                style.margin_bottom,
                Value::Length(16.0),
                "<{tag}> margin-bottom"
            );
        }
        for tag in ["blockquote", "figure"] {
            let style = style_for(tag, "");
            assert_eq!(
                style.margin_left,
                Value::Length(40.0),
                "<{tag}> margin-left"
            );
            assert_eq!(
                style.margin_right,
                Value::Length(40.0),
                "<{tag}> margin-right"
            );
        }
        for tag in ["ul", "ol", "dl", "menu", "dir"] {
            let style = style_for(tag, "");
            assert_eq!(style.margin_top, Value::Length(16.0), "<{tag}> margin-top");
        }
        for tag in ["ul", "ol", "menu", "dir"] {
            assert_eq!(
                style_for(tag, "").padding_left,
                Value::Length(40.0),
                "<{tag}> padding-left"
            );
        }
        assert_eq!(
            style_for("dl", "").padding_left,
            Value::Length(0.0),
            "<dl> padding-left"
        );
        assert_eq!(style_for("dd", "").margin_left, Value::Length(40.0));
        // A list nested in a list loses its block margins.
        let mut dom = Dom::new();
        let outer = dom.create_element("ul");
        dom.append_child(dom.root, outer).unwrap();
        let inner = dom.create_element("ul");
        dom.append_child(outer, inner).unwrap();
        let sheet = spiral_fmt::parse_css("").expect("css parse");
        assert_eq!(
            ResolvedStyle::resolve(&dom, inner, &sheet).margin_top,
            Value::Length(0.0)
        );

        // Relative/absolute font-size keywords and the
        // `sub`/`sup` defaults compose through the UA sheet.
        assert!(approx(style_for("big", "").font_size_px(), 19.2));
        assert!(approx(style_for("small", "").font_size_px(), 16.0 / 1.2));
        let sub = style_for("sub", "");
        assert_eq!(sub.vertical_align, "sub");
        assert!(approx(sub.font_size_px(), 16.0 / 1.2));
        assert_eq!(style_for("sup", "").vertical_align, "super");
        assert!(approx(
            style_for("small", "small { font-size: large; }").font_size_px(),
            18.0
        ));

        // `white-space` resolves and inherits; `pre` uses
        // `pre`, as do the other pre-like elements.
        assert_eq!(style_for("pre", "").white_space, "pre");
        assert_eq!(style_for("listing", "").white_space, "pre");
        assert_eq!(style_for("xmp", "").white_space, "pre");
        assert_eq!(style_for("textarea", "").white_space, "pre-wrap");
        assert_eq!(style_for("nobr", "").white_space, "nowrap");
        assert_eq!(style_for("div", "").white_space, "normal");
        let mut dom = Dom::new();
        let pre = dom.create_element("pre");
        dom.append_child(dom.root, pre).unwrap();
        let span = dom.create_element("span");
        dom.append_child(pre, span).unwrap();
        let sheet = spiral_fmt::parse_css("").expect("css parse");
        assert_eq!(
            ResolvedStyle::resolve(&dom, span, &sheet).white_space,
            "pre"
        );

        // An unknown `display` keyword is dropped: the UA
        // default applies, an earlier valid author rule
        // still wins over a later bogus one, and a bogus
        // two-keyword value is dropped whole.
        assert_eq!(style_for("div", "div { display: bogus; }").display, "block");
        assert_eq!(
            style_for("span", "span { display: bogus; }").display,
            "inline"
        );
        assert_eq!(
            style_for("div", "div { display: flex; } div { display: bogus; }").display,
            "flex"
        );
        assert_eq!(
            style_for(
                "div",
                "div { display: flex; } div { display: inline bogus; }"
            )
            .display,
            "flex"
        );
        assert_eq!(style_for("div", "div { display: 1px; }").display, "block");
        // A valid two-keyword value still resolves.
        assert_eq!(
            style_for("div", "div { display: inline-grid; }").display,
            "inline-grid"
        );
        assert_eq!(
            style_for("div", "div { display: block flex; }").display,
            "flex"
        );
        // Through `var()`: a valid substitution works, an
        // invalid one is invalid at computed-value time
        // and behaves as `unset` (initial `inline` for
        // `display`), not as the earlier rule.
        assert_eq!(
            style_for("div", ":root { --d: flex; } div { display: var(--d); }").display,
            "flex"
        );
        assert_eq!(
            style_for(
                "div",
                ":root { --d: bogus; } div { display: flex; } div { display: var(--d); }"
            )
            .display,
            "inline"
        );
        // The same dropping applies to `white-space`.
        assert_eq!(
            style_for(
                "div",
                "div { white-space: pre; } div { white-space: bogus; }"
            )
            .white_space,
            "pre"
        );
        assert_eq!(
            style_for("div", "div { white-space: bogus; }").white_space,
            "normal"
        );

        // Author rules still override the UA sheet.
        let style = style_for("p", "p { margin-top: 0px; }");
        assert_eq!(style.margin_top, Value::Length(0.0));
        assert_eq!(style.margin_bottom, Value::Length(16.0));
        let style = style_for("h1", "h1 { font-size: 10px; }");
        assert_eq!(style.font_size, Some(Value::Length(10.0)));
    }

    #[test]
    fn pre_preserves_whitespace_in_layout() {
        fn lines_of(html: &str, width: f32) -> Vec<(String, f32)> {
            let dom = spiral_fmt::parse_html(html).expect("html parse");
            let sheet = spiral_fmt::Stylesheet::default();
            let layout = crate::LayoutEngine::new(width, 600.0)
                .layout(&dom, &sheet)
                .expect("layout");
            fn collect(node: &crate::LayoutNode, out: &mut Vec<(String, f32)>) {
                if !node.lines.is_empty() {
                    out.extend(node.lines.iter().map(|line| (line.text.clone(), line.x)));
                    return;
                }
                for child in &node.children {
                    collect(child, out);
                }
            }
            let mut out = Vec::new();
            collect(&layout, &mut out);
            out
        }
        let page = |inner: &str| format!("<html><body style=\"margin:0\">{inner}</body></html>");

        // `pre` preserves runs of spaces and segment
        // breaks; the same text in a plain `div` collapses
        // to one line.
        let pre = lines_of(&page("<pre>a  b\n  c</pre>"), 800.0);
        assert_eq!(pre.len(), 2, "pre lines: {pre:?}");
        assert_eq!(pre[0].0, "a  b");
        assert_eq!(pre[1].0, "  c");
        assert!(
            pre[1].0.starts_with("  "),
            "indentation is in the line text"
        );
        let div = lines_of(&page("<div>a  b\n  c</div>"), 800.0);
        assert_eq!(div.len(), 1, "collapsed div lines: {div:?}");
        assert!(div[0].0.contains("a b c"), "collapsed text: {:?}", div[0].0);

        // A blank line inside `pre` is a line of its own,
        // and tabs expand to the next 8-column tab stop.
        let blank = lines_of(&page("<pre>a\n\nb</pre>"), 800.0);
        assert_eq!(blank.len(), 3, "blank-line pre lines: {blank:?}");
        assert_eq!(blank[1].0, "");
        assert_eq!(
            lines_of(&page("<pre>a\n<span>\n</span>b</pre>"), 800.0)
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<Vec<_>>(),
            ["a", "", "b"],
            "break split across text nodes"
        );
        assert_eq!(
            lines_of(&page("<pre><span>\n</span>a</pre>"), 800.0)
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<Vec<_>>(),
            ["", "a"],
            "leading break in a newline-only text node"
        );
        let tabs = lines_of(&page("<pre>a\tb</pre>"), 800.0);
        assert_eq!(tabs.len(), 1, "tab pre lines: {tabs:?}");
        assert_eq!(tabs[0].0, "a       b");

        // `pre` does not soft-wrap; `pre-wrap` does, and
        // `nowrap` suppresses wrapping in a narrow box.
        let long = "aaaa bbbb cccc dddd eeee ffff";
        let pre_long = lines_of(&page(&format!("<pre>{long}</pre>")), 120.0);
        assert_eq!(pre_long.len(), 1, "pre long lines: {pre_long:?}");
        let wrap_long = lines_of(
            &page(&format!(
                "<div style=\"white-space: pre-wrap\">{long}</div>"
            )),
            120.0,
        );
        assert!(wrap_long.len() > 1, "pre-wrap lines: {wrap_long:?}");
        let nowrap_long = lines_of(
            &page(&format!("<div style=\"white-space: nowrap\">{long}</div>")),
            120.0,
        );
        assert_eq!(nowrap_long.len(), 1, "nowrap lines: {nowrap_long:?}");

        // `pre-line` preserves breaks but collapses spaces.
        let pre_line = lines_of(
            &page("<div style=\"white-space: pre-line\">a   b\nc</div>"),
            800.0,
        );
        assert_eq!(pre_line.len(), 2, "pre-line lines: {pre_line:?}");
        assert_eq!(pre_line[0].0, "a b");
        assert_eq!(pre_line[1].0, "c");
    }
}
