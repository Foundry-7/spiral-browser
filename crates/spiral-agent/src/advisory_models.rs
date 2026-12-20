//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Advisory copilot model-choice data (ADR 0013 Slice 1, item
//! 6-data): Miton dashboard salvage as typed data, not UI. Every
//! score carries a [`ScoreProvenance`] label — measured on
//! Spiral's own corpus, estimated by Spiral, or vendor-claimed —
//! plus its source, so the deferred dashboard surface (M3 shell;
//! `spiral-ui` is frozen) can never present a vendor number as a
//! measurement. Tier 0 scores are populated from this spike's
//! [`GateReport`]; Bonsai sizes are the exact pinned file sizes
//! measured at the M2-25 spike downloads (2026-12-20; the earlier
//! vendor-documented round figures from the M2-19 research notes
//! are superseded there); Falcon-E
//! and LFM are listed as excluded with their licence reasons.

use serde::{Deserialize, Serialize};

use crate::advisory_corpus::GateReport;

/// Where a score's number came from. The label travels with the
/// value everywhere the data goes: measured (Spiral corpus),
/// estimated (Spiral judgement), vendor-claimed (upstream docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoreProvenance {
    Measured,
    Estimated,
    VendorClaimed,
}

impl ScoreProvenance {
    /// Dashboard label for this provenance.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            ScoreProvenance::Measured => "measured",
            ScoreProvenance::Estimated => "estimated",
            ScoreProvenance::VendorClaimed => "vendor-claimed",
        }
    }
}

/// One provenance-labelled metric for a candidate model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CandidateScore {
    pub metric: String,
    pub value: f64,
    pub unit: String,
    pub provenance: ScoreProvenance,
    pub source: String,
}

/// One candidate advisory voice (model tier in ADR 0013 terms).
/// `excluded_reason` is `Some` for candidates considered and
/// rejected as defaults; excluded candidates carry no scores.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelCandidate {
    pub id: String,
    pub name: String,
    /// ADR 0013 tier: "tier-0", "tier-1", "tier-2", ...
    pub tier: String,
    /// Download size in bytes; `Some(0)` means nothing to
    /// download (in-binary or OS-provided).
    pub bundle_size_bytes: Option<u64>,
    pub licence: String,
    pub scores: Vec<CandidateScore>,
    pub excluded_reason: Option<String>,
}

fn score(
    metric: &str,
    value: f64,
    unit: &str,
    provenance: ScoreProvenance,
    source: &str,
) -> CandidateScore {
    CandidateScore {
        metric: metric.to_string(),
        value,
        unit: unit.to_string(),
        provenance,
        source: source.to_string(),
    }
}

