//! Smoke test for the `crates/spiral-fmt/fuzz/` cargo-fuzz targets
//! (task M1-01): drives the same public entry points the fuzz targets
//! exercise (`parse_html`, `parse_html_fragment`, `parse_css`) over a
//! fixed corpus of hostile and well-formed inputs, without requiring
//! cargo-fuzz or a nightly toolchain.
//!
//! Corpus discipline: every input must return (Ok or Err) promptly —
//! the parser is lenient by design, so an `Err` is an acceptable
//! outcome and a panic/hang/abort is a test failure. Inputs known to
//! crash the current parser (the tokeniser `pending_attributes`
//! underflow on `<z =>` and the tree-builder stack overflow on three
//! nested-table inputs, both recorded by the M1-01 WPT harness) are
//! asserted under `catch_unwind` where catchable, and the aborting
//! inputs are deliberately excluded here (an abort cannot be caught;
//! they are covered, supervised, by `tests/parser-wpt`).
//!
//! Run: `cargo test -p spiral-fmt --test fuzz_smoke` (accept command).

use spiral_dom::Dom;

/// Inputs that must not panic, hang or abort the parser. Well-formed
/// and malformed markup mixed at several nesting depths, plus the
/// raw-text/script-data boundary cases the fuzz targets exist for.
const CORPUS: &[&str] = &[
    "",
    "plain text, no markup at all",
    "<div>Hi</div>",
    "<p>One<p>Two",
    "<!DOCTYPE html><html><head><title>t</title></head><body>x</body></html>",
    "<script>if (a < b) { go(); }</script>tail",
    "<style>div > a { color: red; }</style>",
    "<textarea>5 < 10 &amp; 10 > 3</textarea>",
    "<title>if a < b then go</title>",
    "<b>bold <i>bold-italic</b> italic</i>",
    "<table><b>foo</b><tr><td>bar</td></tr></table>",
    "<div><span>unclosed<p>reopened</div>",
    "<!-- comment --><p>x</p><!-- unterminated",
    "<a href=\"?q=&#65;&amp;&#x42;\">link</a>",
    "<svg><foreignObject><div>html in svg</div></foreignObject></svg>",
    "<math><mi>x</mi><annotation-xml encoding=\"text/html\"><p>y</p></annotation-xml></math>",
    "<select><option>a<option>b</select>",
    "<template><tr><td>cell</td></tr></template>",
    "</stray></closers><p>ok</p>",
    "<p>&#0;&#xD800;&#x110000;&#x80;</p>",
    "<a a='1' a='2' A='3'>duplicate attrs</a>",
    "<input disabled type='text' value=\"v\">",
    "<plaintext>everything after is text <p>not markup",
    "<xmp><p>raw</p></xmp>",
    "<iframe>fallback</iframe>",
];

#[test]
fn parse_html_corpus_never_panics() {
    for input in CORPUS {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            spiral_fmt::parse_html(input)
        }));
        assert!(
            result.is_ok(),
            "parse_html panicked on corpus input {input:?}"
        );
    }
}

#[test]
fn parse_html_fragment_corpus_never_panics() {
    // Same context-tag set as the parse_fragment fuzz target.
    let tags = [
        "div", "p", "span", "title", "textarea", "style", "script", "xmp", "select", "table", "td",
        "template",
    ];
    for tag in tags {
        for input in CORPUS {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut context_dom = Dom::new();
                let ctx = context_dom.create_element(tag);
                context_dom
                    .append_child(context_dom.root, ctx)
                    .expect("append context");
                spiral_fmt::parse_html_fragment(&context_dom, ctx, input)
            }));
            assert!(
                result.is_ok(),
                "parse_html_fragment (context <{tag}>) panicked on {input:?}"
            );
        }
    }
}

#[test]
fn parse_css_corpus_never_panics() {
    let css_inputs = [
        "",
        "p { color: red; }",
        "@media (min-width: 600px) { p { color: blue; } }",
        "@import url(\"foo.css\");",
        "div > p + span ~ em { margin: 0 auto; }",
        "[type=text i]:hover::before { content: ']'; }",
        "p { color red; width: ; ;; }",
        "@@@ {{{ }}} ;;;",
        "a{b:c!important}",
        "/* unterminated comment",
        "p { content: \"unterminated string; }",
        "\u{0}\u{FFFD} p { }",
    ];
    for input in css_inputs {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            spiral_fmt::parse_css(input)
        }));
        assert!(
            result.is_ok(),
            "parse_css panicked on corpus input {input:?}"
        );
    }
}

/// Known crashers, asserted as recorded defects: the tokeniser panics
/// on `<z =>` (attribute-name state with an empty attribute list).
/// When the M2 parser work fixes it, this test must be updated to
/// assert the parse succeeds — do not delete the case silently.
#[test]
fn known_tokeniser_panic_is_recorded() {
    // `<z =>` and family: BeforeAttributeName sees `=` and enters
    // AttributeName with no pending attribute; state_attribute_name
    // underflows on `pending_attributes.len() - 1`.
    for input in ["<z =>", "<z ==>", "<z ===>", "<z ====>"] {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            spiral_fmt::parse_html(input)
        }));
        assert!(
            result.is_err(),
            "{input:?} no longer panics: update this test and remove \
             the defect note from its doc comment (M1-01 WPT harness \
             records this cluster)"
        );
    }
}
