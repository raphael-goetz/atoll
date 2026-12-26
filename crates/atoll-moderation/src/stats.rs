//! Aggregate counts for the support dashboard: cases, appeals and support
//! conversations. The numbers about conversations come from totals that every
//! transition updates. No conversation is read for them.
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
    support::{self, State},
};

/// Case, appeal and conversation totals of one network.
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
    /// Live support conversations.
    pub conversations: ConversationSummary,
}

/// Totals of the support conversations of one network. Medians and
/// percentiles are upper bounds of fixed buckets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationSummary {
    /// Conversations nobody owns, escalated ones included.
    pub unassigned: u64,
    /// Open conversations with an owner.
    pub assigned: u64,
    /// Resolved and closed conversations that are still stored.
    pub ended: u64,
    /// How long the longest waiting player has waited, in seconds.
    pub oldest_waiting_seconds: u64,
    /// Median time to the first staff reply, in seconds.
    pub median_first_reply_seconds: u64,
    /// 90 percent of first replies took at most this many seconds.
    pub p90_first_reply_seconds: u64,
    /// Median time to the end of a conversation, in seconds.
    pub median_resolution_seconds: u64,
    /// 90 percent of conversations ended within this many seconds.
    pub p90_resolution_seconds: u64,
    /// Time to the first staff reply.
    pub first_reply: support::Durations,
    /// Time from the first message, or a reopening, to the end.
    pub resolution: support::Durations,
}

fn conversations(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
) -> Result<ConversationSummary, ApiError> {
    let (totals, oldest_waiting_seconds) = support::totals(tx, network, now)?;
    let count = |states: &[State]| -> u64 {
        states
            .iter()
            .filter_map(|state| totals.states.get(state))
            .sum()
    };
    Ok(ConversationSummary {
        unassigned: count(&[State::Unassigned, State::Escalated]),
        assigned: count(&[State::Assigned, State::WaitingPlayer, State::WaitingStaff]),
        ended: count(&[State::Resolved, State::Closed]),
        oldest_waiting_seconds,
        median_first_reply_seconds: totals.first_reply.percentile(50),
        p90_first_reply_seconds: totals.first_reply.percentile(90),
        median_resolution_seconds: totals.resolution.percentile(50),
        p90_resolution_seconds: totals.resolution.percentile(90),
        first_reply: totals.first_reply,
        resolution: totals.resolution,
    })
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

/// Count every case and appeal of `network` as of `now` and read the totals
/// of its support conversations.
pub fn support(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
) -> Result<SupportSummary, ApiError> {
    let mut summary = SupportSummary {
        conversations: conversations(tx, network, now)?,
        ..SupportSummary::default()
    };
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
        None if !appeal.pending() => {}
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
