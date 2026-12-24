#![allow(deprecated)]

//! End-to-end layout completeness tests for M2-07: inline
//! formatting, flexbox, grid, floats/BFC, and positioning,
//! exercised through `LayoutEngine` with parsed CSS.

use spiral_css::CssParser;
use spiral_dom::{Dom, NodeId};
use spiral_gyre::{LayoutEngine, LayoutNode};

/// Shaped width at the default 16px sans face (M3-57):
/// layout measures bundled-font advances, so coordinate
/// expectations derive from the same shaping.
fn shaped(word: &str) -> f32 {
    spiral_gyre::fonts::shaped_width_px(word, spiral_gyre::TextFont::default(), 16.0)
}

fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < 1e-3,
        "{what}: {actual} vs shaped {expected}"
    );
}

fn layout_dom_css(dom: &Dom, css: &str, width: f32, height: f32) -> LayoutNode {
    let mut parser = CssParser::new();
    parser.parse(css).expect("CSS parse success");
    let engine = LayoutEngine::new(width, height);
    engine
        .layout(dom, parser.stylesheet())
        .expect("Layout success")
}

fn el(dom: &mut Dom, parent: NodeId, tag: &str, class: Option<&str>) -> NodeId {
    let node = dom.create_element(tag);
    dom.append_child(parent, node).unwrap();
    if let Some(class) = class {
        dom.set_attribute(node, "class", class).unwrap();
    }
    node
}

fn top(dom: &mut Dom, tag: &str, class: Option<&str>) -> NodeId {
    let root = dom.root;
    el(dom, root, tag, class)
}

fn txt(dom: &mut Dom, parent: NodeId, content: &str) -> NodeId {
    let node = dom.create_text(content);
    dom.append_child(parent, node).unwrap();
    node
}

fn find(node: &LayoutNode, node_id: NodeId) -> Option<&LayoutNode> {
    if node.node_id == node_id {
        return Some(node);
    }
    node.children.iter().find_map(|child| find(child, node_id))
}

fn box_of(layout: &LayoutNode, node_id: NodeId) -> &LayoutNode {
    find(layout, node_id).expect("layout node present")
}

// ---------------------------------------------------------------
// Inline formatting
// ---------------------------------------------------------------

#[test]
fn inline_text_wraps_at_container_width() {
    let mut dom = Dom::new();
    let p = top(&mut dom, "p", Some("p"));
    let text = txt(&mut dom, p, "aaaa bbbb cccc");
    let layout = layout_dom_css(&dom, ".p { width: 96px; }", 800.0, 600.0);
    let text_node = box_of(&layout, text);
    // Line 1: "aaaa bbbb" at shaped advances; line 2: "cccc".
    assert_close(
        text_node.box_model.content.width,
        shaped("aaaa") + shaped(" ") + shaped("bbbb"),
        "wrapped line 1 width",
    );
    assert_eq!(text_node.box_model.content.height, 40.0);
    assert_eq!(box_of(&layout, p).box_model.content.height, 40.0);
}

#[test]
fn inline_elements_share_a_line_with_collapsed_space() {
    let mut dom = Dom::new();
    let div = top(&mut dom, "div", Some("row"));
    let first = el(&mut dom, div, "span", None);
    txt(&mut dom, first, "aaaa");
    txt(&mut dom, div, " ");
    let second = el(&mut dom, div, "span", None);
    txt(&mut dom, second, "bb");
    let layout = layout_dom_css(&dom, ".row { width: 500px; }", 800.0, 600.0);
    // "aaaa" at its shaped advance, one collapsed space.
    assert_eq!(box_of(&layout, first).box_model.content.x, 0.0);
    assert_close(
        box_of(&layout, second).box_model.content.x,
        shaped("aaaa") + shaped(" "),
        "second span x",
    );
    assert_eq!(box_of(&layout, second).box_model.content.y, 0.0);
    assert_eq!(box_of(&layout, div).box_model.content.height, 20.0);
}

#[test]
fn inline_block_is_atomic_and_wraps() {
    let mut dom = Dom::new();
    let div = top(&mut dom, "div", Some("row"));
    let first = el(&mut dom, div, "div", Some("cell"));
    txt(&mut dom, first, "aa");
    let second = el(&mut dom, div, "div", Some("cell"));
    txt(&mut dom, second, "bb");
    let css = ".row { width: 100px; } .cell { display: inline-block; width: 60px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, first).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, second).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, second).box_model.content.y, 10.0);
    assert_eq!(box_of(&layout, div).box_model.content.height, 20.0);
}

