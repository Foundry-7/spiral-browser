//! Dev-only Speedometer-style workload harness binary
//! (task M3-46).
//!
//! Times each kernel in `workloads/` on Vortex (see the
//! crate docs in `lib.rs` for what is and is not claimed)
//! and exits non-zero when a kernel errors or its checksum
//! drifts from `baseline.tsv`.
//!
//! Usage:
//!   speedometer [--write-baseline] [--verbose] [--reps N]
//!
//! `--write-baseline` regenerates the checksum baseline
//! from the current run (use only when recording a new
//! measured baseline, with the change described in the
//! task Result). `--verbose` prints every repetition
//! sample, not just the median.

use std::process::ExitCode;

fn main() -> ExitCode {
    // Run on a thread with a generous stack: Vortex's
    // recursive-descent parser recurses on deeply nested
    // input (same precaution as the Test262 harness).
    let handle = std::thread::Builder::new()
        .name("speedometer".to_string())
        .stack_size(256 * 1024 * 1024)
        .spawn(run)
        .expect("spawn harness thread");
    match handle.join() {
        Ok(code) => code,
        Err(_) => {
            eprintln!("speedometer: harness thread panicked");
            ExitCode::from(2)
        }
    }
}

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let write_baseline = args.iter().any(|a| a == "--write-baseline");
    let verbose = args.iter().any(|a| a == "--verbose");
    let reps = match args.windows(2).find(|w| w[0] == "--reps") {
        Some(w) => match w[1].parse::<usize>() {
            Ok(0) | Err(_) => {
                eprintln!(
                    "speedometer: --reps needs a positive integer, got {:?}",
                    w[1]
                );
                return ExitCode::from(2);
            }
            Ok(n) => n,
        },
        None => speedometer::DEFAULT_REPS,
    };

    let dir = speedometer::workloads_dir();
    let files = match speedometer::discover_workloads(&dir) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("speedometer: {e}");
            return ExitCode::from(2);
        }
    };
    if files.is_empty() {
        eprintln!("speedometer: no workloads under {}", dir.display());
        return ExitCode::from(2);
    }

    let mut reports = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    for path in &files {
        let name = speedometer::workload_name(path);
        let source = match std::fs::read_to_string(path) {
            Ok(source) => source,
            Err(e) => {
                failures.push(format!("{name}: reading workload: {e}"));
                continue;
            }
        };
        match speedometer::run_workload(&name, &source, reps) {
            Ok(report) => {
                println!("{}", speedometer::format_row(&report));
                if verbose {
                    for (i, sample) in report.samples_ms.iter().enumerate() {
                        println!("  rep {} {:.3} ms", i + 1, sample);
                    }
                }
                reports.push(report);
            }
            Err(e) => {
                println!("{name:<24} FAIL {e}");
                failures.push(format!("{name}: {e}"));
            }
        }
    }
    let total_ms: f64 = reports.iter().map(|r| r.median_ms).sum();
    println!(
        "TOTAL {:>4}/{:<4} sum-of-medians {:.3} ms",
        reports.len(),
        files.len(),
        total_ms
    );

    if write_baseline {
        if !failures.is_empty() {
            eprintln!(
                "speedometer: refusing to write baseline with {} failing workload(s)",
                failures.len()
            );
            return ExitCode::from(2);
        }
        let path = dir
            .parent()
            .expect("workloads dir has parent")
            .join("baseline.tsv");
        return match speedometer::write_baseline(&path, &reports) {
            Ok(()) => {
                println!("wrote baseline to {}", path.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("speedometer: {e}");
                ExitCode::from(2)
            }
        };
    }

    if !failures.is_empty() {
        for f in &failures {
            eprintln!("FAIL: {f}");
        }
        return ExitCode::FAILURE;
    }
    let baseline_path = dir
        .parent()
        .expect("workloads dir has parent")
        .join("baseline.tsv");
    let baseline = match speedometer::load_baseline(&baseline_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("speedometer: {e}");
            return ExitCode::from(2);
        }
    };
    let problems = speedometer::regressions(&reports, &baseline);
    if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        for p in &problems {
            eprintln!("REGRESSION: {p}");
        }
        ExitCode::FAILURE
    }
}
