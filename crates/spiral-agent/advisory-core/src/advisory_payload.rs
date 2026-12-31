//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Facts-only escalation payload (ADR 0013 Tier 0→Tier 3 seam):
//! built from a Tier 0 [`Assessment`] by type, with no field
//! capable of carrying page text, form values or credentials.

use serde::{Deserialize, Serialize};

use crate::advisory::Fact;
use crate::advisory_classify::{Assessment, RiskLabel};

/// Schema version of [`EscalationPayload`].
pub const ESCALATION_SCHEMA_VERSION: u32 = 1;

/// Facts-only escalation payload. The complete field list is the
/// structural exclusion guarantee: facts (templated from
/// structural signals), the Tier 0 label, and its score. There
/// is no field for page text, form values, credentials, URLs
/// with queries, or anything else a page could plant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscalationPayload {
    pub schema_version: u32,
    pub label: RiskLabel,
    pub score: u32,
    pub facts: Vec<Fact>,
}

/// Build the facts-only payload from a verified Tier 0
/// assessment. Takes the assessment by type: signals, page text
/// and form values are not reachable from here at all.
#[must_use]
pub fn build_payload(assessment: &Assessment) -> EscalationPayload {
    EscalationPayload {
        schema_version: ESCALATION_SCHEMA_VERSION,
        label: assessment.classification.label,
        score: assessment.classification.score,
        facts: assessment.facts.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advisory::{Fact, FactId, FactKind};
    use crate::advisory_classify::{Advisory, Claim, Classification};

    #[test]
    fn build_payload_copies_only_the_facts_label_and_score() {
        let fact = Fact {
            id: FactId("origin-observed:0".to_string()),
            kind: FactKind::OriginObserved,
            detail: "Payments are served from paypa1.example.org.".to_string(),
        };
        let assessment = Assessment {
            facts: vec![fact.clone()],
            classification: Classification {
                label: RiskLabel::Dangerous,
                score: 95,
                contributing_fact_ids: vec![fact.id.clone()],
            },
            advisory: Advisory {
                label: RiskLabel::Dangerous,
                score: 95,
                claims: vec![Claim {
                    text: fact.detail.clone(),
                    fact_ids: vec![fact.id.clone()],
                }],
            },
        };
        let payload = build_payload(&assessment);
        assert_eq!(payload.schema_version, ESCALATION_SCHEMA_VERSION);
        assert_eq!(payload.label, RiskLabel::Dangerous);
        assert_eq!(payload.score, 95);
        assert_eq!(payload.facts, vec![fact]);
    }
}