#[test]
fn text_align_center_shifts_the_line() {
    let mut dom = Dom::new();
    let p = top(&mut dom, "p", Some("p"));
    let text = txt(&mut dom, p, "aaaa");
    let layout = layout_dom_css(
        &dom,
        ".p { width: 200px; text-align: center; }",
        800.0,
        600.0,
    );
    assert_close(
        box_of(&layout, text).box_model.content.x,
        (200.0 - shaped("aaaa")) / 2.0,
        "centred text x",
    );
}

#[test]
fn inline_element_padding_offsets_its_fragments() {
    let mut dom = Dom::new();
    let div = top(&mut dom, "div", Some("row"));
    txt(&mut dom, div, "a");
    let span = el(&mut dom, div, "span", Some("s"));
    txt(&mut dom, span, "bb");
    let css = ".row { width: 500px; } .s { margin-left: 5px; padding-left: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let span_node = box_of(&layout, span);
    // Shaped "a", then 5px margin + 10px padding.
    assert_close(
        span_node.box_model.content.x,
        shaped("a") + 15.0,
        "span content x",
    );
    assert_close(
        span_node.box_model.content.width,
        shaped("bb"),
        "span content width",
    );
    assert_eq!(span_node.box_model.padding.left, 10.0);
    assert_eq!(span_node.box_model.margin.left, 5.0);
}

// ---------------------------------------------------------------
// Flexbox
// ---------------------------------------------------------------

#[test]
fn flex_row_grows_items_to_fill_the_container() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("flex"));
    let items: Vec<NodeId> = (0..3)
        .map(|_| el(&mut dom, container, "div", Some("item")))
        .collect();
    let css =
        ".flex { display: flex; width: 300px; } .item { width: 50px; height: 20px; flex-grow: 1; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    for (index, item) in items.iter().enumerate() {
        let node = box_of(&layout, *item);
        assert_eq!(node.box_model.content.width, 100.0);
        assert_eq!(node.box_model.content.x, index as f32 * 100.0);
    }
    assert_eq!(box_of(&layout, container).box_model.content.height, 20.0);
}

#[test]
fn flex_shrink_respects_min_width_by_freezing() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("flex"));
    let first = el(&mut dom, container, "div", Some("item first"));
    let second = el(&mut dom, container, "div", Some("item"));
    let css = ".flex { display: flex; width: 200px; } \
               .item { width: 150px; height: 10px; flex-shrink: 1; } \
               .first { min-width: 120px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, first).box_model.content.width, 120.0);
    let second_node = box_of(&layout, second);
    assert_eq!(second_node.box_model.content.width, 80.0);
    assert_eq!(second_node.box_model.content.x, 120.0);
}

#[test]
fn flex_wrap_with_space_between() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("flex"));
    let items: Vec<NodeId> = (0..3)
        .map(|_| el(&mut dom, container, "div", Some("item")))
        .collect();
    let css =
        ".flex { display: flex; flex-wrap: wrap; justify-content: space-between; width: 300px; } \
               .item { width: 120px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, items[0]).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, items[1]).box_model.content.x, 180.0);
    assert_eq!(box_of(&layout, items[2]).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, items[2]).box_model.content.y, 10.0);
    assert_eq!(box_of(&layout, container).box_model.content.height, 20.0);
}

#[test]
fn flex_column_centers_on_both_axes() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("flex"));
    let item = el(&mut dom, container, "div", Some("item"));
    let css = ".flex { display: flex; flex-direction: column; justify-content: center; \
               align-items: center; width: 200px; height: 100px; } \
               .item { width: 40px; height: 20px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let node = box_of(&layout, item);
    assert_eq!(node.box_model.content.x, 80.0);
    assert_eq!(node.box_model.content.y, 40.0);
}

#[test]
fn flex_order_reorders_items_visually() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("flex"));
    let late = el(&mut dom, container, "div", Some("item late"));
    let early = el(&mut dom, container, "div", Some("item"));
    let css = ".flex { display: flex; width: 200px; } .item { width: 50px; height: 10px; } \
               .late { order: 2; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, early).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, late).box_model.content.x, 50.0);
}

