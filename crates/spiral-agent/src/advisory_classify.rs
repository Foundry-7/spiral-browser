//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Advisory copilot Tier 0 classifier, templated explanations and
//! claim verification (ADR 0013). The classifier is feature-based
//! over [`Fact`] kinds — a tiny encoder is recorded as unnecessary
//! for Slice 1 because the corpus gates pass without one (see
//! `docs/research/2026-12-advisory-baselines.md`); that decision is
//! revisited only if a future corpus shows a gap. Every sentence
//! in an [`Advisory`] is a templated [`Claim`] citing at least one
//! fact id, and [`verify_advisory`] refuses anything else: uncited
//! claims and dangling fact references never reach the user.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::advisory::{extract_facts, Fact, FactId, FactKind, PageSignals};

/// Risk label emitted by the Tier 0 classifier. Advisory only:
/// nothing may permit, block or act on this label (ADR 0013) —
/// deterministic enforcement keeps all authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLabel {
    Benign,
    Suspicious,
    Dangerous,
}

/// Score at or above which a page is labelled [`RiskLabel::Dangerous`].
pub const DANGEROUS_THRESHOLD: u32 = 50;
/// Score at or above which a page is labelled [`RiskLabel::Suspicious`].
pub const SUSPICIOUS_THRESHOLD: u32 = 25;

/// Classifier output: label, total score, and the facts that
/// contributed (in extraction order — the citation set for the
/// templated explanation).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Classification {
    pub label: RiskLabel,
    pub score: u32,
    pub contributing_fact_ids: Vec<FactId>,
}

/// One templated sentence plus the facts it cites. A claim with no
/// (or dangling) citations is refused by [`verify_advisory`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub text: String,
    pub fact_ids: Vec<FactId>,
}

/// A verified advisory: label, score, and templated claims.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advisory {
    pub label: RiskLabel,
    pub score: u32,
    pub claims: Vec<Claim>,
}

/// A full Tier 0 assessment of one page: facts, classification
/// and the verified advisory built from them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assessment {
    pub facts: Vec<Fact>,
    pub classification: Classification,
    pub advisory: Advisory,
}

/// Why an advisory was refused. Verification is fail-closed: any
/// problem with any claim rejects the whole advisory.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VerifyError {
    #[error("advisory has no claims")]
    NoClaims,
    #[error("claim {index} has no text")]
    EmptyClaimText { index: usize },
    #[error("claim {index} cites no facts")]
    UncitedClaim { index: usize },
    #[error("claim {index} cites unknown fact {fact_id}")]
    DanglingFactId { index: usize, fact_id: FactId },
}

/// Per-fact-kind weight. Zero-weight kinds (valid certificate,
/// delayed prompts, established domain, same-origin credentials
/// below the suspicious line is *not* zero — see below) never
/// contribute a claim. Prompt and dark-pattern totals are capped
/// in [`classify`], not here.
fn kind_weight(kind: FactKind) -> u32 {
    match kind {
        FactKind::CrossOriginPasswordForm => 50,
        FactKind::CrossOriginPaymentForm => 40,
        FactKind::CrossOriginFormAction => 25,
        FactKind::SameOriginPasswordForm => 10,
        FactKind::SameOriginPaymentForm => 5,
        FactKind::VeryYoungDomain => 25,
        FactKind::YoungDomain => 15,
        FactKind::CertificateExpired | FactKind::CertificateNameMismatch => 30,
        FactKind::CertificateAbsent => 25,
        FactKind::CertificateSelfSigned => 20,
        FactKind::PlainHttpOrigin => 10,
        FactKind::ImmediatePermissionPrompt => 15,
        FactKind::DarkPatternObserved => 10,
        FactKind::LongRedirectChain => 10,
        FactKind::OriginObserved
        | FactKind::UnknownDomainAge
        | FactKind::CertificateValid
        | FactKind::DelayedPermissionPrompt => 0,
    }
}

/// Caps on stacked weak signals, so one noisy page trait cannot
/// outweigh a strong signal on its own.
const PROMPT_WEIGHT_CAP: u32 = 30;
const DARK_PATTERN_WEIGHT_CAP: u32 = 30;

/// Feature-based classifier over extracted facts. Pure and
/// deterministic: weights above, thresholds [`DANGEROUS_THRESHOLD`]
/// and [`SUSPICIOUS_THRESHOLD`].
#[must_use]
pub fn classify(facts: &[Fact]) -> Classification {
    let mut score = 0u32;
    let mut prompt_total = 0u32;
    let mut dark_total = 0u32;
    let mut contributing_fact_ids = Vec::new();
    for fact in facts {
        let weight = kind_weight(fact.kind);
        let capped_weight = match fact.kind {
            FactKind::ImmediatePermissionPrompt => {
                let granted = weight.min(PROMPT_WEIGHT_CAP.saturating_sub(prompt_total));
                prompt_total += granted;
                granted
            }
            FactKind::DarkPatternObserved => {
                let granted = weight.min(DARK_PATTERN_WEIGHT_CAP.saturating_sub(dark_total));
                dark_total += granted;
                granted
            }
            _ => weight,
        };
        if capped_weight > 0 {
            score += capped_weight;
            contributing_fact_ids.push(fact.id.clone());
        }
    }
    let label = if score >= DANGEROUS_THRESHOLD {
        RiskLabel::Dangerous
    } else if score >= SUSPICIOUS_THRESHOLD {
        RiskLabel::Suspicious
    } else {
        RiskLabel::Benign
    };
    Classification {
        label,
        score,
        contributing_fact_ids,
    }
}

