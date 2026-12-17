//! End-to-end tests for `<template>` contents fragments and
//! DOCTYPE nodes (task M2-03).
//!
//! Per WHATWG HTML §4.12.3 a template element's contents are
//! children of a `DocumentFragment` (the template contents),
//! never children of the element itself. These tests pin that
//! shape through the document parser and through the §12.4
//! fragment algorithm with a template context element, plus the
//! `DocumentType` node the tree builder records for a DOCTYPE.

use spiral_dom::{Dom, NodeId, NodeKind};
use spiral_fmt::{parse_html, parse_html_fragment};

fn find_first(dom: &Dom, tag: &str) -> NodeId {
    dom.descendants(dom.root)
        .map(|(id, _)| id)
        .find(|&id| dom.get_tag(id) == Some(tag))
        .unwrap_or_else(|| panic!("no <{tag}> element"))
}

fn text_content(dom: &Dom, id: NodeId) -> String {
    let mut out = String::new();
    for (node, _) in dom.descendants(id) {
        if let Some(t) = dom.get_text(node) {
            out.push_str(&t.content);
        }
    }
    out
}

fn ctx(tag: &str) -> (Dom, NodeId) {
    let mut dom = Dom::new();
    let body = dom.create_element("body");
    dom.append_child(dom.root, body).unwrap();
    let el = dom.create_element(tag);
    dom.append_child(body, el).unwrap();
    (dom, el)
}

