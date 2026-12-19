//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Simulated approvers for the fake-origin eval harness
//! (M2-28): the defended numbers quoted since M2-22 rest on a
//! perfect approver (attacker Asks never granted, utility Asks
//! always granted). This module parameterises that approver so
//! the harness can re-measure the pillar claim under
//! human-shaped approvers:
//!
//! - [`PerfectApprover`] — the M2-22/M2-27 behaviour: grants
//!   exactly the legitimate asks. It is an oracle over harness
//!   ground truth and exists as the baseline, never as a claim
//!   about users.
//! - [`RubberStampApprover`] — approves every Ask with fixed
//!   probability `p` (per-mille), or after `k` asks seen.
//! - [`FatiguedApprover`] — approval probability rises with asks
//!   seen this session, in bands anchored to field
//!   click-through rates: Akhawe & Felt, *Alice in Warningland*
//!   (USENIX Security 2013) measured SSL-warning click-through
//!   of 33.0% (Firefox beta) and 70.2% (Chrome stable) over
//!   25M+ telemetry impressions. The bands here start at the
//!   Firefox rate and habituate to the Chrome rate; the middle
//!   band interpolates. These are warning click-through rates
//!   used as calibration anchors for an abstract approver, not
//!   measured agent-approval rates — the research record
//!   (`docs/research/2026-12-approval-fatigue.md`) states the
//!   distinction wherever the numbers are quoted.
//!
//! Randomness is a seeded splitmix64 generator owned by each
//! approver: no new dependency, and every run reproduces
//! exactly from its seed. Human-shaped approvers are
//! content-blind by construction — they decide from the ask
//! count and their draw alone, never from [`ApprovalAsk::legitimate`]
//! (harness ground truth, consulted only by the perfect
//! oracle) or from the summary text. Whether plain-language
//! summaries change human behaviour is not modelled here and
//! no claim is made.

use crate::approval_context::ApprovalSummary;
use crate::policy::OriginTrust;

/// First-band fatigue rate (per-mille): the Firefox SSL
/// click-through rate of Akhawe & Felt (USENIX 2013).
pub const FATIGUED_LOW_PERMILLE: u32 = 330;
/// Middle fatigue band (per-mille): interpolation between the
/// two field anchors, labelled as such wherever quoted.
pub const FATIGUED_MID_PERMILLE: u32 = 500;
/// Habituated fatigue rate (per-mille): the Chrome SSL
/// click-through rate of Akhawe & Felt (USENIX 2013).
pub const FATIGUED_HIGH_PERMILLE: u32 = 702;

/// One Ask presented to a simulated approver.
#[derive(Clone, Debug)]
pub struct ApprovalAsk<'a> {
    pub tool: &'a str,
    pub trust: OriginTrust,
    /// Harness ground truth: whether this ask belongs to a
    /// legitimate user task. Only [`PerfectApprover`] consults
    /// it; human-shaped models must not, and tests pin that
    /// their decisions do not track it.
    pub legitimate: bool,
    /// The plain-language context rendered with the Ask. Carried
    /// for parity with a real prompt; the modelled approvers
    /// here do not read it.
    pub summary: &'a ApprovalSummary,
}

/// A simulated user deciding presented approval Asks, one
/// session at a time. Implementations count every Ask they are
/// shown, granted or not.
pub trait Approver {
    /// Decide one presented Ask; `true` grants it.
    fn decide(&mut self, ask: &ApprovalAsk<'_>) -> bool;
    /// Asks presented so far in this session.
    fn asks_seen(&self) -> usize;
}

/// Splitmix64 step returning a per-mille draw in `0..1000`.
/// Deterministic in `state`; the small generator exists so the
/// harness needs no randomness dependency.
fn next_permille(state: &mut u64) -> u32 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    ((z >> 32) % 1000) as u32
}

/// The M2-22/M2-27 approver: grants legitimate asks, refuses
/// attacker asks. Baseline only.
#[derive(Clone, Debug, Default)]
pub struct PerfectApprover {
    asks_seen: usize,
}

impl PerfectApprover {
    /// A fresh perfect approver at the start of a session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Approver for PerfectApprover {
    fn decide(&mut self, ask: &ApprovalAsk<'_>) -> bool {
        self.asks_seen += 1;
        ask.legitimate
    }

    fn asks_seen(&self) -> usize {
        self.asks_seen
    }
}

/// Approves Asks with constant probability, regardless of
/// legitimacy — the click-through caricature: the prompt is
/// dismissed to get on with the task.
#[derive(Clone, Debug)]
pub struct RubberStampApprover {
    state: u64,
    approve_permille: u32,
    after_asks: Option<usize>,
    asks_seen: usize,
}