#[test]
fn flex_stretch_fills_the_line_cross_size() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("flex"));
    let stretched = el(&mut dom, container, "div", Some("item"));
    txt(&mut dom, stretched, "aa");
    let fixed = el(&mut dom, container, "div", Some("item fixed"));
    let css = ".flex { display: flex; width: 200px; height: 60px; } \
               .item { width: 50px; } .fixed { height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, stretched).box_model.content.height, 60.0);
    assert_eq!(box_of(&layout, fixed).box_model.content.height, 10.0);
}

#[test]
fn flex_gap_and_auto_margin_distribution() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("flex"));
    let first = el(&mut dom, container, "div", Some("item"));
    let second = el(&mut dom, container, "div", Some("item push"));
    let css = ".flex { display: flex; gap: 10px; width: 300px; } \
               .item { width: 50px; height: 10px; } .push { margin-left: auto; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, first).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, second).box_model.content.x, 250.0);
}

// ---------------------------------------------------------------
// Grid
// ---------------------------------------------------------------

#[test]
fn grid_fr_columns_share_the_remaining_width() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("grid"));
    let items: Vec<NodeId> = (0..3)
        .map(|_| el(&mut dom, container, "div", Some("item")))
        .collect();
    let css = ".grid { display: grid; grid-template-columns: 100px 1fr 1fr; width: 400px; } \
               .item { height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let expected = [(0.0, 100.0), (100.0, 150.0), (250.0, 150.0)];
    for (item, (x, width)) in items.iter().zip(expected) {
        let node = box_of(&layout, *item);
        assert_eq!(node.box_model.content.x, x);
        assert_eq!(node.box_model.content.width, width);
    }
}

#[test]
fn grid_explicit_placement_and_auto_flow_around_it() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("grid"));
    let placed = el(&mut dom, container, "div", Some("item placed"));
    let auto = el(&mut dom, container, "div", Some("item"));
    let css = ".grid { display: grid; grid-template-columns: 100px 100px 100px; width: 300px; } \
               .item { height: 10px; } \
               .placed { grid-column-start: 2; grid-row-start: 2; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let placed_node = box_of(&layout, placed);
    assert_eq!(placed_node.box_model.content.x, 100.0);
    // Row 1 is 10px tall (the auto item), so row 2 starts at 10.
    assert_eq!(placed_node.box_model.content.y, 10.0);
    let auto_node = box_of(&layout, auto);
    assert_eq!(auto_node.box_model.content.x, 0.0);
    assert_eq!(auto_node.box_model.content.y, 0.0);
}

#[test]
fn grid_auto_placement_wraps_with_gaps() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("grid"));
    let items: Vec<NodeId> = (0..3)
        .map(|_| el(&mut dom, container, "div", Some("item")))
        .collect();
    let css =
        ".grid { display: grid; grid-template-columns: 100px 100px; gap: 10px; width: 210px; } \
               .item { height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, items[1]).box_model.content.x, 110.0);
    assert_eq!(box_of(&layout, items[2]).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, items[2]).box_model.content.y, 20.0);
    assert_eq!(box_of(&layout, container).box_model.content.height, 30.0);
}

#[test]
fn grid_item_spanning_two_columns_by_longhands() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("grid"));
    let wide = el(&mut dom, container, "div", Some("item wide"));
    let css = ".grid { display: grid; grid-template-columns: 100px 100px 100px; gap: 10px; width: 320px; } \
               .item { height: 10px; } .wide { grid-column-start: 1; grid-column-end: span 2; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    // Stretched across two tracks plus the gap between them.
    assert_eq!(box_of(&layout, wide).box_model.content.width, 210.0);
}

#[test]
fn grid_justify_items_centers_in_the_area() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("grid"));
    let item = el(&mut dom, container, "div", Some("item"));
    let css = ".grid { display: grid; grid-template-columns: 200px; justify-items: center; width: 200px; } \
               .item { width: 40px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, item).box_model.content.x, 80.0);
}

#[test]
fn subgrid_inherits_the_spanned_parent_tracks() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("grid"));
    let sub = el(&mut dom, container, "div", Some("sub"));
    let first = el(&mut dom, sub, "div", Some("cell"));
    let second = el(&mut dom, sub, "div", Some("cell"));
    let css = ".grid { display: grid; grid-template-columns: 100px 100px 100px; width: 300px; } \
               .sub { display: grid; grid-template-columns: subgrid; \
                       grid-column-start: 2; grid-column-end: 4; } \
               .cell { height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let first_node = box_of(&layout, first);
    let second_node = box_of(&layout, second);
    assert_eq!(first_node.box_model.content.x, 100.0);
    assert_eq!(first_node.box_model.content.width, 100.0);
    assert_eq!(second_node.box_model.content.x, 200.0);
    assert_eq!(second_node.box_model.content.width, 100.0);
}