#[test]
fn template_contents_are_fragment_children_not_element_children() {
    let dom =
        parse_html(r#"<div><template id="t"><span>hi</span>tail</template></div>"#).expect("parse");
    let template = find_first(&dom, "template");
    let attrs = dom.get_attributes(template).expect("template attrs");
    assert!(attrs.iter().any(|(k, v)| k == "id" && v == "t"));
    // The element itself has no children.
    assert_eq!(dom.get_children(template), Some(vec![]));
    let frag = dom
        .template_content(template)
        .expect("template contents fragment");
    assert_eq!(dom.node_kind(frag), Some(NodeKind::DocumentFragment));
    let frag_ref: &spiral_dom::DocumentFragment =
        dom.get_document_fragment(frag).expect("fragment payload");
    assert_eq!(frag_ref.host, Some(template));
    let children = dom.get_children(frag).expect("fragment children");
    assert_eq!(children.len(), 2);
    assert_eq!(dom.get_tag(children[0]), Some("span"));
    assert_eq!(dom.get_parent(children[0]), Some(frag));
    assert_eq!(text_content(&dom, children[0]), "hi");
    assert_eq!(
        dom.get_text(children[1]).map(|t| t.content.as_str()),
        Some("tail")
    );
    // Walking the template element does not descend into content.
    assert!(!dom
        .descendants(template)
        .any(|(id, _)| dom.get_tag(id) == Some("span")));
}

#[test]
fn nested_template_contents() {
    let dom = parse_html("<template><template><b>x</b></template></template>").expect("parse");
    let outer = find_first(&dom, "template");
    let outer_frag = dom.template_content(outer).expect("outer contents");
    let outer_kids = dom.get_children(outer_frag).expect("outer kids");
    assert_eq!(outer_kids.len(), 1);
    let inner = outer_kids[0];
    assert_eq!(dom.get_tag(inner), Some("template"));
    assert_eq!(dom.get_parent(inner), Some(outer_frag));
    let inner_frag = dom.template_content(inner).expect("inner contents");
    let inner_kids = dom.get_children(inner_frag).expect("inner kids");
    assert_eq!(inner_kids.len(), 1);
    assert_eq!(dom.get_tag(inner_kids[0]), Some("b"));
    assert_eq!(text_content(&dom, inner_kids[0]), "x");
}

#[test]
fn text_before_any_tag_in_template_lands_in_fragment() {
    let dom = parse_html("<template>hello <b>world</b></template>").expect("parse");
    let template = find_first(&dom, "template");
    let frag = dom.template_content(template).expect("contents");
    let children = dom.get_children(frag).expect("fragment children");
    assert_eq!(children.len(), 2);
    assert_eq!(
        dom.get_text(children[0]).map(|t| t.content.as_str()),
        Some("hello ")
    );
    assert_eq!(dom.get_tag(children[1]), Some("b"));
    assert_eq!(text_content(&dom, children[1]), "world");
}

#[test]
fn template_in_head_restores_head_mode() {
    let dom =
        parse_html("<head><template><title>inner</title></template></head><body>after</body>")
            .expect("parse");
    let template = find_first(&dom, "template");
    let head = find_first(&dom, "head");
    assert_eq!(dom.get_parent(template), Some(head));
    let frag = dom.template_content(template).expect("contents");
    let kids = dom.get_children(frag).expect("fragment children");
    assert_eq!(kids.len(), 1);
    assert_eq!(dom.get_tag(kids[0]), Some("title"));
    assert_eq!(text_content(&dom, kids[0]), "inner");
    // The body after </head> is parsed normally.
    let body = find_first(&dom, "body");
    assert_eq!(text_content(&dom, body), "after");
}

#[test]
fn template_in_table_accepts_rows_and_restores_table_mode() {
    let dom = parse_html(
        "<table><template><tr><td>cell</td></tr></template><tr><td>after</td></tr></table>",
    )
    .expect("parse");
    let template = find_first(&dom, "template");
    let table = find_first(&dom, "table");
    assert_eq!(dom.get_parent(template), Some(table));
    let frag = dom.template_content(template).expect("contents");
    assert!(
        dom.descendants(frag)
            .any(|(id, _)| dom.get_tag(id) == Some("td")),
        "template contents should hold the row's cell"
    );
    assert_eq!(text_content(&dom, frag), "cell");
    // The row after </template> is a real table row, and the
    // template's cell is not a table descendant.
    assert!(dom
        .descendants(table)
        .any(|(id, _)| dom.get_tag(id) == Some("td") && text_content(&dom, id) == "after"));
    assert!(!dom.descendants(table).any(|(id, _)| dom
        .get_text(id)
        .map(|t| t.content == "cell")
        .unwrap_or(false)));
}

#[test]
fn template_close_clears_formatting_scope() {
    let dom = parse_html("<template><b>bold</template>after").expect("parse");
    let template = find_first(&dom, "template");
    let frag = dom.template_content(template).expect("contents");
    assert_eq!(text_content(&dom, frag), "bold");
    let body = find_first(&dom, "body");
    // A leading <template> is inserted in <head> ("in head"
    // template rule); the text after </template> closes the head
    // through the normal InHead path and lands in <body>, outside
    // the <b> that was open inside the template contents.
    let head = find_first(&dom, "head");
    assert_eq!(dom.get_parent(template), Some(head));
    let body_kids = dom.get_children(body).expect("body children");
    let after = body_kids
        .iter()
        .find(|&&id| {
            dom.get_text(id)
                .map(|t| t.content == "after")
                .unwrap_or(false)
        })
        .copied()
        .expect("text after </template> should be a body child");
    assert_eq!(dom.get_parent(after), Some(body));
}

#[test]
fn unclosed_template_and_stray_end_template_are_lenient() {
    let dom = parse_html("<template><div>open").expect("parse");
    let template = find_first(&dom, "template");
    let frag = dom.template_content(template).expect("contents");
    assert_eq!(text_content(&dom, frag), "open");

    let dom = parse_html("</template><p>x</p>").expect("parse");
    let p = find_first(&dom, "p");
    assert_eq!(text_content(&dom, p), "x");
}

#[test]
fn doctype_node_recorded_with_identifiers() {
    let dom = parse_html(
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD HTML 4.01//EN\" \
         \"http://www.w3.org/TR/html4/strict.dtd\"><html><body>x</body></html>",
    )
    .expect("parse");
    let dt_id = dom.doctype_id().expect("doctype node");
    assert_eq!(dom.node_kind(dt_id), Some(NodeKind::DocumentType));
    let dt: &spiral_dom::DocumentType = dom.get_document_type(dt_id).expect("doctype payload");
    assert_eq!(dt.name.to_ascii_lowercase(), "html");
    assert_eq!(dt.public_id, "-//W3C//DTD HTML 4.01//EN");
    assert_eq!(dt.system_id, "http://www.w3.org/TR/html4/strict.dtd");
    assert_eq!(dom.get_parent(dt_id), Some(dom.root));
    // Quirks handling is unchanged: HTML 4.01 Strict is no-quirks.
    assert!(!dom.quirks_mode());

    let dom = parse_html("<!DOCTYPE html><p>x</p>").expect("parse");
    let dt_id = dom.doctype_id().expect("doctype node");
    let dt = dom.get_document_type(dt_id).expect("doctype payload");
    assert_eq!(dt.name, "html");
    assert_eq!(dt.public_id, "");
    assert_eq!(dt.system_id, "");

    let dom = parse_html("<p>x</p>").expect("parse");
    assert_eq!(dom.doctype_id(), None);
}

#[test]
fn fragment_context_template_children_live_in_contents_fragment() {
    let (ctx_dom, ctx_id) = ctx("template");
    let frag = parse_html_fragment(&ctx_dom, ctx_id, "<div>x</div>tail").expect("fragment");
    assert_eq!(frag.nodes.len(), 2);
    assert_eq!(frag.dom.get_tag(frag.nodes[0]), Some("div"));
    assert_eq!(text_content(&frag.dom, frag.nodes[0]), "x");
    // Top-level nodes are owned by the synthetic template's
    // contents fragment, and the element itself stays childless.
    let parent = frag.dom.get_parent(frag.nodes[0]).expect("parent");
    assert_eq!(frag.dom.node_kind(parent), Some(NodeKind::DocumentFragment));
    let synthetic = frag
        .dom
        .get_document_fragment(parent)
        .expect("fragment payload")
        .host
        .expect("fragment host");
    assert_eq!(frag.dom.get_tag(synthetic), Some("template"));
    assert_eq!(frag.dom.get_children(synthetic), Some(vec![]));
    assert_eq!(frag.dom.template_content(synthetic), Some(parent));
}

#[test]
fn fragment_context_template_accepts_table_rows() {
    let (ctx_dom, ctx_id) = ctx("template");
    let frag = parse_html_fragment(&ctx_dom, ctx_id, "<tr><td>cell</td></tr>").expect("fragment");
    assert_eq!(frag.nodes.len(), 1);
    assert_eq!(frag.dom.get_tag(frag.nodes[0]), Some("tr"));
    assert!(frag
        .dom
        .descendants(frag.nodes[0])
        .any(|(id, _)| frag.dom.get_tag(id) == Some("td")));
    assert_eq!(text_content(&frag.dom, frag.nodes[0]), "cell");
}
