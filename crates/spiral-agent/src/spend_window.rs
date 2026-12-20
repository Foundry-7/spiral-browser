//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Spend-window math (M2-23, M2-18 follow-on slice 9): rolling
//! per-grant budgets derived from provider usage counters, with
//! the egress ledger as the audit source.
//!
//! How the pieces fit:
//!
//! - Pricing ([`price_usage`], [`price_projected`]) converts
//!   token counters to integer micro-USD at catalogue rates
//!   (`crate::models_dev::ModelCost`). Missing rates for
//!   non-zero token classes are typed errors, never zero
//!   pricing; malformed counter subsets (cache shares exceeding
//!   the input total) fail closed the same way. Base rates
//!   only: models publishing tiered pricing
//!   (`has_tiered_pricing`) are priced at base rates here, so
//!   their derived spend is a floor estimate — budgets for such
//!   models must be set with that headroom in mind, and the
//!   flag stays visible on [`ModelCost`] for callers that care.
//! - [`SpendTracker::check`] is the pre-flight gate: rolling
//!   sum over the half-open window `(now - window_secs, now]`
//!   plus the projected amount must fit the grant's budget.
//!   Refusal is [`SpendError::WindowExceeded`] with every
//!   number attached — agent-visible, typed, and never a
//!   silent truncation of the request (checking mutates
//!   nothing).
//! - [`SpendTracker::record`] is accounting, not gating:
//!   actuals mined from provider counters are always recorded,
//!   even when they overshoot the projection that admitted
//!   them. With a ledger attached the spend entry is durable
//!   before the in-memory event exists (write-ahead, like
//!   `crate::provider`); a ledger failure refuses the record.
//! - [`SpendTracker::from_ledger`] rebuilds the event history
//!   from verified ledger spend entries alone, so a restart
//!   cannot launder spent budget. Malformed spend entries —
//!   wrong kind carrying amounts, `"spend"` kind without them
//!   — are typed errors, never skipped.
//!
//! Projection is deliberately conservative: estimated input at
//! the base input rate with no cache discount assumed, plus a
//! caller-chosen output reserve. Cache savings are *not*
//! projected because no hit rate has been measured in this
//! slice; claiming them would invent a number (AGENTS.md §6).
//! Actuals, priced with cache shares, correct the window after
//! each response.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use thiserror::Error;

use crate::contracts::Usage;
use crate::ledger::{EgressLedger, LedgerError};
use crate::models_dev::ModelCost;
use crate::token_estimates::TokenEstimate;

/// One grant's rolling budget: at most `budget_microusd`
/// (integer micro-USD, derived from token counters at
/// catalogue rates) over any trailing `window_secs` seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpendWindow {
    pub window_secs: u64,
    pub budget_microusd: u64,
}

impl SpendWindow {
    /// A validated window. A zero-length window is refused (it
    /// would make the rolling sum meaningless); a zero budget
    /// is allowed and denies every positive projection.
    pub fn new(window_secs: u64, budget_microusd: u64) -> Result<Self, SpendError> {
        if window_secs == 0 {
            return Err(SpendError::InvalidWindow { window_secs });
        }
        Ok(Self {
            window_secs,
            budget_microusd,
        })
    }
}

