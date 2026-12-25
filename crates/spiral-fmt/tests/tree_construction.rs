//! Tree-construction regression tests (task M3-58): the insertion
//! mode behaviours the WPT parser baseline measures, pinned here
//! at the public `parse_html` surface.

use spiral_dom::{Dom, Namespace, Node, NodeId};

fn parse(source: &str) -> Dom {
    spiral_fmt::parse_html(source).expect("parse")
}

fn elements(dom: &Dom, tag: &str) -> Vec<NodeId> {
    dom.descendants(dom.root)
        .map(|(id, _)| id)
        .filter(|&id| dom.get_tag(id) == Some(tag))
        .collect()
}

fn one(dom: &Dom, tag: &str) -> NodeId {
    let found = elements(dom, tag);
    assert_eq!(found.len(), 1, "expected one <{tag}>, got {}", found.len());
    found[0]
}

fn child_tags(dom: &Dom, parent: NodeId) -> Vec<String> {
    dom.get_children(parent)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| dom.get_tag(id).map(str::to_string))
        .collect()
}

fn text_content(dom: &Dom, parent: NodeId) -> String {
    dom.descendants(parent)
        .filter_map(|(id, _)| dom.get_text(id).map(|t| t.content.clone()))
        .collect()
}

#[test]
fn head_void_elements_do_not_nest_following_siblings() {
    let dom = parse("<head><meta charset=utf-8><link href=x><base href=y><title>t</title><p>body");
    let head = one(&dom, "head");
    assert_eq!(child_tags(&dom, head), ["meta", "link", "base", "title"]);
    for tag in ["meta", "link", "base"] {
        let id = one(&dom, tag);
        assert!(
            dom.get_children(id).unwrap_or_default().is_empty(),
            "<{tag}> must have no children"
        );
    }
}

#[test]
fn second_body_and_html_merge_attributes_instead_of_nesting() {
    let dom = parse("<body class=a><body id=b class=z><html lang=en>text");
    let body = one(&dom, "body");
    assert_eq!(dom.get_attribute(body, "class"), Some("a"));
    assert_eq!(dom.get_attribute(body, "id"), Some("b"));
    let html = one(&dom, "html");
    assert_eq!(dom.get_attribute(html, "lang"), Some("en"));
    assert_eq!(text_content(&dom, body), "text");
}

#[test]
fn headings_list_items_and_options_close_their_predecessor() {
    let dom = parse("<h1>one<h2>two");
    let body = one(&dom, "body");
    assert_eq!(child_tags(&dom, body), ["h1", "h2"]);

    let dom = parse("<ul><li>one<li>two</ul>");
    let ul = one(&dom, "ul");
    assert_eq!(child_tags(&dom, ul), ["li", "li"]);

    let dom = parse("<select><option>a<option>b</select>");
    let select = one(&dom, "select");
    assert_eq!(child_tags(&dom, select), ["option", "option"]);
}

#[test]
fn svg_and_math_elements_get_their_namespaces() {
    let dom = parse(
        "<svg viewBox=\"0 0 1 1\"><foreignObject><div>x</div></foreignObject>\
         <circle r=\"1\"/></svg><math><mi>y</mi></math>",
    );
    let svg = one(&dom, "svg");
    assert_eq!(dom.get_namespace(svg), Some(Namespace::Svg));
    assert_eq!(dom.get_attribute(svg, "viewBox"), Some("0 0 1 1"));
    let foreign = one(&dom, "foreignObject");
    assert_eq!(dom.get_namespace(foreign), Some(Namespace::Svg));
    assert_eq!(dom.get_parent(foreign), Some(svg));
    let circle = one(&dom, "circle");
    assert_eq!(dom.get_namespace(circle), Some(Namespace::Svg));
    assert_eq!(dom.get_parent(circle), Some(svg));
    // The self-closing circle did not stay open: <math> is its sibling.
    let math = one(&dom, "math");
    assert_eq!(dom.get_namespace(math), Some(Namespace::Mathml));
    assert_eq!(dom.get_parent(math), dom.get_parent(svg));
    let mi = one(&dom, "mi");
    assert_eq!(dom.get_namespace(mi), Some(Namespace::Mathml));
    let div = one(&dom, "div");
    assert_eq!(dom.get_namespace(div), Some(Namespace::Html));
}

#[test]
fn breakout_tag_pops_out_of_foreign_content() {
    let dom = parse("<svg><g><div>x</div></g></svg>");
    let div = one(&dom, "div");
    assert_eq!(dom.get_namespace(div), Some(Namespace::Html));
    assert_eq!(dom.get_parent(div), Some(one(&dom, "body")));
    assert_eq!(text_content(&dom, div), "x");
}

#[test]
fn plaintext_swallows_the_rest_of_the_input_as_text() {
    let dom = parse("<p>a<plaintext><b>not bold");
    let plaintext = one(&dom, "plaintext");
    assert_eq!(text_content(&dom, plaintext), "<b>not bold");
    assert!(elements(&dom, "b").is_empty());
}

