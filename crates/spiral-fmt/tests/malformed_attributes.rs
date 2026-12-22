//! Malformed markup that used to crash the parser (M3-43): `=` where an
//! attribute name should start, misnested tables, and end tags with
//! nothing to close.

use spiral_dom::{Dom, NodeId};
use spiral_fmt::{parse_html, parse_html_fragment};

/// The attributes of the first element with this tag.
fn attributes(html: &str, tag: &str) -> Vec<(String, String)> {
    let dom = parse_html(html).expect("parse");
    let (id, _) = dom
        .descendants(dom.root)
        .find(|&(id, _)| dom.get_tag(id) == Some(tag))
        .expect("element");
    dom.get_attributes(id)
        .map(|attributes| attributes.to_vec())
        .unwrap_or_default()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|&(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// The body's contents as compact markup: `<tag>...</>`.
fn body(html: &str) -> String {
    fn write(dom: &Dom, id: NodeId, out: &mut String) {
        if let Some(text) = dom.get_text(id) {
            out.push_str(&text.content);
        }
        if let Some(tag) = dom.get_tag(id) {
            out.push_str(&format!("<{tag}>"));
        }
        for child in dom.get_children(id).unwrap_or_default() {
            write(dom, child, out);
        }
        if dom.get_tag(id).is_some() {
            out.push_str("</>");
        }
    }
    let dom = parse_html(html).expect("parse");
    let (body, _) = dom
        .descendants(dom.root)
        .find(|&(id, _)| dom.get_tag(id) == Some("body"))
        .expect("body");
    let mut out = String::new();
    for child in dom.get_children(body).unwrap_or_default() {
        write(&dom, child, &mut out);
    }
    out
}

#[test]
fn equals_starts_an_attribute_name() {
    for (html, expected) in [
        ("<p =x>", &[("=x", "")][..]),
        ("<p =>", &[("=", "")]),
        ("<p ==>", &[("=", "")]),
        ("<p =x=y>", &[("=x", "y")]),
        ("<p/=x>", &[("=x", "")]),
        ("<p a=1 =x>", &[("a", "1"), ("=x", "")]),
        ("<p a=\"1\"=x>", &[("a", "1"), ("=x", "")]),
        ("<p a='1'=x>", &[("a", "1"), ("=x", "")]),
        ("<p a=\"1\"b=\"2\">", &[("a", "1"), ("b", "2")]),
        ("<p a = 1>", &[("a", "1")]),
    ] {
        assert_eq!(attributes(html, "p"), pairs(expected), "{html}");
    }
}

#[test]
fn cells_and_rows_close_the_open_one() {
    for (html, expected) in [
        (
            "<table><td><td>",
            "<table><tbody><tr><td></><td></></></></>",
        ),
        (
            "<table><tr><tr><td><td><span><th><span>X</table>",
            "<table><tbody><tr></><tr><td></><td><span></></><th><span>X</></></></></>",
        ),
        (
            "<table><tr><td>a<tbody><tr><td>b</table>c",
            "<table><tbody><tr><td>a</></></><tbody><tr><td>b</></></></>c",
        ),
        (
            "<table><caption>a<td>b",
            "<table><caption>a</><tbody><tr><td>b</></></></>",
        ),
        (
            "<table><col><td>b",
            "<table><colgroup><col></></><tbody><tr><td>b</></></></>",
        ),
    ] {
        assert_eq!(body(html), expected, "{html}");
    }
}

#[test]
fn a_table_nests_in_a_cell_but_not_in_a_table() {
    for (html, expected) in [
        (
            "<table><td><table><td>x</table>y",
            "<table><tbody><tr><td><table><tbody><tr><td>x</></></></>y</></></></>",
        ),
        ("<table><table>", "<table></><table></>"),
        (
            "<table><tr><table>",
            "<table><tbody><tr></></></><table></>",
        ),
    ] {
        assert_eq!(body(html), expected, "{html}");
    }
}

#[test]
fn cell_content_stays_in_the_cell() {
    assert_eq!(
        body("<table><tr><td><p>a</p></td><td><b>x</b></td></tr></table>after"),
        "<table><tbody><tr><td><p>a</></><td><b>x</></></></></>after"
    );
    assert_eq!(
        body("<table>foo<tr><td>bar</table>"),
        "foo<table><tbody><tr><td>bar</></></></>"
    );
}

#[test]
fn stray_end_tags_keep_the_document_open() {
    let dom = parse_html("<head></title><a><h1></a>").expect("parse");
    assert_eq!(dom.get_children(dom.root).expect("children").len(), 1);
    parse_html(
        "<caption><head></button><html>x<a></title><select><!doctype html></template>\
         <head></h2></style><col><h1></a>",
    )
    .expect("parse");
}

/// Every order of table tags ends, as a document and inside every
/// table context element. A token that is retried without progress
/// overflows the stack, which aborts this test binary.
#[test]
fn every_short_table_sequence_ends() {
    const TAGS: [&str; 17] = [
        "<table>",
        "</table>",
        "<caption>",
        "<colgroup>",
        "<col>",
        "<tbody>",
        "</tbody>",
        "<tr>",
        "</tr>",
        "<td>",
        "</td>",
        "<select>",
        "<template>",
        "</template>",
        "<b>",
        "</b>",
        "x",
    ];
    let mut context_dom = Dom::new();
    let contexts = [
        "table", "tbody", "tr", "td", "caption", "colgroup", "template",
    ]
    .map(|tag| context_dom.create_element(tag));
    for a in TAGS {
        for b in TAGS {
            for c in TAGS {
                let html = format!("{a}{b}{c}");
                parse_html(&format!("<table>{html}")).expect("parse");
                for context in contexts {
                    parse_html_fragment(&context_dom, context, &html).expect("fragment");
                }
            }
        }
    }
}
