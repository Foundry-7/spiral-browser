//! cargo-fuzz target: HTML fragment parse.
//!
//! Exercises `spiral_fmt::parse_html_fragment` against a synthetic
//! context element whose tag is derived from the input's first byte
//! (a stable small tag set covering the fragment insertion-mode
//! table: ordinary elements plus the raw-text/script-data/table/
//! select contexts).
//!
//! Run (requires cargo-fuzz and a nightly toolchain):
//!   cargo fuzz run parse_fragment
//!
//! The `fuzz_smoke` integration test under `crates/spiral-fmt/tests/`
//! drives the same entry point without cargo-fuzz.

#![no_main]

use libfuzzer_sys::fuzz_target;

const CONTEXT_TAGS: &[&str] = &[
    "div", "p", "span", "title", "textarea", "style", "script", "xmp", "select", "table", "td",
    "template",
];

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let tag = CONTEXT_TAGS[(data[0] as usize) % CONTEXT_TAGS.len()];
    let text = String::from_utf8_lossy(&data[1..]);

    let mut context_dom = spiral_dom::Dom::new();
    let ctx_id = context_dom.create_element(tag);
    if context_dom.append_child(context_dom.root, ctx_id).is_err() {
        return;
    }
    let _ = spiral_fmt::parse_html_fragment(&context_dom, ctx_id, &text);
});