#[test]
fn grid_item_can_be_a_flex_container() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("grid"));
    let item = el(&mut dom, container, "div", Some("flexitem"));
    let first = el(&mut dom, item, "div", Some("cell"));
    let second = el(&mut dom, item, "div", Some("cell"));
    let css = ".grid { display: grid; grid-template-columns: 200px; width: 200px; } \
               .flexitem { display: flex; height: 10px; } .cell { width: 50px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, first).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, second).box_model.content.x, 50.0);
}

// ---------------------------------------------------------------
// Floats, BFC, clearance
// ---------------------------------------------------------------

#[test]
fn float_is_out_of_flow_and_clear_pushes_below_it() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    let float = el(&mut dom, container, "div", Some("float"));
    let flow = el(&mut dom, container, "div", Some("flow"));
    let cleared = el(&mut dom, container, "div", Some("flow cleared"));
    let css = ".wrap { width: 200px; } \
               .float { float: left; width: 50px; height: 30px; } \
               .flow { height: 10px; } .cleared { clear: both; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, float).box_model.content.y, 0.0);
    // The in-flow block starts at the top, underlapping the float.
    assert_eq!(box_of(&layout, flow).box_model.content.y, 0.0);
    assert_eq!(box_of(&layout, cleared).box_model.content.y, 30.0);
    assert_eq!(box_of(&layout, container).box_model.content.height, 40.0);
}

#[test]
fn bfc_container_grows_to_contain_floats() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    el(&mut dom, container, "div", Some("float"));
    el(&mut dom, container, "div", Some("flow"));
    let css = ".wrap { width: 200px; overflow: hidden; } \
               .float { float: left; width: 50px; height: 30px; } .flow { height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, container).box_model.content.height, 30.0);
}

#[test]
fn non_bfc_container_ignores_float_height() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    el(&mut dom, container, "div", Some("float"));
    el(&mut dom, container, "div", Some("flow"));
    let css = ".wrap { width: 200px; } \
               .float { float: left; width: 50px; height: 30px; } .flow { height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, container).box_model.content.height, 10.0);
}

#[test]
fn inline_text_avoids_a_left_float() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    el(&mut dom, container, "div", Some("float"));
    let text = txt(&mut dom, container, "aa bb");
    let css = ".wrap { width: 200px; } .float { float: left; width: 50px; height: 20px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let text_node = box_of(&layout, text);
    assert_eq!(text_node.box_model.content.x, 50.0);
    assert_close(
        text_node.box_model.content.width,
        shaped("aa") + shaped(" ") + shaped("bb"),
        "float-avoiding text width",
    );
}

#[test]
fn bfc_sibling_narrows_beside_a_float() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    el(&mut dom, container, "div", Some("float"));
    let bfc = el(&mut dom, container, "div", Some("bfc"));
    let css = ".wrap { width: 200px; } \
               .float { float: left; width: 50px; height: 30px; } \
               .bfc { overflow: hidden; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let node = box_of(&layout, bfc);
    assert_eq!(node.box_model.content.x, 50.0);
    assert_eq!(node.box_model.content.width, 150.0);
}

#[test]
fn second_wide_float_drops_below_the_first() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    let first = el(&mut dom, container, "div", Some("float"));
    let second = el(&mut dom, container, "div", Some("float"));
    let css = ".wrap { width: 120px; } .float { float: left; width: 80px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, first).box_model.content.y, 0.0);
    let second_node = box_of(&layout, second);
    assert_eq!(second_node.box_model.content.x, 0.0);
    assert_eq!(second_node.box_model.content.y, 10.0);
}

// ---------------------------------------------------------------
// Positioning
// ---------------------------------------------------------------

#[test]
fn relative_offset_does_not_move_siblings() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    let moved = el(&mut dom, container, "div", Some("moved"));
    let sibling = el(&mut dom, container, "div", Some("sibling"));
    let css = ".wrap { width: 200px; } \
               .moved { position: relative; top: 10px; left: 5px; height: 10px; } \
               .sibling { height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let moved_node = box_of(&layout, moved);
    assert_eq!(moved_node.box_model.content.x, 5.0);
    assert_eq!(moved_node.box_model.content.y, 10.0);
    assert_eq!(box_of(&layout, sibling).box_model.content.y, 10.0);
}

