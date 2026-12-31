//! Dev-only Speedometer workload and upstream-suite harness
//! binary (tasks M3-46, M3-101).
//!
//! Times each kernel in `workloads/` on Vortex (see the
//! crate docs in `lib.rs` for what is and is not claimed)
//! and exits non-zero when a kernel errors or its checksum
//! drifts from `baseline.tsv`. It then attempts the vendored
//! upstream Speedometer 3.x entry through the shell/renderer
//! path, measures the surfaces the suite needs, and fails
//! closed against `blockers.tsv` naming every missing surface
//! instead of presenting the workload numbers as a Speedometer
//! score.
//!
//! Usage:
//!   speedometer [--write-baseline] [--write-blockers] [--verbose] [--reps N]
//!
//! `--write-baseline` regenerates the workload checksum baseline
//! from the current run (use only when recording a new measured
//! baseline, with the change described in the task Result).
//! `--write-blockers` regenerates the measured upstream-surface
//! blockers baseline (only when recording a new measured run).
//! `--verbose` prints every repetition sample and every measured
//! surface, not just the blockers.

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
    let write_blockers = args.iter().any(|a| a == "--write-blockers");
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
    if !problems.is_empty() {
        for p in &problems {
            eprintln!("REGRESSION: {p}");
        }
        return ExitCode::FAILURE;
    }
    run_upstream(write_blockers, verbose)
}

fn run_upstream(write_blockers: bool, verbose: bool) -> ExitCode {
    let report = match speedometer::upstream::run_upstream_check() {
        Ok(report) => report,
        Err(e) => {
            eprintln!("speedometer: upstream probe failed: {e}");
            return ExitCode::from(2);
        }
    };
    if verbose {
        for surface in &report.surfaces {
            println!(
                "  surface {:<32} {:<11} {}",
                surface.name,
                surface.status.as_str(),
                surface.detail
            );
        }
    }
    let path = speedometer::workloads_dir()
        .parent()
        .expect("workloads dir has parent")
        .join("blockers.tsv");
    if write_blockers {
        if report
            .entry()
            .is_some_and(|e| e.status == speedometer::upstream::SurfaceStatus::Initialised)
        {
            eprintln!(
                "speedometer: upstream suite entry initialised; wire the full suite run before writing a blockers baseline"
            );
            return ExitCode::from(2);
        }
        return match speedometer::upstream::write_blockers(&path, &report) {
            Ok(()) => {
                println!("wrote blockers to {}", path.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("speedometer: {e}");
                ExitCode::from(2)
            }
        };
    }
    let baseline = match speedometer::upstream::load_blockers(&path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("speedometer: {e}");
            return ExitCode::from(2);
        }
    };
    let ok = report.count(speedometer::upstream::SurfaceStatus::Ok);
    let blocked = report.count(speedometer::upstream::SurfaceStatus::Missing)
        + report.count(speedometer::upstream::SurfaceStatus::Blocked);
    let entry_note = report
        .entry()
        .map(|e| e.detail.as_str())
        .unwrap_or("suite entry not measured");
    if blocked > 0 {
        println!("SPEEDOMETER UPSTREAM: NOT MEASURED — re-deferred ({entry_note})");
        for surface in report
            .surfaces
            .iter()
            .filter(|s| s.status != speedometer::upstream::SurfaceStatus::Ok)
        {
            println!("  BLOCKER {:<32} {}", surface.name, surface.detail);
        }
        println!(
            "  {ok} surface(s) ok, {blocked} blocked; no Speedometer score claimed (M3-46 workload TOTAL is not the suite)"
        );
    } else {
        println!("SPEEDOMETER UPSTREAM: surfaces ok — {entry_note}");
    }
    let problems = speedometer::upstream::compare_blockers(&report, &baseline);
    if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        for p in &problems {
            eprintln!("BLOCKER DRIFT: {p}");
        }
        ExitCode::FAILURE
    }
}