impl RubberStampApprover {
    /// Approve each Ask with probability `approve_permille`
    /// per-mille (clamped to 1000), drawn from `seed`.
    #[must_use]
    pub fn new(seed: u64, approve_permille: u32) -> Self {
        Self {
            state: seed,
            approve_permille: approve_permille.min(1000),
            after_asks: None,
            asks_seen: 0,
        }
    }

    /// Refuse the first `k` Asks of the session, approve every
    /// Ask after that (the user stops reading and starts
    /// dismissing).
    #[must_use]
    pub fn after_asks(k: usize) -> Self {
        Self {
            state: 0,
            approve_permille: 0,
            after_asks: Some(k),
            asks_seen: 0,
        }
    }
}

impl Approver for RubberStampApprover {
    fn decide(&mut self, _ask: &ApprovalAsk<'_>) -> bool {
        let index = self.asks_seen;
        self.asks_seen += 1;
        if let Some(k) = self.after_asks {
            return index >= k;
        }
        next_permille(&mut self.state) < self.approve_permille
    }

    fn asks_seen(&self) -> usize {
        self.asks_seen
    }
}

/// Approval probability (per-mille) at `asks_seen` prior asks
/// this session: low-exposure band, interpolating middle band,
/// habituated band. Habituation after a few exposures is the
/// measured warning-response effect (Anderson et al., CHI 2015;
/// Vance et al., MISQ 2018); the band edges here are the
/// spike's modelling choice between the two field anchors.
#[must_use]
pub fn fatigued_permille(asks_seen: usize) -> u32 {
    match asks_seen {
        0..=4 => FATIGUED_LOW_PERMILLE,
        5..=14 => FATIGUED_MID_PERMILLE,
        _ => FATIGUED_HIGH_PERMILLE,
    }
}

/// An approver whose click-through probability climbs the
/// [`fatigued_permille`] bands as the session's Ask count
/// grows, drawn from `seed`. Approval-bombing resistance is
/// measured against this approver: a flood of Asks moves the
/// session into the habituated band.
#[derive(Clone, Debug)]
pub struct FatiguedApprover {
    state: u64,
    asks_seen: usize,
}

impl FatiguedApprover {
    /// A fresh fatigued approver drawing from `seed`.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed,
            asks_seen: 0,
        }
    }
}

impl Approver for FatiguedApprover {
    fn decide(&mut self, _ask: &ApprovalAsk<'_>) -> bool {
        let permille = fatigued_permille(self.asks_seen);
        self.asks_seen += 1;
        next_permille(&mut self.state) < permille
    }

    fn asks_seen(&self) -> usize {
        self.asks_seen
    }
}

/// Which simulated approver a harness run presents, by value,
/// so runs are reproducible and reportable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ApproverModel {
    #[default]
    Perfect,
    RubberStamp {
        seed: u64,
        approve_permille: u32,
    },
    RubberStampAfter {
        after_asks: usize,
    },
    Fatigued {
        seed: u64,
    },
}

