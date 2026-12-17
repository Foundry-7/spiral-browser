//! Integration tests for the frozen `spiral-css` shim.
//!
//! ADR 0010 (M2-01) froze the shim to the surface its remaining
//! consumers use — the `CssParser` adapter and the `Stylesheet`
//! re-export, both exercised by `crates/spiral-gyre/tests/`.
//! These tests pin that narrowed surface; when those Gyre
//! tests migrate to `spiral_fmt::parse_css`, this crate and
//! this file retire together.

#![allow(deprecated)]

use spiral_css::{CssParser, Stylesheet};

#[test]
fn css_parser_default_constructs() {
    let parser = CssParser::new();
    let stylesheet: &Stylesheet = parser.stylesheet();
    // The default-constructed parser has an empty stylesheet.
    assert!(stylesheet.rules.is_empty());
}

#[test]
fn css_parser_parse_stores_stylesheet() {
    let mut parser = CssParser::new();
    parser.parse("a { color: red; }").expect("parse");
    let stylesheet: &Stylesheet = parser.stylesheet();
    assert_eq!(stylesheet.qualified_rules().count(), 1);
}
