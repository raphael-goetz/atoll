use atoll_observe::{Counter, Gauge, MetricError, Registry};

use super::{Ledger, SeatError};
use atoll_types::Timestamp;

/// Per-authority gauges and fixed-cardinality counters. No roster or IDs.
#[derive(Clone)]
pub struct SeatMetrics {
    held: Gauge,
    age: Gauge,
    failures: Vec<(SeatError, Counter)>,
    reconciliations: Counter,
}

impl SeatMetrics {
    /// Install in the host's protected metrics registry.
    pub fn new(registry: &mut Registry) -> Result<Self, MetricError> {
        use SeatError::*;
        let reasons = [
            (Full, "atoll_reservation_failures_full_total"),
            (GlobalFull, "atoll_reservation_failures_global_full_total"),
            (Unavailable, "atoll_reservation_failures_unavailable_total"),
            (Conflict, "atoll_reservation_failures_conflict_total"),
            (Uncertain, "atoll_reservation_failures_uncertain_total"),
            (Ineligible, "atoll_reservation_failures_ineligible_total"),
            (Stale, "atoll_reservation_failures_stale_total"),
            (Expired, "atoll_reservation_failures_expired_total"),
            (Party, "atoll_reservation_failures_party_total"),
            (Replay, "atoll_reservation_failures_replay_total"),
            (
                RequestExpired,
                "atoll_reservation_failures_request_expired_total",
            ),
        ];
        let metrics = Self {
            held: registry.gauge("atoll_reservation_held_seats")?,
            age: registry.gauge("atoll_reservation_oldest_age_seconds")?,
            failures: reasons
                .into_iter()
                .map(|(r, name)| Ok((r, registry.counter(name)?)))
                .collect::<Result<_, MetricError>>()?,
            reconciliations: registry.counter("atoll_reservation_reconciliations_total")?,
        };
        metrics.held.set(0.0);
        metrics.age.set(0.0);
        Ok(metrics)
    }

    /// Refresh levels, including idle expiry.
    pub fn refresh(&self, ledger: &Ledger, now: Timestamp) {
        let (held, age) = ledger.levels(now);
        self.held.set(f64::from(held));
        self.age.set(age);
    }

    /// Record one refused operation.
    pub fn failed(&self, reason: SeatError) {
        if let Some((_, counter)) = self.failures.iter().find(|(r, _)| *r == reason) {
            counter.increment(1);
        }
    }

    /// Record a successful reconciliation by ID.
    pub fn reconciled(&self) {
        self.reconciliations.increment(1);
    }
}
