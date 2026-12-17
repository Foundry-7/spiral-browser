//! Dev-only WPT/html5lib parser harness binary (task M1-01).
//!
//! Prints per-subset pass rates for `spiral-fmt` against the vendored
//! html5lib-tests fixtures and exits non-zero on regression versus
//! the committed baseline in `tests/parser-wpt/baseline.tsv`.
//!
//! Usage:
//!   parser-wpt [--write-baseline] [--verbose] [--subset <name>]
//!   parser-wpt --one-tree-file <path> <start-index>   (child mode)
//!
//! `--write-baseline` regenerates the baseline file from the current
//! run (use only when recording a new measured baseline, with the
//! change described in the task Result). `--subset <name>` runs one
//! subset only (bisecting aid). Combining `--subset` with
//! `--write-baseline` is refused (exit 2): it would rewrite
//! `baseline.tsv` with only that subset, truncating every other row.

use std::process::ExitCode;

fn main() -> ExitCode {
    // Run the harness on a thread with a generous stack: spiral-fmt's
    // tree builder recurses on deeply nested input (a measured
    // substrate defect visible in the tree-construction fixtures),
    // and the main thread's default stack overflows and aborts
    // before the harness can record the failure. The worker stack
    // turns an abort into a (very deep) completion or a catchable
    // failure for most inputs; truly unbounded recursion still
    // aborts, which is itself the honest signal recorded in the
    // task Result for M2.
    let handle = std::thread::Builder::new()
        .name("parser-wpt".to_string())
        .stack_size(256 * 1024 * 1024)
        .spawn(run)
        .expect("spawn harness thread");
    match handle.join() {
        Ok(code) => code,
        Err(_) => {
            eprintln!("parser-wpt: harness thread panicked");
            ExitCode::from(2)
        }
    }
}

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();

    // Child mode: run a single tree-construction file from a start
    // index, emitting the START/RESULT protocol the supervisor in
    // the parent process parses. Tree cases run supervised because
    // spiral-fmt aborts (stack overflow) on a few inputs; see the
    // crate-level note in lib.rs.
    if let Some(pos) = args.iter().position(|a| a == "--one-tree-file") {
        let path = args.get(pos + 1).cloned().unwrap_or_default();
        let start: usize = args
            .get(pos + 2)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        return match parser_wpt::run_one_tree_file(std::path::Path::new(&path), start) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("parser-wpt child: {e}");
                ExitCode::from(2)
            }
        };
    }

    let write_baseline = args.iter().any(|a| a == "--write-baseline");
    let verbose = args.iter().any(|a| a == "--verbose");
    let subset_filter = args
        .windows(2)
        .find(|w| w[0] == "--subset")
        .map(|w| w[1].clone());

    if write_baseline && subset_filter.is_some() {
        eprintln!(
            "parser-wpt: --write-baseline cannot be combined with --subset (it would truncate baseline.tsv to one subset); rerun without --subset"
        );
        return ExitCode::from(2);
    }

    let fixtures = parser_wpt::fixtures_dir();
    let all_results = match parser_wpt::run_all(&fixtures) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("parser-wpt: {e}");
            return ExitCode::from(2);
        }
    };
    let results: Vec<parser_wpt::SubsetResult> = match &subset_filter {
        Some(name) => all_results
            .into_iter()
            .filter(|r| &r.subset == name)
            .collect(),
        None => all_results,
    };
    if subset_filter.is_some() && results.is_empty() {
        eprintln!(
            "parser-wpt: no subset named {:?} (available: {})",
            subset_filter.expect("filter present"),
            "see baseline.tsv"
        );
        return ExitCode::from(2);
    }

    let mut total_passed = 0usize;
    let mut total_all = 0usize;
    for r in &results {
        println!("{}", parser_wpt::format_row(r));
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
        match parser_wpt::write_baseline(&path, &results) {
            Ok(()) => {
                println!("wrote baseline to {}", path.display());
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("parser-wpt: {e}");
                return ExitCode::from(2);
            }
        }
    }

    let baseline_path = fixtures
        .parent()
        .expect("fixtures dir has parent")
        .join("baseline.tsv");
    let baseline = match parser_wpt::load_baseline(&baseline_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("parser-wpt: {e}");
            return ExitCode::from(2);
        }
    };
    let problems = parser_wpt::regressions(&results, &baseline);
    if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        for p in &problems {
            eprintln!("REGRESSION: {p}");
        }
        ExitCode::FAILURE
    }
}
