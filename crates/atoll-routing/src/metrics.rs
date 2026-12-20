use atoll_observe::{Counter, MetricError, Registry};

use crate::{CompiledPolicy, Decision, Outcome, Rejection, Replica, RouteRequest};

/// Fixed-cardinality counters. Hosts, grants, rule names and player facts
/// never become metric labels or trace fields.
pub struct RoutingMetrics {
    decisions: Counter,
    no_destination: Counter,
    rejections: Vec<(Rejection, Counter)>,
}

impl RoutingMetrics {
    /// Install a fixed set of reason counters in the proxy's registry.
    pub fn new(registry: &mut Registry) -> Result<Self, MetricError> {
        use Rejection::*;
        let reasons = [
            (NoRule, "atoll_routing_rejected_no_rule_total"),
            (Denied, "atoll_routing_rejected_denied_total"),
            (Group, "atoll_routing_rejected_group_total"),
            (Instance, "atoll_routing_rejected_instance_total"),
            (Excluded, "atoll_routing_rejected_excluded_total"),
            (Kind, "atoll_routing_rejected_kind_total"),
            (Expired, "atoll_routing_rejected_expired_total"),
            (Draining, "atoll_routing_rejected_draining_total"),
            (Failed, "atoll_routing_rejected_failed_total"),
            (Blocked, "atoll_routing_rejected_blocked_total"),
            (Offline, "atoll_routing_rejected_offline_total"),
            (Unready, "atoll_routing_rejected_unready_total"),
            (Protocol, "atoll_routing_rejected_protocol_total"),
            (Release, "atoll_routing_rejected_release_total"),
            (Phase, "atoll_routing_rejected_phase_total"),
            (
                UnknownOccupancy,
                "atoll_routing_rejected_unknown_occupancy_total",
            ),
            (Full, "atoll_routing_rejected_full_total"),
        ];
        Ok(Self {
            decisions: registry.counter("atoll_routing_decisions_total")?,
            no_destination: registry.counter("atoll_routing_no_destination_total")?,
            rejections: reasons
                .into_iter()
                .map(|(r, name)| Ok((r, registry.counter(name)?)))
                .collect::<Result<_, MetricError>>()?,
        })
    }

    fn record(&self, request: &RouteRequest, decision: &Decision) {
        self.decisions.increment(1);
        if decision.outcome == Outcome::NoDestination {
            self.no_destination.increment(1);
        }
        for (reason, counter) in &self.rejections {
            let count = decision
                .rejected
                .iter()
                .filter(|r| r.reason == *reason)
                .count();
            if count > 0 {
                counter.increment(count as u64);
            }
        }
        tracing::debug!(revision = decision.revision, purpose = ?request.purpose,
            outcome = ?decision.outcome, matched = decision.matched_rule.is_some(),
            rejected = decision.rejected.len(), fallbacks = decision.fallback_order.len(),
            available = decision.capacity.and_then(|c| c.available),
            "Evaluated route");
    }
}

impl CompiledPolicy {
    /// Evaluate a live attempt and record only aggregate, non-identifying data.
    pub fn route(
        &self,
        request: &RouteRequest,
        replicas: &[Replica],
        now: u64,
        metrics: &RoutingMetrics,
    ) -> Decision {
        let decision = self.evaluate(request, replicas, now);
        metrics.record(request, &decision);
        decision
    }
}
