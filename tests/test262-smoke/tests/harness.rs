//! Integration tests for the Test262 smoke harness (task M1-02).
//!
//! These assert the harness machinery itself is sound: fixtures
//! load, areas report, and the committed baseline is not regressed
//! by the current engine. Per-area pass rates are printed by the
//! `test262-smoke` binary; the tests below keep `cargo test`
//! honest without duplicating the binary's output.

use test262_smoke::{fixtures_dir, load_baseline, regressions, run_all};

#[test]
fn harness_reports_every_vendored_area() {
    let fixtures = fixtures_dir();
    let results = run_all(&fixtures).expect("run harness");
    assert!(!results.is_empty(), "harness must report at least one area");
    let language = results
        .iter()
        .filter(|r| r.area.starts_with("language/"))
        .count();
    let builtins = results
        .iter()
        .filter(|r| r.area.starts_with("built-ins/"))
        .count();
    assert!(language > 0, "expected language areas, got {results:?}");
    assert!(builtins > 0, "expected built-ins areas, got {results:?}");
    for r in &results {
        assert!(r.total > 0, "area {} reported zero cases", r.area);
        assert!(
            r.passed <= r.total,
            "area {} passed {} of {}",
            r.area,
            r.passed,
            r.total
        );
    }
}

#[test]
fn current_vortex_meets_committed_baseline() {
    let fixtures = fixtures_dir();
    let results = run_all(&fixtures).expect("run harness");
    let baseline_path = fixtures.parent().expect("crate dir").join("baseline.tsv");
    let baseline = load_baseline(&baseline_path).expect("load baseline");
    assert!(!baseline.is_empty(), "baseline file must have rows");
    let problems = regressions(&results, &baseline);
    assert!(
        problems.is_empty(),
        "test262-smoke baseline regressions:\n{}",
        problems.join("\n")
    );
}

#[test]
fn smoke_eval_known_input_through_vortex_entry() {
    // The harness drives the public one-shot entry point; keep a
    // direct smoke check so a harness refactor cannot silently stop
    // exercising spiral-vortex.
    let v = spiral_vortex::vortex_eval("1 + 2").expect("evaluate");
    assert_eq!(v, spiral_vortex::JsValue::Number(3.0));
}
