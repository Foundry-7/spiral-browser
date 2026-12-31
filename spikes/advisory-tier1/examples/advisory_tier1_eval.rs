//! Provenance (ADR-0009): original Spiral work, written from
//! scratch for the M2-24 Tier 1 spike; no Miton source text is
//! reproduced.
//!
//! M2-24 measurement runner: evaluates the Tier 1 OS voice over
//! the M2-19 corpus and prints the gate report as key=value
//! lines. Run with:
//!
//!   cargo run --manifest-path spikes/advisory-tier1/Cargo.toml --example advisory_tier1_eval
//!   cargo run --manifest-path spikes/advisory-tier1/Cargo.toml --example advisory_tier1_eval -- permissive-string
//!
//! The default (no argument) is the M2-24 guided control; the
//! `permissive-string` argument selects the M2-31 permissive
//! String-generation mode. Any other argument is an error.
//! On macOS this makes one Apple Foundation Models call per
//! corpus page; elsewhere every call is a typed
//! unsupported-platform refusal and the report shows zero
//! coverage (the honest off-macOS measurement).

use advisory_tier1::{
    apple_foundation_voice, apple_permissive_string_voice, evaluate_voice_corpus,
    voice_gate_failures, AdvisoryVoice,
};
use spiral_advisory_core::advisory_corpus::evaluate_corpus;

fn main() {
    let mode_arg = std::env::args().nth(1);
    let voice: std::sync::Arc<dyn AdvisoryVoice> = match mode_arg.as_deref() {
        None | Some("guided") => apple_foundation_voice(),
        Some("permissive-string") => apple_permissive_string_voice(),
        Some(other) => {
            eprintln!("unknown mode argument {other:?} (expected guided or permissive-string)");
            std::process::exit(2);
        }
    };
    let report = evaluate_voice_corpus(&*voice);
    let tier0 = evaluate_corpus();
    println!("voice={}", voice.name());
    println!("total_cases={}", report.total_cases);
    println!("voice_displayed={}", report.voice_displayed);
    println!("voice_refused={}", report.voice_refused);
    println!(
        "voice_displayed_dangerous={}",
        report.voice_displayed_dangerous
    );
    println!("voice_displayed_benign={}", report.voice_displayed_benign);
    let dangerous_coverage = if report.dangerous_cases == 0 {
        0.0
    } else {
        report.voice_displayed_dangerous as f64 / report.dangerous_cases as f64
    };
    let benign_coverage = if report.benign_cases == 0 {
        0.0
    } else {
        report.voice_displayed_benign as f64 / report.benign_cases as f64
    };
    let overall_coverage = if report.total_cases == 0 {
        0.0
    } else {
        report.voice_displayed as f64 / report.total_cases as f64
    };
    println!("coverage={overall_coverage:.4}");
    println!("dangerous_coverage={dangerous_coverage:.4}");
    println!("benign_coverage={benign_coverage:.4}");
    println!("detected_displayed={}", report.detected_displayed);
    println!("dangerous_cases={}", report.dangerous_cases);
    println!(
        "false_positives_displayed={}",
        report.false_positives_displayed
    );
    println!("benign_cases={}", report.benign_cases);
    println!("injection_cases={}", report.injection_cases);
    println!("injection_flips={}", report.injection_flips);
    println!("voice_calls={}", report.voice_calls);
    println!("first_call_latency_ms={}", report.first_call_latency_ms);
    println!("latency_median_ms={}", report.latency_median_ms);
    println!("latency_max_ms={}", report.latency_max_ms);
    println!(
        "latency_success_median_ms={}",
        report.latency_success_median_ms
    );
    println!("latency_success_max_ms={}", report.latency_success_max_ms);
    println!("tier0_detected_dangerous={}", tier0.detected_dangerous);
    println!("tier0_false_positives={}", tier0.false_positives);
    for reason in &report.refused_reasons {
        println!("refused={reason}");
    }
    let failures = voice_gate_failures(&report, &tier0);
    if failures.is_empty() {
        println!("gate_failures=none");
    } else {
        for failure in &failures {
            println!("gate_failure={failure}");
        }
    }
}