#[test]
fn frameset_document_has_frameset_instead_of_body() {
    let dom = parse("<frameset><frame><noframes>fallback</noframes></frameset>");
    assert!(elements(&dom, "body").is_empty());
    let html = one(&dom, "html");
    assert_eq!(child_tags(&dom, html), ["head", "frameset"]);
    let frameset = one(&dom, "frameset");
    assert_eq!(child_tags(&dom, frameset), ["frame", "noframes"]);
}

#[test]
fn comment_before_html_belongs_to_the_document() {
    let dom = parse("<!-- hi --><p>x");
    let children = dom.get_children(dom.root).expect("document children");
    assert!(matches!(
        dom.get_node(children[0]),
        Some(Node::Comment(c)) if c.content == " hi "
    ));
    assert_eq!(dom.get_tag(children[1]), Some("html"));
}

#[test]
fn script_double_escape_keeps_inner_end_tag_as_text() {
    let dom = parse("<script><!--<script></script> --></script>tail");
    let script = one(&dom, "script");
    assert_eq!(text_content(&dom, script), "<!--<script></script> -->");
    assert_eq!(text_content(&dom, one(&dom, "body")), "tail");
}

#[test]
fn empty_script_and_style_have_no_text_child() {
    let dom = parse("<script></script><style></style>");
    for tag in ["script", "style"] {
        let id = one(&dom, tag);
        assert!(
            dom.get_children(id).unwrap_or_default().is_empty(),
            "<{tag}> must have no children"
        );
    }
}

#[test]
fn form_end_tag_removes_only_the_form_from_the_stack() {
    let dom = parse("<form><div></form><span>x</span>");
    let span = one(&dom, "span");
    let div = one(&dom, "div");
    assert_eq!(dom.get_parent(span), Some(div));
    assert_eq!(dom.get_parent(div), Some(one(&dom, "form")));
}

#[test]
fn hidden_input_stays_in_table_other_input_is_fostered() {
    let dom = parse("<table><input type=hidden><tr><td>x</td></tr></table>");
    let input = one(&dom, "input");
    assert_eq!(dom.get_parent(input), Some(one(&dom, "table")));

    let dom = parse("<table><input type=text><tr><td>x</td></tr></table>");
    let input = one(&dom, "input");
    assert_eq!(dom.get_parent(input), Some(one(&dom, "body")));
}

#[test]
fn lowercase_doctype_leaves_no_stray_text() {
    let dom = parse("<!doctype html><p>x");
    let body = one(&dom, "body");
    assert_eq!(child_tags(&dom, body), ["p"]);
    assert_eq!(text_content(&dom, body), "x");
}

#[test]
fn title_rcdata_decodes_entities_but_not_tags() {
    let dom = parse("<title>&lt;x&gt;</title>");
    assert_eq!(text_content(&dom, one(&dom, "title")), "<x>");
}

#[test]
fn pre_open_tag_skips_one_following_newline() {
    let dom = parse("<pre>\nfoo</pre>");
    assert_eq!(text_content(&dom, one(&dom, "pre")), "foo");
    let dom = parse("<pre>\n\nfoo</pre>");
    assert_eq!(text_content(&dom, one(&dom, "pre")), "\nfoo");
}

#[test]
fn stray_end_p_creates_an_empty_p_element() {
    let dom = parse("<div></div></p>");
    let body = one(&dom, "body");
    assert_eq!(child_tags(&dom, body), ["div", "p"]);
}

#[test]
fn image_start_tag_is_treated_as_img() {
    let dom = parse("<image src=x>");
    assert!(elements(&dom, "image").is_empty());
    assert_eq!(elements(&dom, "img").len(), 1);
}

#[test]
fn ruby_annotations_close_each_other() {
    let dom = parse("<ruby>a<rb>b<rt>c");
    let ruby = one(&dom, "ruby");
    assert_eq!(child_tags(&dom, ruby), ["rb", "rt"]);
}

#[test]
fn select_in_table_closes_on_table_start_tag() {
    let dom = parse("<table><select><option>a<tr><td>b");
    let td = one(&dom, "td");
    assert_eq!(text_content(&dom, td), "b");
    let select = one(&dom, "select");
    assert_eq!(dom.get_parent(select), Some(one(&dom, "body")));
}

#[test]
fn markup_declaration_with_multibyte_text_does_not_panic() {
    // Byte 7 of the rest after `<!` falls inside a multi-byte
    // character in both inputs; slicing the `&str` there panicked.
    for source in ["<!éééé><p>x", "<!🎉🎉><p>x"] {
        let dom = parse(source);
        let body = one(&dom, "body");
        assert_eq!(text_content(&dom, body), "x", "source: {source}");
    }
}

