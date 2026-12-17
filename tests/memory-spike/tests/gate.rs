//! Regression gate for the deterministic byte metrics: the
//! committed `baseline.tsv` must match a freshly computed
//! programme run exactly on integer byte counts and to printed
//! precision on float ratios. A failure here means the corpus,
//! the modelled-footprint definition, or the heap layout changed
//! — update the baseline deliberately, with the new numbers in
//! the ADR, never silently.

use memory_spike::{parse_baseline, run_programme};

fn close(expected: f64, actual: f64) -> bool {
    (expected - actual).abs() <= 1e-6 * expected.abs().max(1.0)
}

#[test]
fn baseline_matches_programme() {
    let text = include_str!("../baseline.tsv");
    let baseline = parse_baseline(text).expect("baseline.tsv parses");
    let report = run_programme().expect("programme runs");

    assert_eq!(baseline.rows.len(), report.rows.len(), "row count");
    for ((tabs, shared_m, isolated_m, shared_t, isolated_t), row) in
        baseline.rows.iter().zip(report.rows.iter())
    {
        assert_eq!(*tabs, row.tabs, "tab count");
        assert_eq!(
            *shared_m, row.shared_modelled_bytes,
            "shared modelled at {tabs}"
        );
        assert_eq!(
            *isolated_m, row.isolated_modelled_bytes,
            "isolated modelled at {tabs}"
        );
        assert_eq!(
            *shared_t, row.shared_traced_bytes,
            "shared traced at {tabs}"
        );
        assert_eq!(
            *isolated_t, row.isolated_traced_bytes,
            "isolated traced at {tabs}"
        );
    }

    let (shared_slope, isolated_slope, slope_ratio, ratio_at_max) = baseline.slope;
    assert!(
        close(shared_slope, report.slope.shared_slope_bytes_per_tab),
        "shared slope"
    );
    assert!(
        close(isolated_slope, report.slope.isolated_slope_bytes_per_tab),
        "isolated slope"
    );
    assert!(close(slope_ratio, report.slope.slope_ratio), "slope ratio");
    assert!(
        close(ratio_at_max, report.slope.ratio_at_max),
        "ratio at max"
    );

    let (accounted, modelled, traced, residual, fraction) = baseline.accounting;
    assert_eq!(
        accounted, report.accounting.total_accounted_bytes,
        "accounted"
    );
    assert_eq!(modelled, report.accounting.total_modelled_bytes, "modelled");
    assert_eq!(traced, report.accounting.total_traced_bytes, "traced");
    assert_eq!(residual, report.accounting.residual_bytes, "residual");
    assert!(
        close(fraction, report.accounting.residual_fraction),
        "residual fraction"
    );

    let (snapshot, heap_modelled, heap_traced) = baseline.checkpoint;
    assert_eq!(snapshot, report.snapshot_bytes, "snapshot bytes");
    assert_eq!(heap_modelled, report.heap_modelled_bytes, "heap modelled");
    assert_eq!(heap_traced, report.heap_traced_bytes, "heap traced");
}

#[test]
fn malformed_baseline_is_rejected() {
    assert!(parse_baseline("slope\t1.0\n").is_err());
    assert!(parse_baseline("1\t2\t3\n").is_err());
    assert!(parse_baseline("# only a comment\n").is_err());
}
