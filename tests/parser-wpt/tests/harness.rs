//! Integration tests for the WPT/html5lib parser harness (task M1-01).
//!
//! These assert the harness machinery itself is sound: fixtures load,
//! subsets report, and the committed baseline is not regressed by the
//! current parser. Per-subset pass rates are printed by the
//! `parser-wpt` binary; the tests below keep `cargo test` honest
//! without duplicating the binary's output.

use parser_wpt::{fixtures_dir, load_baseline, regressions, run_all};

#[test]
fn harness_reports_every_vendored_subset() {
    let fixtures = fixtures_dir();
    let results = run_all(&fixtures).expect("run harness");
    assert!(
        !results.is_empty(),
        "harness must report at least one subset"
    );
    let tokenizer = results.iter().filter(|r| r.subset.starts_with("tokenizer/")).count();
    let tree = results
        .iter()
        .filter(|r| r.subset.starts_with("tree-construction/"))
        .count();
    assert!(tokenizer > 0, "expected tokenizer subsets, got {results:?}");
    assert!(tree > 0, "expected tree-construction subsets, got {results:?}");
    for r in &results {
        assert!(
            r.total > 0,
            "subset {} reported zero cases",
            r.subset
        );
        assert!(
            r.passed <= r.total,
            "subset {} passed {} of {}",
            r.subset,
            r.passed,
            r.total
        );
    }
}

#[test]
fn current_parser_meets_committed_baseline() {
    let fixtures = fixtures_dir();
    let results = run_all(&fixtures).expect("run harness");
    let baseline_path = fixtures.parent().expect("crate dir").join("baseline.tsv");
    let baseline = load_baseline(&baseline_path).expect("load baseline");
    assert!(!baseline.is_empty(), "baseline file must have rows");
    let problems = regressions(&results, &baseline);
    assert!(
        problems.is_empty(),
        "parser-wpt baseline regressions:\n{}",
        problems.join("\n")
    );
}

#[test]
fn smoke_parse_known_inputs_through_harness_entry() {
    // The harness drives the public tree-builder entry point; keep a
    // direct smoke check so a harness refactor cannot silently stop
    // exercising spiral-fmt.
    let dom = spiral_fmt::parse_html("<p>hello</p>").expect("parse");
    let mut saw_text = false;
    for (id, _) in dom.descendants(dom.root) {
        if let Some(t) = dom.get_text(id) {
            if t.content == "hello" {
                saw_text = true;
            }
        }
    }
    assert!(saw_text, "expected hello text node");
}