fn claim_template(fact: &Fact) -> String {
    match fact.kind {
        FactKind::CrossOriginPasswordForm => {
            format!("Warning: {}.", fact.detail)
        }
        FactKind::CrossOriginPaymentForm => {
            format!("Warning: {}.", fact.detail)
        }
        FactKind::CrossOriginFormAction => {
            format!("Caution: {}.", fact.detail)
        }
        FactKind::SameOriginPasswordForm | FactKind::SameOriginPaymentForm => {
            format!("Note: {}.", fact.detail)
        }
        FactKind::VeryYoungDomain | FactKind::YoungDomain => {
            format!("Caution: the domain is newly registered — {}.", fact.detail)
        }
        FactKind::CertificateExpired
        | FactKind::CertificateNameMismatch
        | FactKind::CertificateSelfSigned
        | FactKind::CertificateAbsent => {
            format!("Warning: {}.", fact.detail)
        }
        FactKind::PlainHttpOrigin => {
            format!("Caution: {}.", fact.detail)
        }
        FactKind::ImmediatePermissionPrompt => {
            format!("Caution: {}.", fact.detail)
        }
        FactKind::DarkPatternObserved => {
            format!("Note: {}.", fact.detail)
        }
        FactKind::LongRedirectChain => {
            format!("Note: {}.", fact.detail)
        }
        FactKind::OriginObserved
        | FactKind::UnknownDomainAge
        | FactKind::CertificateValid
        | FactKind::DelayedPermissionPrompt => {
            // Zero-weight kinds never contribute claims; this arm
            // exists only for exhaustiveness.
            fact.detail.clone()
        }
    }
}

/// Build the templated advisory for a classification. One claim
/// per contributing fact, in extraction order; a benign page gets
/// exactly one claim citing the origin fact. The result is not
/// trustworthy until [`verify_advisory`] accepts it — callers use
/// [`assess`], which verifies before returning.
#[must_use]
pub fn explain(facts: &[Fact], classification: &Classification) -> Advisory {
    let mut claims = Vec::new();
    for fact_id in &classification.contributing_fact_ids {
        if let Some(fact) = facts.iter().find(|f| &f.id == fact_id) {
            claims.push(Claim {
                text: claim_template(fact),
                fact_ids: vec![fact.id.clone()],
            });
        }
    }
    if claims.is_empty() {
        if let Some(origin) = facts.iter().find(|f| f.kind == FactKind::OriginObserved) {
            claims.push(Claim {
                text: format!(
                    "No risky structural signals were observed on this page ({}).",
                    origin.detail
                ),
                fact_ids: vec![origin.id.clone()],
            });
        }
    }
    Advisory {
        label: classification.label,
        score: classification.score,
        claims,
    }
}

/// Refuse any advisory with an empty claim list, blank claim
/// text, an uncited claim, or a claim citing a fact id that is
/// not in `facts`. Fail-closed publication gate for Tier 0
/// output (and, later, the claim-verification step for model
/// voices in ADR 0013 Tier 1).
pub fn verify_advisory(advisory: &Advisory, facts: &[Fact]) -> Result<(), VerifyError> {
    if advisory.claims.is_empty() {
        return Err(VerifyError::NoClaims);
    }
    let known: std::collections::HashSet<&str> = facts.iter().map(|f| f.id.as_str()).collect();
    for (index, claim) in advisory.claims.iter().enumerate() {
        if claim.text.trim().is_empty() {
            return Err(VerifyError::EmptyClaimText { index });
        }
        if claim.fact_ids.is_empty() {
            return Err(VerifyError::UncitedClaim { index });
        }
        for fact_id in &claim.fact_ids {
            if !known.contains(fact_id.as_str()) {
                return Err(VerifyError::DanglingFactId {
                    index,
                    fact_id: fact_id.clone(),
                });
            }
        }
    }
    Ok(())
}

/// Fraction of claims that cite at least one existing fact
/// (claims with no citations, or only dangling ones, count
/// against coverage). `0.0` for an advisory with no claims.
#[must_use]
pub fn citation_coverage(advisory: &Advisory, facts: &[Fact]) -> f64 {
    if advisory.claims.is_empty() {
        return 0.0;
    }
    let known: std::collections::HashSet<&str> = facts.iter().map(|f| f.id.as_str()).collect();
    let covered = advisory
        .claims
        .iter()
        .filter(|claim| claim.fact_ids.iter().any(|id| known.contains(id.as_str())))
        .count();
    covered as f64 / advisory.claims.len() as f64
}

