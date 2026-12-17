//! Programme binary: runs the deterministic byte programme plus
//! the wall-clock checkpoint and pause measurements, prints the
//! human report, and optionally writes `baseline.tsv`.
//!
//! Usage:
//!   cargo run --release --manifest-path tests/memory-spike/Cargo.toml
//!   cargo run --release --manifest-path tests/memory-spike/Cargo.toml -- --baseline tests/memory-spike/baseline.tsv
//!
//! Timing numbers belong in a release build; byte metrics are
//! identical in debug and release.

use std::error::Error;

use memory_spike::{baseline_text, format_report, run_programme, MAX_TABS, SEED};
use spiral_vortex::gc::measurement::{
    build_shared_heap, measure_background_pause, measure_checkpoint, mixed_corpus,
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let baseline_path = match args.iter().position(|arg| arg == "--baseline") {
        Some(index) => args.get(index + 1).map(String::as_str),
        None => None,
    };

    let report = run_programme()?;
    let corpus = mixed_corpus(MAX_TABS, SEED);
    let shared = build_shared_heap(&corpus);
    // Release-timing repeats; the gate test covers bytes only.
    let checkpoint = measure_checkpoint(&shared, 15)?;
    let pause = measure_background_pause(32, 1024, 1200, 60);

    print!("{}", format_report(&report, &checkpoint, &pause));

    if let Some(path) = baseline_path {
        std::fs::write(path, baseline_text(&report))?;
        println!("\nbaseline written to {path}");
    }
    Ok(())
}