/// Spend failures. Window refusal carries the full arithmetic
/// so the agent (and the operator) can see exactly what
/// bound it hit.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SpendError {
    #[error("invalid spend window length {window_secs}s: must be positive")]
    InvalidWindow { window_secs: u64 },
    #[error("spend window exceeded for grant {grant_id:?}: spent {spent_microusd} + projected {projected_microusd} exceeds budget {budget_microusd} microusd over {window_secs}s at {now}")]
    WindowExceeded {
        grant_id: String,
        window_secs: u64,
        budget_microusd: u64,
        spent_microusd: u64,
        projected_microusd: u64,
        now: u64,
    },
    #[error("no spend window registered for grant {grant_id:?}")]
    UnregisteredGrant { grant_id: String },
    #[error("missing pricing rate for {field} (non-zero tokens cannot be priced at zero)")]
    MissingRate { field: &'static str },
    #[error("invalid pricing rate for {field}: {reason}")]
    InvalidRate { field: &'static str, reason: String },
    #[error("invalid usage counters: {reason}")]
    InvalidUsage { reason: String },
    #[error("pricing overflow: {reason}")]
    Overflow { reason: String },
    #[error("malformed spend ledger entry at seq {seq}: {reason}")]
    MalformedLedger { seq: u64, reason: String },
    #[error("ledger error: {0}")]
    Ledger(#[from] LedgerError),
}

/// One recorded spend event, mirrored in the ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendEvent {
    pub grant_id: String,
    pub at: u64,
    pub spend_microusd: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// A grant's window state at one instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendSnapshot {
    pub grant_id: String,
    pub window_secs: u64,
    pub budget_microusd: u64,
    pub spent_microusd: u64,
    pub spent_input_tokens: u64,
    pub spent_output_tokens: u64,
    pub events_in_window: usize,
    pub now: u64,
}

fn microusd_for_tokens(
    tokens: u64,
    rate: &Option<f64>,
    field: &'static str,
) -> Result<u64, SpendError> {
    if tokens == 0 {
        return Ok(0);
    }
    let rate = rate.ok_or(SpendError::MissingRate { field })?;
    microusd_for_rate(tokens, rate, field)
}

fn microusd_for_rate(
    tokens: u64,
    rate_per_million: f64,
    field: &'static str,
) -> Result<u64, SpendError> {
    if tokens == 0 {
        return Ok(0);
    }
    if !rate_per_million.is_finite() || rate_per_million < 0.0 {
        return Err(SpendError::InvalidRate {
            field,
            reason: format!("rate {rate_per_million} is not finite and non-negative"),
        });
    }
    // Micro-USD = tokens * (USD per million tokens): the two
    // 10^6 factors cancel. Half-up rounding at the micro grain.
    let micro = (tokens as f64) * rate_per_million;
    if !micro.is_finite() {
        return Err(SpendError::Overflow {
            reason: format!("{field} pricing is not finite"),
        });
    }
    let rounded = micro.round();
    if rounded > u64::MAX as f64 {
        return Err(SpendError::Overflow {
            reason: format!("{field} pricing exceeds u64 micro-USD"),
        });
    }
    Ok(rounded as u64)
}

fn checked_total(parts: [u64; 4], field: &'static str) -> Result<u64, SpendError> {
    let mut total = 0u64;
    for part in parts {
        total = total
            .checked_add(part)
            .ok_or_else(|| SpendError::Overflow {
                reason: format!("{field} pricing sum exceeds u64 micro-USD"),
            })?;
    }
    Ok(total)
}

/// Price one provider [`Usage`] report at catalogue rates,
/// cache shares at their own rates. Token counts above 2^53
/// lose integer precision in the rate multiplication; real
/// provider counters sit orders of magnitude below that.
pub fn price_usage(usage: &Usage, cost: &ModelCost) -> Result<u64, SpendError> {
    let uncached = usage
        .uncached_input_tokens()
        .ok_or_else(|| SpendError::InvalidUsage {
            reason: format!(
                "cache subsets (read {}, write {}) exceed input total {}",
                usage.cache_read_tokens, usage.cache_write_tokens, usage.input_tokens
            ),
        })?;
    checked_total(
        [
            microusd_for_rate(uncached, cost.input_per_million, "input")?,
            microusd_for_tokens(
                usage.cache_read_tokens,
                &cost.cache_read_per_million,
                "cache_read",
            )?,
            microusd_for_tokens(
                usage.cache_write_tokens,
                &cost.cache_write_per_million,
                "cache_write",
            )?,
            microusd_for_rate(usage.output_tokens, cost.output_per_million, "output")?,
        ],
        "usage",
    )
}

/// Price a projection at base rates: input tokens (estimated
/// or reserved) plus an output reserve, no cache discount
/// assumed.
pub fn price_projected(
    input_tokens: u64,
    output_tokens: u64,
    cost: &ModelCost,
) -> Result<u64, SpendError> {
    checked_total(
        [
            microusd_for_rate(input_tokens, cost.input_per_million, "input")?,
            microusd_for_rate(output_tokens, cost.output_per_million, "output")?,
            0,
            0,
        ],
        "projected",
    )
}

/// Project one request's cost from its input estimate plus a
/// caller-chosen output-token reserve (typically the
/// request's `max_tokens`, or zero when the caller accepts the
/// under-projection — actuals correct the window afterwards).
pub fn project_request_microusd(
    estimated_input: &TokenEstimate,
    output_reserve_tokens: u64,
    cost: &ModelCost,
) -> Result<u64, SpendError> {
    price_projected(estimated_input.tokens, output_reserve_tokens, cost)
}

/// Rolling per-grant spend windows over recorded events.
/// Interior-mutable like `crate::ask_budget`: check and record
/// through `&self`.
#[derive(Debug)]
pub struct SpendTracker {
    windows: HashMap<String, SpendWindow>,
    events: Mutex<Vec<SpendEvent>>,
    ledger: Option<Arc<EgressLedger>>,
}

impl SpendTracker {
    /// A tracker over `(grant_id, window)` registrations. A
    /// repeated grant id replaces the earlier registration.
    #[must_use]
    pub fn new(windows: Vec<(String, SpendWindow)>) -> Self {
        Self {
            windows: windows.into_iter().collect(),
            events: Mutex::new(Vec::new()),
            ledger: None,
        }
    }

    /// Attach the audit ledger: records become write-ahead
    /// ledger entries first, and [`Self::from_ledger`] can
    /// rebuild the history from them.
    #[must_use]
    pub fn with_ledger(mut self, ledger: Arc<EgressLedger>) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// Rebuild from a ledger's verified spend entries. The
    /// chain is verified before any amount is trusted;
    /// malformed spend-shaped entries fail the rebuild.
    pub fn from_ledger(
        ledger: Arc<EgressLedger>,
        windows: Vec<(String, SpendWindow)>,
    ) -> Result<Self, SpendError> {
        ledger.verify()?;
        let entries = ledger.entries()?;
        let mut events = Vec::new();
        for entry in &entries {
            let carries_amounts = entry.spend_microusd.is_some()
                || entry.spend_input_tokens.is_some()
                || entry.spend_output_tokens.is_some();
            if entry.kind == "spend" {
                let (Some(microusd), Some(input), Some(output)) = (
                    entry.spend_microusd,
                    entry.spend_input_tokens,
                    entry.spend_output_tokens,
                ) else {
                    return Err(SpendError::MalformedLedger {
                        seq: entry.seq,
                        reason: "spend entry missing amount or token fields".to_string(),
                    });
                };
                if entry.subject.is_empty() {
                    return Err(SpendError::MalformedLedger {
                        seq: entry.seq,
                        reason: "spend entry has an empty grant subject".to_string(),
                    });
                }
                events.push(SpendEvent {
                    grant_id: entry.subject.clone(),
                    at: entry.timestamp,
                    spend_microusd: microusd,
                    input_tokens: input,
                    output_tokens: output,
                });
            } else if carries_amounts {
                return Err(SpendError::MalformedLedger {
                    seq: entry.seq,
                    reason: format!("non-spend entry {:?} carries spend fields", entry.kind),
                });
            }
        }
        Ok(Self {
            windows: windows.into_iter().collect(),
            events: Mutex::new(events),
            ledger: Some(ledger),
        })
    }

    fn window(&self, grant_id: &str) -> Result<SpendWindow, SpendError> {
        self.windows
            .get(grant_id)
            .copied()
            .ok_or_else(|| SpendError::UnregisteredGrant {
                grant_id: grant_id.to_string(),
            })
    }

    fn snapshot_at(&self, grant_id: &str, window: SpendWindow, now: u64) -> SpendSnapshot {
        let events = self.events.lock().expect("spend tracker mutex poisoned");
        let mut snapshot = SpendSnapshot {
            grant_id: grant_id.to_string(),
            window_secs: window.window_secs,
            budget_microusd: window.budget_microusd,
            spent_microusd: 0,
            spent_input_tokens: 0,
            spent_output_tokens: 0,
            events_in_window: 0,
            now,
        };
        for event in events.iter().filter(|event| {
            event.grant_id == grant_id && in_window(event.at, now, window.window_secs)
        }) {
            snapshot.spent_microusd = snapshot.spent_microusd.saturating_add(event.spend_microusd);
            snapshot.spent_input_tokens = snapshot
                .spent_input_tokens
                .saturating_add(event.input_tokens);
            snapshot.spent_output_tokens = snapshot
                .spent_output_tokens
                .saturating_add(event.output_tokens);
            snapshot.events_in_window += 1;
        }
        snapshot
    }

    /// The grant's window snapshot at `now` (no mutation).
    pub fn snapshot(&self, grant_id: &str, now: u64) -> Result<SpendSnapshot, SpendError> {
        let window = self.window(grant_id)?;
        Ok(self.snapshot_at(grant_id, window, now))
    }

    /// Micro-USD spent inside the grant's rolling window.
    pub fn spent_in_window(&self, grant_id: &str, now: u64) -> Result<u64, SpendError> {
        Ok(self.snapshot(grant_id, now)?.spent_microusd)
    }

    /// Pre-flight gate: admit a projected amount only when the
    /// rolling sum plus the projection fits the budget.
    /// Returns the current snapshot on admission; refusal
    /// carries the full arithmetic and mutates nothing.
    pub fn check(
        &self,
        grant_id: &str,
        now: u64,
        projected_microusd: u64,
    ) -> Result<SpendSnapshot, SpendError> {
        let window = self.window(grant_id)?;
        let snapshot = self.snapshot_at(grant_id, window, now);
        let admitted = snapshot
            .spent_microusd
            .checked_add(projected_microusd)
            .is_some_and(|total| total <= window.budget_microusd);
        if admitted {
            Ok(snapshot)
        } else {
            Err(SpendError::WindowExceeded {
                grant_id: grant_id.to_string(),
                window_secs: window.window_secs,
                budget_microusd: window.budget_microusd,
                spent_microusd: snapshot.spent_microusd,
                projected_microusd,
                now,
            })
        }
    }

    /// Record actual spend for one completed call. Always
    /// records (see the module docs); with a ledger attached
    /// the entry is durable first, and a ledger failure
    /// refuses the record without an in-memory event.
    pub fn record(
        &self,
        grant_id: &str,
        usage: &Usage,
        spend_microusd: u64,
        now: u64,
    ) -> Result<SpendSnapshot, SpendError> {
        let window = self.window(grant_id)?;
        if let Some(ledger) = &self.ledger {
            ledger.append_spend_at(
                grant_id,
                spend_microusd,
                usage.input_tokens,
                usage.output_tokens,
                now,
            )?;
        }
        self.events
            .lock()
            .expect("spend tracker mutex poisoned")
            .push(SpendEvent {
                grant_id: grant_id.to_string(),
                at: now,
                spend_microusd,
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
            });
        Ok(self.snapshot_at(grant_id, window, now))
    }
}

/// Half-open rolling membership: `(now - window_secs, now]`.
/// An event exactly `window_secs` old has aged out; an event
/// stamped at `now` counts; future-stamped events (clock skew)
/// do not count yet.
fn in_window(at: u64, now: u64, window_secs: u64) -> bool {
    at <= now && at > now.saturating_sub(window_secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::EgressLedger;

    fn cost() -> ModelCost {
        ModelCost {
            input_per_million: 3.0,
            output_per_million: 15.0,
            cache_read_per_million: Some(0.30),
            cache_write_per_million: Some(3.75),
            input_audio_per_million: None,
            output_audio_per_million: None,
            reasoning_per_million: None,
            has_tiered_pricing: false,
        }
    }

    fn fitted_cost() -> ModelCost {
        ModelCost {
            input_per_million: 3.0,
            output_per_million: 15.0,
            cache_read_per_million: Some(1.0),
            cache_write_per_million: Some(10.0),
            input_audio_per_million: None,
            output_audio_per_million: None,
            reasoning_per_million: None,
            has_tiered_pricing: false,
        }
    }

    fn usage(input: u64, output: u64, read: u64, write: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: read,
            cache_write_tokens: write,
        }
    }

    fn temp_ledger(name: &str) -> (std::path::PathBuf, Arc<EgressLedger>) {
        let dir =
            std::env::temp_dir().join(format!("spiral-spend-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("ledger.jsonl");
        let ledger = Arc::new(EgressLedger::open(&path).expect("open ledger"));
        (path, ledger)
    }

    #[test]
    fn pricing_multiplies_rates_and_rounds_half_up() {
        // 1000 in * 3.0 = 3000; 200 out * 15.0 = 3000.
        assert_eq!(
            price_usage(&usage(1000, 200, 0, 0), &cost()).expect("price"),
            6000
        );
        // Cache-aware: 500 uncached * 3.0 = 1500; 400 read * 1.0
        // = 400; 100 write * 10.0 = 1000; 200 out * 15.0 = 3000.
        assert_eq!(
            price_usage(&usage(1000, 200, 400, 100), &fitted_cost()).expect("price"),
            5900
        );
        // One token at 0.5 micro-USD rounds half-up to 1.
        let mut half = cost();
        half.input_per_million = 0.5;
        half.output_per_million = 0.0;
        assert_eq!(price_usage(&usage(1, 0, 0, 0), &half).expect("price"), 1);
        // Projection: 1000 estimated in + 100 reserve out.
        assert_eq!(price_projected(1000, 100, &cost()).expect("project"), 4500);
        let estimate = TokenEstimate {
            tokens: 1000,
            basis: crate::token_estimates::EstimateBasis::CharsPerFour,
        };
        assert_eq!(
            project_request_microusd(&estimate, 100, &cost()).expect("project"),
            4500
        );
    }

    #[test]
    fn pricing_fails_closed_on_missing_rates_and_bad_subsets() {
        let mut no_cache_rates = cost();
        no_cache_rates.cache_read_per_million = None;
        no_cache_rates.cache_write_per_million = None;
        // Zero cached tokens need no cache rate.
        assert!(price_usage(&usage(10, 0, 0, 0), &no_cache_rates).is_ok());
        let err = price_usage(&usage(100, 0, 40, 0), &no_cache_rates)
            .expect_err("cached tokens without a rate must refuse");
        assert!(
            matches!(
                err,
                SpendError::MissingRate {
                    field: "cache_read"
                }
            ),
            "{err:?}"
        );
        let err = price_usage(&usage(100, 0, 0, 5), &no_cache_rates)
            .expect_err("cache writes without a rate must refuse");
        assert!(
            matches!(
                err,
                SpendError::MissingRate {
                    field: "cache_write"
                }
            ),
            "{err:?}"
        );
        // Subsets exceeding the total are malformed counters.
        let err = price_usage(&usage(10, 0, 11, 0), &cost()).expect_err("bad subsets");
        assert!(matches!(err, SpendError::InvalidUsage { .. }), "{err:?}");
        // Negative/NaN rates are refused, never clamped.
        let mut negative = cost();
        negative.input_per_million = -1.0;
        let err = price_usage(&usage(10, 0, 0, 0), &negative).expect_err("negative rate");
        assert!(
            matches!(err, SpendError::InvalidRate { field: "input", .. }),
            "{err:?}"
        );
    }

    #[test]
    fn window_validation_and_unregistered_grants_fail_closed() {
        let err = SpendWindow::new(0, 1000).expect_err("zero window");
        assert!(matches!(err, SpendError::InvalidWindow { window_secs: 0 }));
        // Zero budget is a legitimate deny-all configuration.
        assert!(SpendWindow::new(60, 0).is_ok());
        let tracker = SpendTracker::new(vec![(
            "known".to_string(),
            SpendWindow::new(60, 100).expect("window"),
        )]);
        let err = tracker
            .check("unknown", 100, 1)
            .expect_err("unregistered grant");
        assert!(
            matches!(err, SpendError::UnregisteredGrant { .. }),
            "{err:?}"
        );
        let err = tracker
            .record("unknown", &usage(1, 1, 0, 0), 1, 100)
            .expect_err("unregistered record");
        assert!(
            matches!(err, SpendError::UnregisteredGrant { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn rolling_window_half_open_boundaries() {
        let tracker = SpendTracker::new(vec![(
            "g".to_string(),
            SpendWindow::new(100, 1000).expect("window"),
        )]);
        tracker
            .record("g", &usage(600, 0, 0, 0), 600, 50)
            .expect("record");
        // At t=149 the window is (49, 149]: the t=50 event counts.
        let err = tracker
            .check("g", 149, 500)
            .expect_err("600 + 500 exceeds 1000 inside the window");
        assert!(
            matches!(
                &err,
                SpendError::WindowExceeded {
                    spent_microusd: 600,
                    projected_microusd: 500,
                    budget_microusd: 1000,
                    ..
                }
            ),
            "{err:?}"
        );
        // At t=150 the window is (50, 150]: the event aged out.
        let admitted = tracker.check("g", 150, 500).expect("aged out");
        assert_eq!(admitted.spent_microusd, 0);
        // An event stamped exactly at `now` counts.
        tracker
            .record("g", &usage(900, 0, 0, 0), 900, 150)
            .expect("record");
        assert_eq!(tracker.spent_in_window("g", 150).expect("spent"), 900);
        // Future-stamped events do not count yet.
        tracker
            .record("g", &usage(900, 0, 0, 0), 900, 999)
            .expect("record");
        assert_eq!(tracker.spent_in_window("g", 150).expect("spent"), 900);
        assert_eq!(tracker.spent_in_window("g", 999).expect("spent"), 900);
        // Grants are isolated.
        let other = SpendTracker::new(vec![
            (
                "g".to_string(),
                SpendWindow::new(100, 1000).expect("window"),
            ),
            (
                "h".to_string(),
                SpendWindow::new(100, 1000).expect("window"),
            ),
        ]);
        other
            .record("g", &usage(10, 0, 0, 0), 10, 10)
            .expect("record");
        assert_eq!(other.spent_in_window("h", 10).expect("spent"), 0);
    }

    #[test]
    fn check_refusal_is_typed_and_records_nothing() {
        let tracker = SpendTracker::new(vec![(
            "g".to_string(),
            SpendWindow::new(60, 100).expect("window"),
        )]);
        tracker
            .record("g", &usage(3, 4, 0, 0), 90, 100)
            .expect("record");
        let err = tracker.check("g", 110, 20).expect_err("refused");
        assert!(
            matches!(
                &err,
                SpendError::WindowExceeded { grant_id, window_secs: 60, now: 110, .. } if grant_id == "g"
            ),
            "{err:?}"
        );
        // The refusal path mutated nothing.
        let snapshot = tracker.snapshot("g", 110).expect("snapshot");
        assert_eq!(snapshot.spent_microusd, 90);
        assert_eq!(snapshot.spent_input_tokens, 3);
        assert_eq!(snapshot.spent_output_tokens, 4);
        assert_eq!(snapshot.events_in_window, 1);
        // Exactly-at-budget admission passes.
        assert!(tracker.check("g", 110, 10).is_ok());
        // Overshot actuals (recorded after admission at a lower
        // projection) fail the next check even at zero projection.
        tracker
            .record("g", &usage(1, 1, 0, 0), 50, 111)
            .expect("record");
        assert!(tracker.check("g", 112, 0).is_err());
    }

    #[test]
    fn ledger_is_the_audit_source_across_restarts() {
        let (path, ledger) = temp_ledger("rebuild");
        let windows = vec![(
            "grant-7".to_string(),
            SpendWindow::new(3600, 10_000).expect("window"),
        )];
        let live = SpendTracker::new(windows.clone()).with_ledger(ledger.clone());
        live.record("grant-7", &usage(3000, 200, 0, 0), 12_500 - 2500, 1000)
            .expect("record 1");
        live.record("grant-7", &usage(100, 10, 0, 0), 500, 2000)
            .expect("record 2");
        // A non-spend entry interleaves harmlessly.
        ledger
            .append_at(
                "provider_response",
                "api.example.com",
                b"ok",
                "complete",
                1500,
            )
            .expect("plain entry");
        let rebuilt = SpendTracker::from_ledger(ledger.clone(), windows).expect("rebuild");
        let snapshot = rebuilt.snapshot("grant-7", 2500).expect("snapshot");
        assert_eq!(snapshot.spent_microusd, 10_500);
        assert_eq!(snapshot.spent_input_tokens, 3100);
        assert_eq!(snapshot.events_in_window, 2);
        // The rebuilt tracker appends to the same chain.
        rebuilt
            .record("grant-7", &usage(1, 1, 0, 0), 1, 2600)
            .expect("record after rebuild");
        assert_eq!(ledger.verify().expect("verify chain"), 4);
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn malformed_spend_ledger_entries_fail_the_rebuild() {
        use spiral_crypto::Crypto;

        let (path, ledger) = temp_ledger("malformed");
        // A "spend" kind without amount fields, written through
        // the plain append path, is malformed on rebuild.
        ledger
            .append_at("spend", "grant-7", b"", "complete", 100)
            .expect("append");
        let err = SpendTracker::from_ledger(
            ledger.clone(),
            vec![(
                "grant-7".to_string(),
                SpendWindow::new(60, 100).expect("window"),
            )],
        )
        .expect_err("malformed spend entry");
        assert!(
            matches!(err, SpendError::MalformedLedger { seq: 0, .. }),
            "{err:?}"
        );
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));

        // Amounts on a non-spend kind are equally malformed.
        // The line is hand-built with a valid chain hash (the
        // spend-extended material) so only the kind/amount
        // mismatch remains for the rebuild to refuse.
        let (path, ledger) = temp_ledger("wrong-kind");
        drop(ledger);
        let genesis = Crypto.sha256_hex(b"spiral-ledger-genesis-v1");
        let digest = Crypto.sha256_hex(b"");
        let base = format!(
            "spiral-ledger-v1\n0\n{genesis}\n100\nprovider_response\ngrant-7\n{digest}\ncomplete"
        );
        let material = format!("{base}\nspend-v1\n500\n10\n1");
        let hash = Crypto.sha256_hex(material.as_bytes());
        let line = serde_json::json!({
            "seq": 0,
            "prev_hash": genesis,
            "timestamp": 100,
            "kind": "provider_response",
            "subject": "grant-7",
            "payload_sha256": digest,
            "outcome": "complete",
            "entry_hash": hash,
            "spend_microusd": 500,
            "spend_input_tokens": 10,
            "spend_output_tokens": 1,
        });
        std::fs::write(&path, format!("{line}\n")).expect("write fixture");
        let ledger = Arc::new(EgressLedger::open(&path).expect("chain verifies"));
        let err = SpendTracker::from_ledger(
            ledger,
            vec![(
                "grant-7".to_string(),
                SpendWindow::new(60, 100).expect("window"),
            )],
        )
        .expect_err("amounts on a non-spend kind");
        assert!(
            matches!(err, SpendError::MalformedLedger { seq: 0, .. }),
            "{err:?}"
        );
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));

        // Tamper leg: editing a recorded amount refuses the
        // rebuild at chain verification, before any amount is
        // trusted.
        let (path, ledger) = temp_ledger("tampered-rebuild");
        ledger
            .append_spend_at("g", 500, 10, 1, 100)
            .expect("append");
        drop(ledger);
        let raw = std::fs::read_to_string(&path).expect("read");
        std::fs::write(&path, raw.replacen("500", "501", 1)).expect("rewrite");
        let err = EgressLedger::open(&path).expect_err("tamper detected");
        assert!(matches!(err, LedgerError::Tampered { .. }), "{err:?}");
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }
}