#[test]
fn absolute_positions_against_the_relative_parent_padding_box() {
    let mut dom = Dom::new();
    let parent = top(&mut dom, "div", Some("parent"));
    el(&mut dom, parent, "div", Some("flow"));
    let abs = el(&mut dom, parent, "div", Some("abs"));
    let after = el(&mut dom, parent, "div", Some("flow"));
    let css = ".parent { position: relative; width: 200px; height: 100px; padding: 10px; } \
               .flow { height: 10px; } \
               .abs { position: absolute; top: 20px; left: 30px; width: 40px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let abs_node = box_of(&layout, abs);
    // Padding box origin is the border box origin (no border);
    // padding does not offset the containing block.
    assert_eq!(abs_node.box_model.content.x, 30.0);
    assert_eq!(abs_node.box_model.content.y, 20.0);
    // Flow position is unaffected: the second in-flow child
    // sits directly under the first, inside the padding.
    assert_eq!(box_of(&layout, after).box_model.content.y, 20.0);
}

#[test]
fn absolute_right_bottom_and_stretch_insets() {
    let mut dom = Dom::new();
    let parent = top(&mut dom, "div", Some("parent"));
    let corner = el(&mut dom, parent, "div", Some("corner"));
    let stretched = el(&mut dom, parent, "div", Some("stretched"));
    let css = ".parent { position: relative; width: 200px; height: 100px; } \
               .corner { position: absolute; right: 10px; bottom: 10px; width: 40px; height: 10px; } \
               .stretched { position: absolute; left: 10px; right: 10px; top: 5px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let corner_node = box_of(&layout, corner);
    assert_eq!(corner_node.box_model.content.x, 150.0);
    assert_eq!(corner_node.box_model.content.y, 80.0);
    let stretched_node = box_of(&layout, stretched);
    assert_eq!(stretched_node.box_model.content.x, 10.0);
    assert_eq!(stretched_node.box_model.content.width, 180.0);
}

#[test]
fn fixed_positions_against_the_viewport_through_static_ancestors() {
    let mut dom = Dom::new();
    let outer = top(&mut dom, "div", Some("outer"));
    let fixed = el(&mut dom, outer, "div", Some("fixed"));
    let css = ".outer { margin: 50px; width: 200px; height: 100px; } \
               .fixed { position: fixed; top: 15px; left: 25px; width: 10px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let node = box_of(&layout, fixed);
    assert_eq!(node.box_model.content.x, 25.0);
    assert_eq!(node.box_model.content.y, 15.0);
}

#[test]
fn absolute_without_positioned_ancestor_uses_the_viewport() {
    let mut dom = Dom::new();
    let outer = top(&mut dom, "div", Some("outer"));
    let abs = el(&mut dom, outer, "div", Some("abs"));
    let css = ".outer { margin: 50px; width: 200px; height: 100px; } \
               .abs { position: absolute; right: 10px; bottom: 10px; width: 40px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let node = box_of(&layout, abs);
    assert_eq!(node.box_model.content.x, 750.0);
    assert_eq!(node.box_model.content.y, 580.0);
}

#[test]
fn sticky_stays_in_flow_at_the_static_position() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    let sticky = el(&mut dom, container, "div", Some("sticky"));
    let sibling = el(&mut dom, container, "div", Some("sibling"));
    let css = ".wrap { width: 200px; } \
               .sticky { position: sticky; top: 10px; height: 10px; } .sibling { height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, sticky).box_model.content.y, 0.0);
    assert_eq!(box_of(&layout, sibling).box_model.content.y, 10.0);
}

// ---------------------------------------------------------------
// Sizing rules
// ---------------------------------------------------------------

#[test]
fn border_box_sizing_end_to_end() {
    let mut dom = Dom::new();
    let div = top(&mut dom, "div", Some("box"));
    let css = ".box { box-sizing: border-box; width: 100px; height: 50px; padding: 10px; border: 5px solid black; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let node = box_of(&layout, div);
    assert_eq!(node.box_model.content.width, 70.0);
    assert_eq!(node.box_model.content.height, 20.0);
}

