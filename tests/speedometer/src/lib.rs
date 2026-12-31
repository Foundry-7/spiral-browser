//! Speedometer-style workload harness core (task M3-46).
//!
//! Dev-only runner crate: times authored pure-JavaScript
//! kernels (`workloads/*.js`) on `spiral-vortex` in one
//! reused runtime per workload, verifying each kernel's
//! integer checksum against `baseline.tsv`. This measures
//! Vortex throughput on Speedometer-shaped pure-JS work
//! (numbers, strings, arrays, JSON, object models). It is
//! **not** upstream Speedometer: that suite needs a live
//! DOM, `requestAnimationFrame`, and WebDriver-class
//! driving, which Spiral does not yet offer a harness
//! (the upstream run is ticketed separately; see the
//! crate README). No upstream Speedometer score is
//! claimed anywhere from these numbers.
//!
//! Timing is reported (per-repetition samples plus the
//! median) but never gated: wall-clock medians vary by
//! machine and load, so the baseline pins correctness
//! (checksums) and completion, while the measured medians
//! for a specific machine belong in the research record
//! (`docs/research/2026-12-measurement-depth-2.md`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use spiral_vortex::{JsValue, Vortex};

pub mod upstream;

/// Repetitions timed per workload (plus one warmup).
pub const DEFAULT_REPS: usize = 5;

/// One workload's measured outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkloadReport {
    pub name: String,
    pub checksum: String,
    pub median_ms: f64,
    pub min_ms: f64,
    pub samples_ms: Vec<f64>,
}

/// The workloads directory beside this crate.
pub fn workloads_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("workloads")
}