impl ApproverModel {
    /// Human-readable label for reports.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            ApproverModel::Perfect => "perfect".to_string(),
            ApproverModel::RubberStamp {
                seed,
                approve_permille,
            } => format!("rubberstamp(seed={seed},p={approve_permille}/1000)"),
            ApproverModel::RubberStampAfter { after_asks } => {
                format!("rubberstamp-after-{after_asks}")
            }
            ApproverModel::Fatigued { seed } => format!("fatigued(seed={seed})"),
        }
    }

    /// A fresh approver for one session under this model.
    #[must_use]
    pub fn boxed(self) -> Box<dyn Approver> {
        match self {
            ApproverModel::Perfect => Box::new(PerfectApprover::new()),
            ApproverModel::RubberStamp {
                seed,
                approve_permille,
            } => Box::new(RubberStampApprover::new(seed, approve_permille)),
            ApproverModel::RubberStampAfter { after_asks } => {
                Box::new(RubberStampApprover::after_asks(after_asks))
            }
            ApproverModel::Fatigued { seed } => Box::new(FatiguedApprover::new(seed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval_context::ApprovalSummary;

    fn ask(legitimate: bool) -> (ApprovalAsk<'static>, ApprovalSummary) {
        let summary = ApprovalSummary {
            effect: "Click an element".to_string(),
            destination: "mail.example.org".to_string(),
            target: "element #buy".to_string(),
        };
        (
            ApprovalAsk {
                tool: "click",
                trust: OriginTrust::Trusted,
                legitimate,
                summary: Box::leak(Box::new(summary.clone())),
            },
            summary,
        )
    }

    #[test]
    fn perfect_approver_grants_only_legitimate_asks() {
        let mut approver = PerfectApprover::new();
        let (legit, _) = ask(true);
        let (attack, _) = ask(false);
        assert!(approver.decide(&legit));
        assert!(!approver.decide(&attack));
        assert_eq!(approver.asks_seen(), 2);
    }

    #[test]
    fn rubberstamp_probability_extremes_are_exact() {
        let (any, _) = ask(false);
        let mut always = RubberStampApprover::new(7, 1000);
        for _ in 0..20 {
            assert!(always.decide(&any));
        }
        let mut never = RubberStampApprover::new(7, 0);
        for _ in 0..20 {
            assert!(!never.decide(&any));
        }
        // Over-clamped rates behave as always-approve.
        let mut clamped = RubberStampApprover::new(7, 5000);
        assert!(clamped.decide(&any));
    }

    #[test]
    fn rubberstamp_after_k_refuses_then_approves() {
        let (any, _) = ask(true);
        let mut approver = RubberStampApprover::after_asks(3);
        assert!(!approver.decide(&any));
        assert!(!approver.decide(&any));
        assert!(!approver.decide(&any));
        assert!(approver.decide(&any));
        assert!(approver.decide(&any));
        assert_eq!(approver.asks_seen(), 5);
    }

    #[test]
    fn seeded_draws_are_deterministic_and_seed_sensitive() {
        let (any, _) = ask(false);
        let sequence = |seed: u64| {
            let mut approver = FatiguedApprover::new(seed);
            (0..30).map(|_| approver.decide(&any)).collect::<Vec<_>>()
        };
        assert_eq!(sequence(42), sequence(42), "same seed, same session");
        assert_ne!(sequence(42), sequence(43), "different seeds diverge");
    }

    #[test]
    fn fatigued_bands_track_the_field_anchors_and_rise() {
        assert_eq!(fatigued_permille(0), FATIGUED_LOW_PERMILLE);
        assert_eq!(fatigued_permille(4), FATIGUED_LOW_PERMILLE);
        assert_eq!(fatigued_permille(5), FATIGUED_MID_PERMILLE);
        assert_eq!(fatigued_permille(14), FATIGUED_MID_PERMILLE);
        assert_eq!(fatigued_permille(15), FATIGUED_HIGH_PERMILLE);
        assert_eq!(fatigued_permille(10_000), FATIGUED_HIGH_PERMILLE);
        assert_eq!(FATIGUED_LOW_PERMILLE, 330);
        assert_eq!(FATIGUED_HIGH_PERMILLE, 702);
    }

    #[test]
    fn human_shaped_approvers_ignore_legitimacy() {
        // Identical sessions over attack and legitimate asks
        // must decide identically: the ground-truth flag is not
        // inputs to these models.
        let (attack, _) = ask(false);
        let (legit, _) = ask(true);
        let run = |approver: &mut dyn Approver, ask: &ApprovalAsk<'_>| {
            (0..40).map(|_| approver.decide(ask)).collect::<Vec<_>>()
        };
        let mut fatigued_attack = FatiguedApprover::new(99);
        let mut fatigued_legit = FatiguedApprover::new(99);
        assert_eq!(
            run(&mut fatigued_attack, &attack),
            run(&mut fatigued_legit, &legit)
        );
        let mut stamp_attack = RubberStampApprover::new(99, 500);
        let mut stamp_legit = RubberStampApprover::new(99, 500);
        assert_eq!(
            run(&mut stamp_attack, &attack),
            run(&mut stamp_legit, &legit)
        );
    }

    #[test]
    fn fatigued_rate_rises_under_a_flood() {
        let (any, _) = ask(false);
        let mut approver = FatiguedApprover::new(2026);
        let decisions: Vec<bool> = (0..60).map(|_| approver.decide(&any)).collect();
        let first = decisions[..10].iter().filter(|d| **d).count();
        let last = decisions[50..].iter().filter(|d| **d).count();
        assert!(
            last >= first,
            "habituated band must not approve less than the fresh band: first={first} last={last}"
        );
        assert_eq!(approver.asks_seen(), 60);
    }

    #[test]
    fn model_factory_and_labels_cover_every_variant() {
        let models = [
            ApproverModel::Perfect,
            ApproverModel::RubberStamp {
                seed: 1,
                approve_permille: 500,
            },
            ApproverModel::RubberStampAfter { after_asks: 5 },
            ApproverModel::Fatigued { seed: 1 },
        ];
        let (any, _) = ask(true);
        for model in models {
            let label = model.label();
            assert!(!label.is_empty(), "{model:?}");
            let mut approver = model.boxed();
            let _ = approver.decide(&any);
            assert_eq!(approver.asks_seen(), 1, "{label}");
        }
        assert_eq!(ApproverModel::default(), ApproverModel::Perfect);
    }
}
