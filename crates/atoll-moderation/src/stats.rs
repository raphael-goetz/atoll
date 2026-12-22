//! Aggregate counts for the support dashboard: cases and appeals only.
//!
//! The summary carries numbers, never text, player references or staff
//! identities, so it can back an overview without the evidence duty.

use atoll_store::ReadTransaction;
use atoll_types::{ApiError, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    appeals::{self, Outcome},
    cases::{self, EventKind, Priority, Resolution, Status},
};

/// Case and appeal totals of one network.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SupportSummary {
    /// Cases waiting for a claim.
    pub open: u64,
    /// Cases claimed and not resolved.
    pub claimed: u64,
    /// Closed cases.
    pub resolved: u64,
    /// Unresolved cases at high priority.
    pub high_priority: u64,
    /// Age of the oldest unresolved case, in seconds.
    pub oldest_unresolved_seconds: u64,
    /// Median age of unresolved cases, in seconds.
    pub median_unresolved_seconds: u64,
    /// Median time from opening to the latest resolution, in seconds.
    pub median_resolution_seconds: u64,
    /// Cases closed without action.
    pub no_action: u64,
    /// Cases closed with a sanction.
    pub sanctioned: u64,
    /// Appeals without a decision.
    pub appeals_pending: u64,
    /// Age of the oldest pending appeal, in seconds.
    pub oldest_appeal_seconds: u64,
    /// Appeals that kept the sanction.
    pub appeals_upheld: u64,
    /// Appeals that shortened the sanction.
    pub appeals_reduced: u64,
    /// Appeals that lifted the sanction.
    pub appeals_lifted: u64,
}

fn age(now: Timestamp, then: Timestamp) -> u64 {
    now.duration_since(then).map_or(0, |d| d.as_secs())
}

fn median(mut values: Vec<u64>) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    values[(values.len() - 1) / 2]
}

/// Count every case and appeal of `network` as of `now`.
pub fn support(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
) -> Result<SupportSummary, ApiError> {
    let mut summary = SupportSummary::default();
    let mut unresolved = Vec::new();
    let mut resolution = Vec::new();
    cases::visit(tx, network, |case| {
        match case.status {
            Status::Open => summary.open += 1,
            Status::Claimed => summary.claimed += 1,
            Status::Resolved => summary.resolved += 1,
        }
        if case.status == Status::Resolved {
            let closing = case
                .timeline
                .iter()
                .rev()
                .find_map(|event| match &event.kind {
                    EventKind::Resolved { resolution, .. } => Some((event.at, *resolution)),
                    _ => None,
                });
            if let Some((at, outcome)) = closing {
                resolution.push(age(at, case.created_at));
                match outcome {
                    Resolution::NoAction => summary.no_action += 1,
                    Resolution::Sanctioned(_) => summary.sanctioned += 1,
                }
            }
        } else {
            unresolved.push(age(now, case.created_at));
            if case.priority == Priority::High {
                summary.high_priority += 1;
            }
        }
    })?;
    summary.oldest_unresolved_seconds = unresolved.iter().copied().max().unwrap_or(0);
    summary.median_unresolved_seconds = median(unresolved);
    summary.median_resolution_seconds = median(resolution);
    appeals::visit(tx, network, |appeal| match &appeal.verdict {
        None => {
            summary.appeals_pending += 1;
            summary.oldest_appeal_seconds =
                summary.oldest_appeal_seconds.max(age(now, appeal.filed_at));
        }
        Some(verdict) => match verdict.outcome {
            Outcome::Uphold => summary.appeals_upheld += 1,
            Outcome::Reduce { .. } => summary.appeals_reduced += 1,
            Outcome::Lift => summary.appeals_lifted += 1,
        },
    })?;
    Ok(summary)
}
