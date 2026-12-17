//! Dev-only Test262 smoke harness binary (task M1-02).
//!
//! Prints per-area pass rates for `spiral-vortex` against the
//! vendored Test262 subset and exits non-zero on regression versus
//! the committed baseline in `tests/test262-smoke/baseline.tsv`.
//!
//! Usage:
//!   test262-smoke [--write-baseline] [--verbose] [--area <name>]
//!   test262-smoke --one-case <path>   (child mode, one fixture)
//!
//! `--write-baseline` regenerates the baseline file from the current
//! run (use only when recording a new measured baseline, with the
//! change described in the task Result). `--area <name>` runs one
//! area only (bisecting aid). Combining `--area` with
//! `--write-baseline` is refused (exit 2): it would rewrite
//! `baseline.tsv` with only that area, truncating every other row.

use std::process::ExitCode;

fn main() -> ExitCode {
    // Run the harness on a thread with a generous stack: Vortex's
    // recursive-descent parser recurses on deeply nested input, and
    // the main thread's default stack overflows and aborts before
    // the harness can record the failure. Cases still run in child
    // processes under supervision (see lib.rs); this stack only
    // protects the supervisor's own bookkeeping.
    let handle = std::thread::Builder::new()
        .name("test262-smoke".to_string())
        .stack_size(256 * 1024 * 1024)
        .spawn(run)
        .expect("spawn harness thread");
    match handle.join() {
        Ok(code) => code,
        Err(_) => {
            eprintln!("test262-smoke: harness thread panicked");
            ExitCode::from(2)
        }
    }
}

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();

    // Child mode: grade a single fixture file and print its RESULT
    // protocol line for the parent supervisor (see lib.rs).
    if let Some(pos) = args.iter().position(|a| a == "--one-case") {
        let path = args.get(pos + 1).cloned().unwrap_or_default();
        return match test262_smoke::run_one_file(std::path::Path::new(&path)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("test262-smoke child: {e}");
                ExitCode::from(2)
            }
        };
    }

    let write_baseline = args.iter().any(|a| a == "--write-baseline");
    let verbose = args.iter().any(|a| a == "--verbose");
    let area_filter = args
        .windows(2)
        .find(|w| w[0] == "--area")
        .map(|w| w[1].clone());

    if write_baseline && area_filter.is_some() {
        eprintln!(
            "test262-smoke: --write-baseline cannot be combined with --area (it would truncate baseline.tsv to one area); rerun without --area"
        );
        return ExitCode::from(2);
    }

    let fixtures = test262_smoke::fixtures_dir();
    let all_results = match test262_smoke::run_all(&fixtures) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("test262-smoke: {e}");
            return ExitCode::from(2);
        }
    };
    let results: Vec<test262_smoke::AreaResult> = match &area_filter {
        Some(name) => all_results
            .into_iter()
            .filter(|r| &r.area == name)
            .collect(),
        None => all_results,
    };
    if let Some(filter) = &area_filter {
        if results.is_empty() {
            eprintln!("test262-smoke: no area named {filter:?} (available: see baseline.tsv)");
            return ExitCode::from(2);
        }
    }

    let mut total_passed = 0usize;
    let mut total_all = 0usize;
    for r in &results {
        println!("{}", test262_smoke::format_row(r));
        total_passed += r.passed;
        total_all += r.total;
        if verbose {
            for failure in &r.failures {
                println!("  FAIL {failure}");
            }
        }
    }
    let overall = if total_all == 0 {
        0.0
    } else {
        total_passed as f64 * 100.0 / total_all as f64
    };
    println!(
        "{:<40} {:>4}/{:<4} {:5.1}%",
        "TOTAL", total_passed, total_all, overall
    );

    if write_baseline {
        let path = fixtures
            .parent()
            .expect("fixtures dir has parent")
            .join("baseline.tsv");
        match test262_smoke::write_baseline(&path, &results) {
            Ok(()) => {
                println!("wrote baseline to {}", path.display());
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("test262-smoke: {e}");
                return ExitCode::from(2);
            }
        }
    }

    let baseline_path = fixtures
        .parent()
        .expect("fixtures dir has parent")
        .join("baseline.tsv");
    let baseline = match test262_smoke::load_baseline(&baseline_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("test262-smoke: {e}");
            return ExitCode::from(2);
        }
    };
    // With --area, grade only the filtered rows against their
    // baseline rows (still catching a total change in that area);
    // without it, require every baseline row to match exactly.
    let problems = if area_filter.is_some() {
        let kept: Vec<&test262_smoke::BaselineRow> = baseline
            .iter()
            .filter(|b| results.iter().any(|r| r.area == b.area))
            .collect();
        let kept_owned: Vec<test262_smoke::BaselineRow> = kept.into_iter().cloned().collect();
        test262_smoke::regressions(&results, &kept_owned)
    } else {
        test262_smoke::regressions(&results, &baseline)
    };
    if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        for p in &problems {
            eprintln!("REGRESSION: {p}");
        }
        ExitCode::FAILURE
    }
}
