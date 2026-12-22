//! Dev-only layout reftest harness binary (task M3-06).
//!
//! Prints per-case pass/fail for spiral-gyre against the
//! vendored reftest pairs under `cases/` and exits non-zero
//! on regression versus `baseline.tsv` (same convention as
//! `parser-wpt`).
//!
//! Usage:
//!   layout-wpt [--write-baseline] [--verbose]

use std::process::ExitCode;

fn main() -> ExitCode {
    // Generous stack, mirroring parser-wpt: layout walks can
    // recurse deeply on nested documents.
    let handle = std::thread::Builder::new()
        .name("layout-wpt".to_string())
        .stack_size(256 * 1024 * 1024)
        .spawn(run)
        .expect("spawn harness thread");
    match handle.join() {
        Ok(code) => code,
        Err(_) => {
            eprintln!("layout-wpt: harness thread panicked");
            ExitCode::from(2)
        }
    }
}

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let write_baseline = args.iter().any(|a| a == "--write-baseline");
    let verbose = args.iter().any(|a| a == "--verbose");

    let cases = layout_wpt::cases_dir();
    let results = match layout_wpt::run_all(&cases) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("layout-wpt: {e}");
            return ExitCode::from(2);
        }
    };
    let mut total_passed = 0usize;
    for r in &results {
        println!("{}", layout_wpt::format_row(r));
        if r.passed {
            total_passed += 1;
        }
        if verbose && !r.passed {
            println!("  FAIL {}: {}", r.case, r.detail);
        }
    }
    let total = results.len();
    let overall = if total == 0 {
        0.0
    } else {
        total_passed as f64 * 100.0 / total as f64
    };
    println!(
        "{:<40} {:>4}/{:<4} {:5.1}%",
        "TOTAL", total_passed, total, overall
    );

    let baseline_path = cases
        .parent()
        .expect("cases dir has parent")
        .join("baseline.tsv");
    if write_baseline {
        match layout_wpt::write_baseline(&baseline_path, &results) {
            Ok(()) => {
                println!("wrote baseline to {}", baseline_path.display());
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("layout-wpt: {e}");
                return ExitCode::from(2);
            }
        }
    }

    let baseline = match layout_wpt::load_baseline(&baseline_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("layout-wpt: {e}");
            return ExitCode::from(2);
        }
    };
    let problems = layout_wpt::regressions(&results, &baseline);
    if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        for p in &problems {
            eprintln!("REGRESSION: {p}");
        }
        ExitCode::FAILURE
    }
}