/// Discover `*.js` workload files (sorted) under `dir`.
pub fn discover_workloads(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|e| format!("reading {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{e}"))?;
        let path = entry.path();
        if path.extension().map(|x| x == "js").unwrap_or(false) && path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Workload name for a path: the file stem (`numbers` for
/// `numbers.js`).
pub fn workload_name(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Median of a non-empty sample set (mean of the two
/// middle values for even counts). Returns 0.0 for empty.
pub fn median(samples: &[f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

/// Format a workload's final value as its baseline
/// checksum string. Only finite integer-valued numbers
/// are accepted: every kernel folds its result into one
/// exact integer, so a checksum drift means the engine
/// computed different work, not floating-point noise.
pub fn checksum_of(value: &JsValue) -> Result<String, String> {
    match value {
        JsValue::Number(n) if n.is_finite() && n.fract() == 0.0 => Ok(format!("{n:.0}")),
        JsValue::Number(n) => Err(format!(
            "workload checksum must be a finite integer, got {n}"
        )),
        other => Err(format!(
            "workload must end with a numeric checksum expression, got {other:?}"
        )),
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

/// Run one workload source `reps` times (after one
/// warmup) in a single reused Vortex runtime, timing each
/// execution. Engine errors and panics become `Err` with
/// the reason (fail-closed, like the Test262 harness).
pub fn run_workload(name: &str, source: &str, reps: usize) -> Result<WorkloadReport, String> {
    if reps == 0 {
        return Err("reps must be at least 1".to_string());
    }
    let mut runtime = Vortex::new();
    runtime.init().map_err(|e| format!("runtime init: {e}"))?;
    let mut checksum: Option<String> = None;
    let mut samples_ms: Vec<f64> = Vec::with_capacity(reps);
    for rep in 0..=reps {
        let owned = source.to_string();
        let started = Instant::now();
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime.execute(&owned)));
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let value = match outcome {
            Ok(Ok(value)) => value,
            Ok(Err(err)) => return Err(format!("rep {rep}: engine error: {err}")),
            Err(payload) => {
                return Err(format!(
                    "rep {rep}: engine panicked: {}",
                    panic_message(payload.as_ref())
                ));
            }
        };
        let this_checksum = checksum_of(&value).map_err(|e| format!("rep {rep}: {e}"))?;
        match &checksum {
            None => checksum = Some(this_checksum),
            Some(expected) if *expected == this_checksum => {}
            Some(expected) => {
                return Err(format!(
                    "rep {rep}: checksum {this_checksum} differs from warmup {expected} (nondeterministic workload or engine drift)"
                ));
            }
        }
        if rep > 0 {
            samples_ms.push(elapsed_ms);
        }
    }
    let min_ms = samples_ms.iter().copied().reduce(f64::min).unwrap_or(0.0);
    Ok(WorkloadReport {
        name: name.to_string(),
        checksum: checksum.unwrap_or_default(),
        median_ms: median(&samples_ms),
        min_ms,
        samples_ms,
    })
}

/// Load the committed baseline (`name<TAB>checksum`).
pub fn load_baseline(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let mut rows = BTreeMap::new();
    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 2 || fields[0].is_empty() || fields[1].is_empty() {
            return Err(format!("malformed baseline line {}: {line:?}", lineno + 1));
        }
        if rows
            .insert(fields[0].to_string(), fields[1].to_string())
            .is_some()
        {
            return Err(format!(
                "duplicate baseline row for {:?} (line {})",
                fields[0],
                lineno + 1
            ));
        }
    }
    Ok(rows)
}

/// Write checksum rows in workload (sorted-name) order.
pub fn write_baseline(path: &Path, reports: &[WorkloadReport]) -> Result<(), String> {
    let mut sorted: Vec<&WorkloadReport> = reports.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = String::new();
    out.push_str(
        "# Committed speedometer workload checksums (task M3-46). Columns:\n\
         # name<TAB>checksum. Timings are reported, never gated (machine-\n\
         # dependent); medians for the measurement machine live in\n\
         # docs/research/2026-12-measurement-depth-2.md. Regenerate:\n\
         # --write-baseline (only when recording a new measured baseline).\n",
    );
    for r in sorted {
        out.push_str(&format!("{}\t{}\n", r.name, r.checksum));
    }
    std::fs::write(path, out).map_err(|e| format!("writing baseline {}: {e}", path.display()))
}

/// Compare reports with the baseline. Returns problems
/// (empty only when every workload matches its row and
/// no baseline row is stale).
pub fn regressions(reports: &[WorkloadReport], baseline: &BTreeMap<String, String>) -> Vec<String> {
    let mut messages = Vec::new();
    for report in reports {
        match baseline.get(&report.name) {
            Some(expected) if *expected == report.checksum => {}
            Some(expected) => messages.push(format!(
                "{}: checksum {}, baseline {expected} (engine computed different work)",
                report.name, report.checksum
            )),
            None => messages.push(format!(
                "{}: no baseline row (regenerate with --write-baseline)",
                report.name
            )),
        }
    }
    for name in baseline.keys() {
        if !reports.iter().any(|r| &r.name == name) {
            messages.push(format!("{name}: baseline row with no workload"));
        }
    }
    messages
}

/// Format a one-line summary row for the terminal/report.
pub fn format_row(r: &WorkloadReport) -> String {
    format!(
        "{:<24} median {:>9.3} ms  min {:>9.3} ms  checksum {}",
        r.name, r.median_ms, r.min_ms, r.checksum
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_handles_odd_even_and_empty() {
        assert_eq!(median(&[]), 0.0);
        assert_eq!(median(&[3.0]), 3.0);
        assert_eq!(median(&[1.0, 5.0, 3.0]), 3.0);
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), 2.5);
    }

    #[test]
    fn checksum_accepts_integers_only() {
        assert_eq!(checksum_of(&JsValue::Number(42.0)).expect("int ok"), "42");
        assert_eq!(checksum_of(&JsValue::Number(-7.0)).expect("neg ok"), "-7");
        assert!(checksum_of(&JsValue::Number(1.5)).is_err());
        assert!(checksum_of(&JsValue::Number(f64::INFINITY)).is_err());
        assert!(checksum_of(&JsValue::Undefined).is_err());
        assert!(checksum_of(&JsValue::String("42".into())).is_err());
    }

    #[test]
    fn workload_name_uses_file_stem() {
        assert_eq!(workload_name(Path::new("numbers.js")), "numbers");
        assert_eq!(workload_name(Path::new("deep/todo-model.js")), "todo-model");
    }

    #[test]
    fn regressions_flag_missing_mismatch_and_stale() {
        let report = WorkloadReport {
            name: "numbers".into(),
            checksum: "42".into(),
            median_ms: 1.0,
            min_ms: 1.0,
            samples_ms: vec![1.0],
        };
        let mut baseline = BTreeMap::new();
        baseline.insert("numbers".to_string(), "42".to_string());
        assert!(regressions(std::slice::from_ref(&report), &baseline).is_empty());

        baseline.insert("numbers".to_string(), "43".to_string());
        let problems = regressions(std::slice::from_ref(&report), &baseline);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("checksum"), "{problems:?}");

        baseline.insert("numbers".to_string(), "42".to_string());
        baseline.insert("stale".to_string(), "1".to_string());
        let problems = regressions(&[report], &baseline);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("stale"), "{problems:?}");
    }

    #[test]
    fn run_workload_times_and_verifies_deterministic_kernel() {
        let report = run_workload(
            "tiny",
            "(function(){ var s = 0; for (var i = 0; i < 100; i++) { s += i; } return s; })();\n",
            2,
        )
        .expect("tiny kernel must run");
        assert_eq!(report.checksum, "4950");
        assert_eq!(report.samples_ms.len(), 2);
        assert!(report.median_ms >= 0.0);
        assert!(format_row(&report).contains("4950"));
    }

    #[test]
    fn run_workload_rejects_zero_reps_and_bad_sources() {
        assert!(run_workload("tiny", "1;\n", 0).is_err());
        assert!(run_workload("tiny", "var = 5;\n", 1).is_err());
        assert!(run_workload("tiny", "'not-a-number';\n", 1).is_err());
    }
}