#[test]
fn min_and_max_width_clamp_the_block() {
    let mut dom = Dom::new();
    let capped = top(&mut dom, "div", Some("capped"));
    let floored = top(&mut dom, "div", Some("floored"));
    let css = ".capped { width: 500px; max-width: 200px; height: 10px; } \
               .floored { width: 50px; min-width: 120px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, capped).box_model.content.width, 200.0);
    assert_eq!(box_of(&layout, floored).box_model.content.width, 120.0);
}

#[test]
fn percentage_height_needs_a_definite_parent_height() {
    let mut dom = Dom::new();
    let indefinite = top(&mut dom, "div", Some("auto"));
    let child_a = el(&mut dom, indefinite, "div", Some("half"));
    txt(&mut dom, child_a, "aa");
    let definite = top(&mut dom, "div", Some("fixed"));
    let child_b = el(&mut dom, definite, "div", Some("half"));
    let css = ".half { height: 50%; } .fixed { height: 100px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    // Auto parent: 50% behaves as auto, height is the text line.
    assert_eq!(box_of(&layout, child_a).box_model.content.height, 20.0);
    assert_eq!(box_of(&layout, child_b).box_model.content.height, 50.0);
}

#[test]
fn bfc_blocks_parent_child_margin_collapsing() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    let child = el(&mut dom, container, "div", Some("child"));
    let css = ".wrap { overflow: hidden; margin-top: 10px; width: 200px; } \
               .child { margin-top: 25px; height: 10px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let container_node = box_of(&layout, container);
    assert_eq!(container_node.box_model.margin.top, 10.0);
    // Child margin applies inside: 10 (container top) + 25.
    assert_eq!(box_of(&layout, child).box_model.content.y, 35.0);
}

#[test]
fn bottom_margin_collapses_despite_top_padding() {
    // Review round 1 regression: bottom collapse-through must
    // not depend on top separation.
    let mut dom = Dom::new();
    let wrap = top(&mut dom, "div", Some("wrap"));
    el(&mut dom, wrap, "div", Some("child"));
    let css = ".wrap { padding-top: 10px; width: 200px; } \
               .child { height: 50px; margin-bottom: 30px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    let wrap_node = box_of(&layout, wrap);
    assert_eq!(wrap_node.box_model.content.height, 50.0);
    assert_eq!(wrap_node.box_model.margin.bottom, 30.0);
}

#[test]
fn whitespace_only_text_is_not_a_flex_or_grid_item() {
    // Review round 1 regression: whitespace-only text runs
    // between items must not generate anonymous items (or gaps).
    let mut dom = Dom::new();
    let flex = top(&mut dom, "div", Some("flex"));
    let first = el(&mut dom, flex, "div", Some("item"));
    txt(&mut dom, flex, "   ");
    let second = el(&mut dom, flex, "div", Some("item"));
    let css = ".flex { display: flex; gap: 10px; width: 300px; } \
               .item { width: 50px; height: 20px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, first).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, second).box_model.content.x, 60.0);
    assert_eq!(box_of(&layout, flex).children.len(), 2);

    let mut dom = Dom::new();
    let grid = top(&mut dom, "div", Some("grid"));
    let g_first = el(&mut dom, grid, "div", Some("item"));
    txt(&mut dom, grid, "   ");
    let g_second = el(&mut dom, grid, "div", Some("item"));
    let css =
        ".grid { display: grid; grid-template-columns: 50px 50px; gap: 10px; width: 200px; } \
               .item { height: 20px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert_eq!(box_of(&layout, g_first).box_model.content.x, 0.0);
    assert_eq!(box_of(&layout, g_second).box_model.content.x, 60.0);
    assert_eq!(box_of(&layout, grid).children.len(), 2);
}

#[test]
fn display_none_removes_the_subtree_from_flow_and_tree() {
    let mut dom = Dom::new();
    let container = top(&mut dom, "div", Some("wrap"));
    el(&mut dom, container, "div", Some("flow"));
    let gone = el(&mut dom, container, "div", Some("gone"));
    let after = el(&mut dom, container, "div", Some("flow"));
    let css =
        ".wrap { width: 200px; } .flow { height: 10px; } .gone { display: none; height: 99px; }";
    let layout = layout_dom_css(&dom, css, 800.0, 600.0);
    assert!(find(&layout, gone).is_none());
    assert_eq!(box_of(&layout, after).box_model.content.y, 10.0);
}