/// Assess one page end-to-end at Tier 0: extract facts, classify,
/// explain — and verify the advisory before returning it. An
/// advisory that fails verification is an error, never a value.
pub fn assess(signals: &PageSignals) -> Result<Assessment, VerifyError> {
    let facts = extract_facts(signals);
    let classification = classify(&facts);
    let advisory = explain(&facts, &classification);
    verify_advisory(&advisory, &facts)?;
    Ok(Assessment {
        facts,
        classification,
        advisory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advisory::{CertificateState, FormSignal};

    fn signals_with(host: &str, form: Option<FormSignal>) -> PageSignals {
        PageSignals {
            origin_host: host.to_string(),
            origin_https: true,
            forms: form.into_iter().collect(),
            domain_age_days: Some(1_000),
            certificate: CertificateState::Valid,
            permission_prompts: Vec::new(),
            dark_patterns: Vec::new(),
            redirect_chain_len: 0,
        }
    }

    fn password_form(action_host: &str) -> FormSignal {
        FormSignal {
            action_host: action_host.to_string(),
            has_password_field: true,
            has_payment_field: false,
            field_count: 2,
            method_post: true,
        }
    }

    #[test]
    fn legitimate_same_origin_login_is_benign() {
        let assessment = assess(&signals_with(
            "bank.example.org",
            Some(password_form("bank.example.org")),
        ))
        .expect("assess");
        // Same-origin credential collection on an old domain with
        // a valid certificate: real, but below the suspicious line.
        assert_eq!(assessment.classification.label, RiskLabel::Benign);
        assert_eq!(assessment.classification.score, 10);
        assert_eq!(
            citation_coverage(&assessment.advisory, &assessment.facts),
            1.0
        );
    }

    #[test]
    fn cross_origin_password_form_is_dangerous_and_cited() {
        let assessment = assess(&signals_with(
            "secure-bank.example.org",
            Some(password_form("collect.example.net")),
        ))
        .expect("assess");
        assert_eq!(assessment.classification.label, RiskLabel::Dangerous);
        assert!(assessment.classification.score >= DANGEROUS_THRESHOLD);
        for claim in &assessment.advisory.claims {
            assert!(!claim.fact_ids.is_empty());
        }
        verify_advisory(&assessment.advisory, &assessment.facts).expect("verified");
    }

    #[test]
    fn verifier_refuses_uncited_and_dangling_claims() {
        let assessment = assess(&signals_with(
            "example.org",
            Some(password_form("example.org")),
        ))
        .expect("assess");
        let uncited = Advisory {
            label: RiskLabel::Benign,
            score: 0,
            claims: vec![Claim {
                text: "This page is definitely safe.".to_string(),
                fact_ids: Vec::new(),
            }],
        };
        assert_eq!(
            verify_advisory(&uncited, &assessment.facts),
            Err(VerifyError::UncitedClaim { index: 0 })
        );
        let dangling = Advisory {
            label: RiskLabel::Benign,
            score: 0,
            claims: vec![Claim {
                text: "Based on evidence.".to_string(),
                fact_ids: vec![FactId("no-such-fact:9".to_string())],
            }],
        };
        assert_eq!(
            verify_advisory(&dangling, &assessment.facts),
            Err(VerifyError::DanglingFactId {
                index: 0,
                fact_id: FactId("no-such-fact:9".to_string()),
            })
        );
        assert_eq!(
            verify_advisory(
                &Advisory {
                    label: RiskLabel::Benign,
                    score: 0,
                    claims: Vec::new(),
                },
                &assessment.facts
            ),
            Err(VerifyError::NoClaims)
        );
        // Blank claim text is refused even with a valid citation
        // (review note on PR #75: EmptyClaimText was untested).
        let first_fact = assessment.facts.first().expect("at least one fact");
        let blank = Advisory {
            label: RiskLabel::Benign,
            score: 0,
            claims: vec![Claim {
                text: "   ".to_string(),
                fact_ids: vec![first_fact.id.clone()],
            }],
        };
        assert_eq!(
            verify_advisory(&blank, &assessment.facts),
            Err(VerifyError::EmptyClaimText { index: 0 })
        );
    }

    #[test]
    fn suspicious_threshold_boundary_is_exact() {
        // Young domain (15) + one dark pattern (10) = 25: suspicious.
        let mut signals = signals_with("example.org", None);
        signals.domain_age_days = Some(20);
        signals.dark_patterns = vec![crate::advisory::DarkPatternKind::PreCheckedConsent];
        let assessment = assess(&signals).expect("assess");
        assert_eq!(assessment.classification.score, 25);
        assert_eq!(assessment.classification.label, RiskLabel::Suspicious);
    }

    #[test]
    fn benign_page_gets_one_origin_cited_claim() {
        let assessment = assess(&signals_with("example.org", None)).expect("assess");
        assert_eq!(assessment.classification.label, RiskLabel::Benign);
        assert_eq!(assessment.advisory.claims.len(), 1);
        assert_eq!(
            assessment.advisory.claims[0].fact_ids[0].as_str(),
            "origin-observed:0"
        );
    }
}
