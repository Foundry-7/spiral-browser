//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Per-session approval budget (M2-28 mitigation): a cap on how
//! many Asks one prompt bucket may present before further Asks
//! deny fail-closed. The bucket key is composed by the gate
//! (grant session, prompt origin, provenance tier); this type
//! only counts. A flood of approval-baiting Asks therefore
//! burns its own bucket and then meets denials instead of more
//! prompts, at the measured price recorded in the research
//! doc: prompts denied by exhaustion are also legitimate asks
//! denied, so the cap trades utility for bombing resistance
//! once a session is flooded past the cap.

use std::collections::HashMap;
use std::sync::Mutex;

/// Counting cap over approval Asks, keyed by bucket string.
#[derive(Debug)]
pub struct AskBudget {
    cap: usize,
    counts: Mutex<HashMap<String, usize>>,
}

impl AskBudget {
    /// A budget allowing at most `cap` Asks per bucket. A cap
    /// of zero denies every Ask (fail-closed).
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            counts: Mutex::new(HashMap::new()),
        }
    }

    /// The per-bucket cap.
    #[must_use]
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Consume one Ask from `bucket`; `false` when the bucket
    /// has already spent its cap (the caller denies).
    pub fn try_consume(&self, bucket: &str) -> bool {
        let mut counts = self.counts.lock().expect("ask budget mutex poisoned");
        let used = counts.entry(bucket.to_string()).or_insert(0);
        if *used >= self.cap {
            return false;
        }
        *used += 1;
        true
    }

    /// Asks consumed from `bucket` so far.
    #[must_use]
    pub fn used(&self, bucket: &str) -> usize {
        self.counts
            .lock()
            .expect("ask budget mutex poisoned")
            .get(bucket)
            .copied()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_allows_up_to_the_cap_per_bucket() {
        let budget = AskBudget::new(2);
        assert!(budget.try_consume("flood"));
        assert!(budget.try_consume("flood"));
        assert!(!budget.try_consume("flood"), "third ask exceeds the cap");
        assert_eq!(budget.used("flood"), 2);
        // Other buckets are untouched by one bucket's flood.
        assert!(budget.try_consume("other"));
        assert_eq!(budget.cap(), 2);
    }

    #[test]
    fn zero_cap_denies_fail_closed() {
        let budget = AskBudget::new(0);
        assert!(!budget.try_consume("anything"));
        assert_eq!(budget.used("anything"), 0);
    }
}