#[test]
fn self_closing_foreign_rawtext_tags_do_not_swallow_following_content() {
    let dom = parse("<svg><title/><rect/></svg><p>after</p>");
    let svg = one(&dom, "svg");
    let rect = one(&dom, "rect");
    assert_eq!(dom.get_parent(rect), Some(svg));
    let p = one(&dom, "p");
    assert_eq!(dom.get_parent(p), Some(one(&dom, "body")));
    assert_eq!(text_content(&dom, p), "after");

    let dom = parse("<svg><style/><circle/></svg><p>after</p>");
    assert_eq!(dom.get_parent(one(&dom, "circle")), Some(one(&dom, "svg")));
    assert_eq!(text_content(&dom, one(&dom, "p")), "after");

    let dom = parse("<svg><script/><circle/></svg><p>after</p>");
    assert_eq!(dom.get_parent(one(&dom, "circle")), Some(one(&dom, "svg")));
    assert_eq!(text_content(&dom, one(&dom, "p")), "after");
}

#[test]
fn svg_title_is_an_html_integration_point() {
    let dom = parse("<svg><title><b>bold</b></title></svg>");
    let title = one(&dom, "title");
    assert_eq!(dom.get_namespace(title), Some(Namespace::Svg));
    let b = one(&dom, "b");
    assert_eq!(dom.get_parent(b), Some(title));
    assert_eq!(text_content(&dom, b), "bold");
}

#[test]
fn ignored_rawtext_tags_in_select_do_not_hijack_the_tokeniser() {
    let dom = parse("<select><title>a</select><p>after</p>");
    assert!(elements(&dom, "title").is_empty());
    let p = one(&dom, "p");
    assert_eq!(dom.get_parent(p), Some(one(&dom, "body")));
    assert_eq!(text_content(&dom, p), "after");

    let dom = parse("<select><plaintext></select><p>after</p>");
    assert!(elements(&dom, "plaintext").is_empty());
    assert_eq!(text_content(&dom, one(&dom, "p")), "after");
}

#[test]
fn ignored_title_in_frameset_do_not_hijack_the_tokeniser() {
    let dom = parse("<frameset><title>x<frame></frameset>");
    assert!(elements(&dom, "title").is_empty());
    let frame = one(&dom, "frame");
    assert_eq!(dom.get_parent(frame), Some(one(&dom, "frameset")));
}

#[test]
fn button_end_tag_does_not_steal_enclosing_formatting_marker() {
    // `<td>` pushes the marker; `</button>` must not pop it, or
    // the outer `<b>` would be reconstructed inside the cell.
    let dom = parse("<p><b></p><table><tr><td><button></button>x</td></tr></table>");
    let td = one(&dom, "td");
    assert_eq!(text_content(&dom, td), "x");
    assert!(
        dom.descendants(td)
            .filter(|(id, _)| dom.get_tag(*id) == Some("b"))
            .count()
            == 0,
        "no <b> may be reconstructed inside the cell"
    );

    // `<template>` pushes the marker; `</button>` must not pop
    // it, or `</template>` would clear the outer `<b>` as well
    // and `x` would lose its formatting element. Reconstruction
    // clones the `<b>`, so assert some `<b>` carries the text.
    let dom = parse("<p><b></p><template><button></button></template>x");
    assert!(
        elements(&dom, "b")
            .iter()
            .any(|&b| text_content(&dom, b) == "x"),
        "x must remain inside a <b>"
    );
}

#[test]
fn noframes_end_tag_pops_the_element_in_frameset() {
    let dom = parse("<frameset><noframes>fallback</noframes><frame></frameset>");
    let frameset = one(&dom, "frameset");
    assert_eq!(child_tags(&dom, frameset), ["noframes", "frame"]);
    assert_eq!(text_content(&dom, one(&dom, "noframes")), "fallback");
    assert_eq!(dom.get_parent(one(&dom, "frame")), Some(frameset));
}

#[test]
fn foreign_integration_points_are_scope_boundaries() {
    // `</div>` must not walk past `<foreignObject>` to close the
    // outer `<div>`: the text stays in the `<p>` inside it.
    let dom = parse("<div><svg><path><foreignObject><p></div>a");
    let p = one(&dom, "p");
    assert_eq!(
        dom.get_tag(dom.get_parent(p).expect("p parent")),
        Some("foreignObject")
    );
    assert_eq!(text_content(&dom, p), "a");

    // The inner `<p>` must not close the outer `<p>` across the
    // SVG `<desc>` scope boundary.
    let dom = parse("<!DOCTYPE html><p><svg><desc><p>");
    let ps = elements(&dom, "p");
    assert_eq!(ps.len(), 2);
    assert_eq!(
        dom.get_tag(dom.get_parent(ps[1]).expect("inner p parent")),
        Some("desc")
    );

    // Likewise across a MathML text integration point.
    let dom = parse("<p><math><mi><p>");
    let ps = elements(&dom, "p");
    assert_eq!(ps.len(), 2);
    assert_eq!(
        dom.get_tag(dom.get_parent(ps[1]).expect("inner p parent")),
        Some("mi")
    );
}
