//! Bet-1/Bet-4 measurement programme runner (M2-17).
//!
//! Builds the deterministic 30-tab mixed corpus, measures
//! shared-vs-isolated footprint rows and the accounting residual
//! against isolated ground truth, and renders both a human
//! report and the machine-readable `baseline.tsv` whose byte
//! metrics `tests/gate.rs` regression-gates. Timing metrics are
//! measured by the binary in release mode and recorded in the
//! ADR; they are deliberately absent from the baseline because
//! wall-clock values are not reproducible across machines.

use spiral_vortex::gc::measurement::{
    accounting_gate, accounting_report, build_isolated_heaps, build_shared_heap, checkpoint_gate,
    mixed_corpus, pause_gate, slope_gate, slope_report, CheckpointTiming, GateVerdict, PauseReport,
    SlopeReport,
};
use spiral_vortex::gc::{serialise_heap, CheckpointError};

/// Corpus seed: fixed so every byte metric is reproducible.
pub const SEED: u64 = 42;
/// Largest corpus: the audit's 30 mixed tabs.
pub const MAX_TABS: usize = 30;
/// Tab counts at which footprint rows are measured.
pub const TAB_COUNTS: [usize; 7] = [1, 5, 10, 15, 20, 25, 30];

/// Deterministic (byte-valued) programme results.
#[derive(Debug)]
pub struct ProgrammeReport {
    /// Footprint row per entry of `TAB_COUNTS`.
    pub rows: Vec<spiral_vortex::gc::measurement::FootprintRow>,
    /// Slope gate reduction of the rows.
    pub slope: SlopeReport,
    /// Accounting report at `MAX_TABS`.
    pub accounting: spiral_vortex::gc::measurement::AccountingReport,
    /// Serialised snapshot size for the 30-tab shared heap.
    pub snapshot_bytes: usize,
    /// Heap modelled bytes at 30 tabs (checkpoint denominator).
    pub heap_modelled_bytes: usize,
    /// Heap traced payload bytes at 30 tabs.
    pub heap_traced_bytes: usize,
}

/// Run the deterministic part of the programme.
pub fn run_programme() -> Result<ProgrammeReport, CheckpointError> {
    let corpus = mixed_corpus(MAX_TABS, SEED);
    let rows = spiral_vortex::gc::measurement::footprint_rows(&corpus, &TAB_COUNTS);
    let slope = slope_report(&rows);
    let shared = build_shared_heap(&corpus);
    let isolated = build_isolated_heaps(&corpus);
    let accounting = accounting_report(&shared, &isolated);
    let snapshot_bytes = serialise_heap(&shared)?.len();
    Ok(ProgrammeReport {
        rows,
        slope,
        accounting,
        snapshot_bytes,
        heap_modelled_bytes: shared.modelled_bytes(),
        heap_traced_bytes: shared.traced_payload_bytes(),
    })
}

/// Render the gated byte metrics as `baseline.tsv` content.
pub fn baseline_text(report: &ProgrammeReport) -> String {
    let mut out = String::new();
    out.push_str("# memory-spike baseline: deterministic byte metrics only (timing excluded)\n");
    out.push_str("# columns: tabs, shared_modelled_bytes, isolated_modelled_bytes, shared_traced_bytes, isolated_traced_bytes\n");
    for row in &report.rows {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            row.tabs,
            row.shared_modelled_bytes,
            row.isolated_modelled_bytes,
            row.shared_traced_bytes,
            row.isolated_traced_bytes
        ));
    }
    out.push_str("# slope: shared_slope_bytes_per_tab, isolated_slope_bytes_per_tab, slope_ratio, ratio_at_max\n");
    out.push_str(&format!(
        "slope\t{:.6}\t{:.6}\t{:.6}\t{:.6}\n",
        report.slope.shared_slope_bytes_per_tab,
        report.slope.isolated_slope_bytes_per_tab,
        report.slope.slope_ratio,
        report.slope.ratio_at_max
    ));
    out.push_str("# accounting: total_accounted_bytes, total_modelled_bytes, total_traced_bytes, residual_bytes, residual_fraction\n");
    out.push_str(&format!(
        "accounting\t{}\t{}\t{}\t{}\t{:.6}\n",
        report.accounting.total_accounted_bytes,
        report.accounting.total_modelled_bytes,
        report.accounting.total_traced_bytes,
        report.accounting.residual_bytes,
        report.accounting.residual_fraction
    ));
    out.push_str("# checkpoint: snapshot_bytes, heap_modelled_bytes, heap_traced_bytes\n");
    out.push_str(&format!(
        "checkpoint\t{}\t{}\t{}\n",
        report.snapshot_bytes, report.heap_modelled_bytes, report.heap_traced_bytes
    ));
    out
}

/// Parsed `baseline.tsv` for the regression gate.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedBaseline {
    /// `(tabs, shared_modelled, isolated_modelled, shared_traced, isolated_traced)`.
    pub rows: Vec<(usize, usize, usize, usize, usize)>,
    /// `(shared_slope, isolated_slope, slope_ratio, ratio_at_max)`.
    pub slope: (f64, f64, f64, f64),
    /// `(accounted, modelled, traced, residual, residual_fraction)`.
    pub accounting: (usize, usize, usize, usize, f64),
    /// `(snapshot_bytes, heap_modelled_bytes, heap_traced_bytes)`.
    pub checkpoint: (usize, usize, usize),
}

