//! Provenance (ADR-0009): original Spiral work, written from
//! scratch for the M2-25 Tier 2 spike; no Miton source text is
//! reproduced.
//!
//! M2-25 measurement runner: evaluates one pinned Bonsai
//! component voice over the M2-19 corpus and prints the gate
//! report as key=value lines. Run with:
//!
//!   cargo run --manifest-path spikes/advisory-tier2/Cargo.toml --example advisory_bonsai_eval -- \
//!       bonsai-1bit-4b /path/to/Bonsai-4B-Q1_0.gguf [llama-completion]
//!
//! The first argument is a pinned candidate id (see
//! `bonsai_candidate`); the second is the downloaded component
//! file, verified against its pin (exact size and SHA-256)
//! before any generation; the optional third is the
//! `llama-completion` binary (default: `llama-completion` from
//! `PATH`). Unknown candidates and missing arguments exit 2;
//! a component that fails verification exits 1 with the typed
//! reason. Gate verdicts reuse the Tier 1 constants through
//! `voice_gate_failures`, exactly as the Tier 1 runner does.

use advisory_tier1::{evaluate_voice_corpus, voice_gate_failures};
use advisory_tier2::{bonsai_candidate, bonsai_candidates, bonsai_voice, verify_bonsai_file};
use spiral_advisory_core::advisory_corpus::evaluate_corpus;

fn usage() -> ! {
    let ids: Vec<&str> = bonsai_candidates()
        .iter()
        .map(|candidate| candidate.id)
        .collect();
    eprintln!(
        "usage: advisory_bonsai_eval <candidate-id> <model-path> [llama-completion]\n\
         candidate-id is one of: {}",
        ids.join(", ")
    );
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(candidate_id) = args.next() else {
        usage();
    };
    let Some(model_path) = args.next() else {
        usage();
    };
    let binary = args
        .next()
        .unwrap_or_else(|| "llama-completion".to_string());
    if args.next().is_some() {
        usage();
    }
    let Some(candidate) = bonsai_candidate(&candidate_id) else {
        eprintln!(
            "unknown candidate {candidate_id:?} (expected one of: {})",
            bonsai_candidates()
                .iter()
                .map(|candidate| candidate.id)
                .collect::<Vec<_>>()
                .join(", ")
        );
        std::process::exit(2);
    };
    if let Err(err) = verify_bonsai_file(candidate, std::path::Path::new(&model_path)) {
        eprintln!("component verification failed: {err}");
        std::process::exit(1);
    }
    let voice = match bonsai_voice(candidate, &model_path, &binary) {
        Ok(voice) => voice,
        Err(err) => {
            eprintln!("component voice unavailable: {err}");
            std::process::exit(1);
        }
    };
    println!("candidate={}", candidate.id);
    println!("candidate_name={}", candidate.name);
    println!("repo={}", candidate.repo);
    println!("revision={}", candidate.revision);
    println!("file_name={}", candidate.file_name);
    println!("file_size_bytes={}", candidate.file_size_bytes);
    println!("sha256={}", candidate.sha256_hex);
    println!("licence={}", candidate.licence);
    println!("gguf_format={}", candidate.gguf_format);
    println!("requires_prismml_fork={}", candidate.requires_prismml_fork);
    println!("voice={}", voice.name());
    let report = evaluate_voice_corpus(&*voice);
    let tier0 = evaluate_corpus();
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