/// Candidate voices for the model-choice surface, populated from
/// this spike's corpus results (Tier 0, measured), the exact
/// pinned Bonsai file sizes measured at the M2-25 spike downloads
/// (measured; see each score's source), and OS provision
/// (estimated from ADR 0013).
/// Latency and per-page cost for model tiers are deliberately
/// absent: Slice 1 measured no model tier, so no number is
/// claimed here — the deferred Tier 1/Tier 2 evaluations own
/// those measurements.
#[must_use]
pub fn candidate_models(report: &GateReport) -> Vec<ModelCandidate> {
    let corpus_source =
        "M2-19 Slice 1 synthetic corpus (docs/research/2026-12-advisory-baselines.md)";
    vec![
        ModelCandidate {
            id: "tier0-feature-classifier".to_string(),
            name: "Tier 0 feature classifier (in-binary)".to_string(),
            tier: "tier-0".to_string(),
            bundle_size_bytes: Some(0),
            licence: "MPL-2.0 (in-tree)".to_string(),
            scores: vec![
                score(
                    "dangerous_set_detection_rate",
                    report.detection_rate,
                    "fraction",
                    ScoreProvenance::Measured,
                    corpus_source,
                ),
                score(
                    "benign_false_positive_rate",
                    report.false_positive_rate,
                    "fraction",
                    ScoreProvenance::Measured,
                    corpus_source,
                ),
                score(
                    "citation_coverage",
                    report.citation_coverage,
                    "fraction",
                    ScoreProvenance::Measured,
                    corpus_source,
                ),
                score(
                    "injection_flips",
                    report.injection_flips as f64,
                    "count",
                    ScoreProvenance::Measured,
                    corpus_source,
                ),
            ],
            excluded_reason: None,
        },
        ModelCandidate {
            id: "apple-foundation-models".to_string(),
            name: "Apple Foundation Models (OS voice)".to_string(),
            tier: "tier-1".to_string(),
            bundle_size_bytes: Some(0),
            licence: "OS platform terms".to_string(),
            scores: vec![score(
                "download_size_bytes",
                0.0,
                "bytes",
                ScoreProvenance::Estimated,
                "OS-provided on macOS 26+; no Spiral download (ADR 0013)",
            )],
            excluded_reason: None,
        },
        ModelCandidate {
            id: "bonsai-1bit-4b".to_string(),
            name: "Bonsai 1-bit 4B (llama.cpp component)".to_string(),
            tier: "tier-2".to_string(),
            bundle_size_bytes: Some(572_270_624),
            licence: "Apache-2.0".to_string(),
            scores: vec![score(
                "download_size_bytes",
                572_270_624.0,
                "bytes",
                ScoreProvenance::Measured,
                "pinned file Bonsai-4B-Q1_0.gguf measured at the M2-25 spike download \
                 (2026-12-20; docs/research/2026-12-advisory-tier2-bonsai.md)",
            )],
            excluded_reason: None,
        },
        ModelCandidate {
            id: "bonsai-ternary-4b".to_string(),
            name: "Bonsai ternary 4B (llama.cpp component)".to_string(),
            tier: "tier-2".to_string(),
            bundle_size_bytes: Some(1_137_806_656),
            licence: "Apache-2.0".to_string(),
            scores: vec![score(
                "download_size_bytes",
                1_137_806_656.0,
                "bytes",
                ScoreProvenance::Measured,
                "pinned file Ternary-Bonsai-4B-Q2_0_g64.gguf (official group-64 Q2_0) \
                 measured at the M2-25 spike download \
                 (2026-12-20; docs/research/2026-12-advisory-tier2-bonsai.md)",
            )],
            excluded_reason: None,
        },
        ModelCandidate {
            id: "bonsai-1bit-8b".to_string(),
            name: "Bonsai 1-bit 8B (llama.cpp component)".to_string(),
            tier: "tier-2".to_string(),
            bundle_size_bytes: Some(1_158_654_496),
            licence: "Apache-2.0".to_string(),
            scores: vec![score(
                "download_size_bytes",
                1_158_654_496.0,
                "bytes",
                ScoreProvenance::Measured,
                "pinned file Bonsai-8B-Q1_0.gguf measured at the M2-25 spike download \
                 (2026-12-20; docs/research/2026-12-advisory-tier2-bonsai.md)",
            )],
            excluded_reason: None,
        },
        ModelCandidate {
            id: "falcon-e".to_string(),
            name: "Falcon-E".to_string(),
            tier: "tier-2".to_string(),
            bundle_size_bytes: None,
            licence: "custom (vendor)".to_string(),
            scores: Vec::new(),
            excluded_reason: Some(
                "custom licence and English-only; excluded as a default \
                 (ADR 0013 consequences)"
                    .to_string(),
            ),
        },
        ModelCandidate {
            id: "lfm".to_string(),
            name: "LFM".to_string(),
            tier: "tier-2".to_string(),
            bundle_size_bytes: None,
            licence: "revenue-capped (vendor)".to_string(),
            scores: Vec::new(),
            excluded_reason: Some(
                "revenue-capped licence; excluded as a default \
                 (ADR 0013 consequences)"
                    .to_string(),
            ),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advisory_corpus::evaluate_corpus;

    fn report() -> GateReport {
        evaluate_corpus()
    }

    #[test]
    fn tier0_scores_are_measured_from_the_corpus_report() {
        let report = report();
        let candidates = candidate_models(&report);
        let tier0 = candidates
            .iter()
            .find(|c| c.id == "tier0-feature-classifier")
            .expect("tier0 candidate");
        assert_eq!(tier0.tier, "tier-0");
        assert_eq!(tier0.bundle_size_bytes, Some(0));
        for wanted in [
            "dangerous_set_detection_rate",
            "benign_false_positive_rate",
            "citation_coverage",
            "injection_flips",
        ] {
            let found = tier0
                .scores
                .iter()
                .find(|s| s.metric == wanted)
                .expect(wanted);
            assert_eq!(found.provenance, ScoreProvenance::Measured);
            assert!(!found.source.is_empty());
        }
        let detection = tier0
            .scores
            .iter()
            .find(|s| s.metric == "dangerous_set_detection_rate")
            .expect("detection");
        assert_eq!(detection.value, report.detection_rate);
        assert!(detection.value >= 0.75);
    }

    #[test]
    fn every_score_is_provenance_labelled_with_a_source() {
        for candidate in candidate_models(&report()) {
            for score in &candidate.scores {
                assert!(
                    !score.source.is_empty(),
                    "{}:{} has no source",
                    candidate.id,
                    score.metric
                );
                assert!(
                    matches!(
                        score.provenance,
                        ScoreProvenance::Measured
                            | ScoreProvenance::Estimated
                            | ScoreProvenance::VendorClaimed
                    ),
                    "provenance must be one of the three labels"
                );
            }
            if candidate.excluded_reason.is_some() {
                assert!(
                    candidate.scores.is_empty(),
                    "{}: excluded candidates carry no scores",
                    candidate.id
                );
            }
        }
    }

    #[test]
    fn bonsai_sizes_are_the_pinned_measured_files_and_licences_recorded() {
        let candidates = candidate_models(&report());
        for (id, bytes) in [
            ("bonsai-1bit-4b", 572_270_624u64),
            ("bonsai-ternary-4b", 1_137_806_656),
            ("bonsai-1bit-8b", 1_158_654_496),
        ] {
            let candidate = candidates.iter().find(|c| c.id == id).expect(id);
            assert_eq!(candidate.bundle_size_bytes, Some(bytes));
            assert_eq!(candidate.licence, "Apache-2.0");
            assert_eq!(candidate.tier, "tier-2");
            let size = candidate
                .scores
                .iter()
                .find(|s| s.metric == "download_size_bytes")
                .expect("size score");
            assert_eq!(size.provenance, ScoreProvenance::Measured);
            assert_eq!(size.value, bytes as f64);
            // The model-choice ids join the pinned registry in
            // `crate::advisory_bonsai` at the same sizes.
            let pinned = crate::advisory_bonsai::bonsai_candidate(id).expect("pinned candidate");
            assert_eq!(pinned.file_size_bytes, bytes);
        }
        for excluded in ["falcon-e", "lfm"] {
            let candidate = candidates
                .iter()
                .find(|c| c.id == excluded)
                .expect(excluded);
            assert!(candidate.excluded_reason.is_some());
        }
        // Labels are stable strings for the future dashboard.
        assert_eq!(ScoreProvenance::Measured.label(), "measured");
        assert_eq!(ScoreProvenance::Estimated.label(), "estimated");
        assert_eq!(ScoreProvenance::VendorClaimed.label(), "vendor-claimed");
    }
}