/// Parse `baseline_text` output back into structured fields.
/// Errors name the offending line; nothing is skipped silently
/// except comments and blank lines.
pub fn parse_baseline(text: &str) -> Result<ParsedBaseline, String> {
    let mut rows: Vec<(usize, usize, usize, usize, usize)> = Vec::new();
    let mut slope: Option<(f64, f64, f64, f64)> = None;
    let mut accounting: Option<(usize, usize, usize, usize, f64)> = None;
    let mut checkpoint: Option<(usize, usize, usize)> = None;
    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let parse_usize = |raw: &str| -> Result<usize, String> {
            raw.parse()
                .map_err(|_| format!("line {}: bad integer {raw:?}", lineno + 1))
        };
        let parse_f64 = |raw: &str| -> Result<f64, String> {
            raw.parse()
                .map_err(|_| format!("line {}: bad float {raw:?}", lineno + 1))
        };
        match fields.first().copied() {
            Some("slope") => {
                if fields.len() != 5 {
                    return Err(format!("line {}: slope needs 4 values", lineno + 1));
                }
                slope = Some((
                    parse_f64(fields[1])?,
                    parse_f64(fields[2])?,
                    parse_f64(fields[3])?,
                    parse_f64(fields[4])?,
                ));
            }
            Some("accounting") => {
                if fields.len() != 6 {
                    return Err(format!("line {}: accounting needs 5 values", lineno + 1));
                }
                accounting = Some((
                    parse_usize(fields[1])?,
                    parse_usize(fields[2])?,
                    parse_usize(fields[3])?,
                    parse_usize(fields[4])?,
                    parse_f64(fields[5])?,
                ));
            }
            Some("checkpoint") => {
                if fields.len() != 4 {
                    return Err(format!("line {}: checkpoint needs 3 values", lineno + 1));
                }
                checkpoint = Some((
                    parse_usize(fields[1])?,
                    parse_usize(fields[2])?,
                    parse_usize(fields[3])?,
                ));
            }
            _ => {
                if fields.len() != 5 {
                    return Err(format!("line {}: footprint row needs 5 values", lineno + 1));
                }
                rows.push((
                    parse_usize(fields[0])?,
                    parse_usize(fields[1])?,
                    parse_usize(fields[2])?,
                    parse_usize(fields[3])?,
                    parse_usize(fields[4])?,
                ));
            }
        }
    }
    Ok(ParsedBaseline {
        rows,
        slope: slope.ok_or_else(|| "baseline missing slope line".to_string())?,
        accounting: accounting.ok_or_else(|| "baseline missing accounting line".to_string())?,
        checkpoint: checkpoint.ok_or_else(|| "baseline missing checkpoint line".to_string())?,
    })
}

fn verdict_name(verdict: GateVerdict) -> &'static str {
    match verdict {
        GateVerdict::Pass => "PASS",
        GateVerdict::Marginal => "MARGINAL",
        GateVerdict::Fail => "FAIL",
        GateVerdict::NotMeasurable => "NOT-MEASURABLE",
    }
}

/// Human-readable report: rows, gate verdicts, and the timing
/// measurements supplied by the binary (release mode).
pub fn format_report(
    report: &ProgrammeReport,
    checkpoint: &CheckpointTiming,
    pause: &PauseReport,
) -> String {
    let mut out = String::new();
    out.push_str("Bet-1/Bet-4 memory measurement programme (M2-17)\n");
    out.push_str("=================================================\n\n");
    out.push_str("Footprint rows (modelled traced bytes, lower-bound model):\n");
    out.push_str("tabs  shared_modelled  isolated_modelled  shared_traced  isolated_traced\n");
    for row in &report.rows {
        out.push_str(&format!(
            "{:<5} {:<16} {:<18} {:<14} {}\n",
            row.tabs,
            row.shared_modelled_bytes,
            row.isolated_modelled_bytes,
            row.shared_traced_bytes,
            row.isolated_traced_bytes
        ));
    }
    out.push_str(&format!(
        "\nSlope: shared {:.1} B/tab, isolated {:.1} B/tab, ratio {:.4}; \
         at {} tabs ratio {:.4} -> {}\n",
        report.slope.shared_slope_bytes_per_tab,
        report.slope.isolated_slope_bytes_per_tab,
        report.slope.slope_ratio,
        report.slope.tabs_at_max,
        report.slope.ratio_at_max,
        verdict_name(slope_gate(&report.slope))
    ));
    out.push_str(&format!(
        "Accounting: accounted {} B, modelled {} B, traced {} B, \
         residual {} B ({:.2}%) -> {}\n",
        report.accounting.total_accounted_bytes,
        report.accounting.total_modelled_bytes,
        report.accounting.total_traced_bytes,
        report.accounting.residual_bytes,
        report.accounting.residual_fraction * 100.0,
        verdict_name(accounting_gate(&report.accounting))
    ));
    let ratio_modelled = checkpoint.snapshot_bytes as f64 / checkpoint.heap_modelled_bytes as f64;
    let ratio_traced = checkpoint.snapshot_bytes as f64 / checkpoint.heap_traced_bytes as f64;
    out.push_str(&format!(
        "Checkpoint: snapshot {} B (x{:.3} modelled, x{:.3} traced), \
         write p50 {} us, restore p50 {} us over {} repeats -> {}\n",
        checkpoint.snapshot_bytes,
        ratio_modelled,
        ratio_traced,
        checkpoint.write_p50_us,
        checkpoint.restore_p50_us,
        checkpoint.repeats,
        verdict_name(checkpoint_gate(checkpoint))
    ));
    out.push_str(&format!(
        "Pause proxy: {} frames, {} background collects, gap p50 {} us, \
         p95 {} us, collect-frame p95 {} us, max {} us; control p95 {} us, \
         excess p95 {} us -> {}\n",
        pause.foreground_frames,
        pause.background_collects,
        pause.gap_p50_us,
        pause.gap_p95_us,
        pause.collect_frame_p95_us,
        pause.gap_max_us,
        pause.control_p95_us,
        pause.excess_p95_us,
        verdict_name(pause_gate(pause))
    ));
    out
}
