//! Project retained moderation history once when an existing network enables
//! Insights. Live writes use the same event identities in their transactions.

use atoll_store::{
    ReadTransaction, WriteTx,
    insights::{self, Fact, record},
};
use atoll_types::{ApiError, NetworkId, Timestamp};

use crate::{
    appeals::{APPEALS, Outcome},
    cases::{CASES, EventKind, Status},
    decisions::RECORDS,
    support::{Action, TICKETS, Ticket, seconds},
};

pub(crate) fn verdict(outcome: Outcome) -> Fact {
    match outcome {
        Outcome::Uphold => Fact::Upheld,
        Outcome::Reduce { .. } => Fact::Reduced,
        Outcome::Lift => Fact::Lifted,
    }
}

/// Replay retained sources in the same transaction as the network's
/// initialization marker. Keep only the numeric facts and opaque source keys
/// between visiting a table and writing the aggregates.
pub fn backfill(tx: &mut WriteTx, network: NetworkId, now: Timestamp) -> Result<(), ApiError> {
    let cutoff = insights::retention_floor(tx, now)?;
    let recent = |at| at >= cutoff;
    let mut cases = Vec::new();
    let mut repeats = Vec::new();
    let mut appeals = Vec::new();
    tx.visit_group(CASES, &network, |id, row| {
        let case = row.value;
        let unresolved = case.status != Status::Resolved;
        // A still-open case is a current observation even if its entire
        // timeline predates the retention window.
        let at = if unresolved {
            now
        } else {
            case.resolved_at().unwrap_or(case.created_at)
        };
        if unresolved || recent(at) {
            cases.push((id, case.revision, case.created_at, unresolved, at));
        }
        let mut first = true;
        for event in case.timeline {
            match event.kind {
                EventKind::Reported { .. } if first => first = false,
                EventKind::Reported { .. } if recent(event.at) => {
                    repeats.push(((id, event.revision), event.at));
                }
                EventKind::AppealDecided {
                    appeal, outcome, ..
                } if recent(event.at) => {
                    appeals.push((appeal, event.at, outcome));
                }
                _ => {}
            }
        }
        Ok(())
    })?;
    for (id, revision, created, unresolved, at) in cases {
        insights::case(tx, network, id, revision, created, unresolved, at)?;
    }
    for (id, at) in repeats {
        record(tx, network, id, at, Fact::RepeatReport)?;
    }
    // Either record can outlive the other under a retention hold. The appeal
    // ID is the same in both sources and a decision is final.
    tx.visit_group(APPEALS, &network, |id, row| {
        if let Some(result) = row.value.verdict
            && recent(result.decided_at)
        {
            appeals.push((id, result.decided_at, result.outcome));
        }
        Ok(())
    })?;
    for (id, at, outcome) in appeals {
        record(tx, network, id, at, verdict(outcome))?;
    }
    let mut reversals = Vec::new();
    tx.visit_group(RECORDS, &network, |id, row| {
        for adjustment in row.value.adjustments {
            let decision = adjustment.decision;
            if recent(decision.decided_at) {
                reversals.push(((id, decision.revision), decision.decided_at));
            }
        }
        Ok(())
    })?;
    for (id, at) in reversals {
        record(tx, network, id, at, Fact::Reversal)?;
    }
    let mut replies = Vec::new();
    let mut endings = Vec::new();
    tx.visit_group(TICKETS, &network, |id, row| {
        let ticket = row.value;
        if let Some(at) = ticket.first_reply_at
            && recent(at)
        {
            replies.push((id, at, seconds(ticket.opened_at, at)));
        }
        resolutions(&ticket, |revision, at, duration| {
            if recent(at) {
                endings.push(((id, revision), at, duration));
            }
        });
        Ok(())
    })?;
    for (id, at, duration) in replies {
        record(tx, network, id, at, Fact::FirstReply(duration))?;
    }
    for (id, at, duration) in endings {
        record(tx, network, id, at, Fact::Resolution(duration))?;
    }
    Ok(())
}

// Each change corresponds to one ticket revision. A transition from resolved
// to closed is still the same ending. With a truncated history we may not
// know the start of the first cycle, but we always know the latest one.
fn resolutions(ticket: &Ticket, mut add: impl FnMut(u64, Timestamp, u64)) {
    let base = ticket.revision.saturating_sub(ticket.history.len() as u64);
    let mut started = (base == 1).then_some(ticket.opened_at);
    let mut ended = false;
    let last_end = ticket
        .history
        .iter()
        .rposition(|c| !c.to.ended())
        .map_or(0, |i| i + 1);
    for (i, change) in ticket.history.iter().enumerate() {
        if change.to.ended() {
            if i == last_end {
                started = Some(ticket.started_at);
            }
            if let Some(from) = started.take() {
                add(base + i as u64 + 1, change.at, seconds(from, change.at));
            }
            ended = true;
        } else {
            if ended || change.action == Action::Reopen {
                started = Some(change.at);
            }
            ended = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_store::{Storage, Store, WriteTransaction};
    use atoll_types::{AccountId, OperationId, insights::Range, players::PlayerRef};

    use super::*;
    use crate::{cases, support};

    #[test]
    fn existing_network_recovers_old_open_cases_and_retained_ticket_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let from = NetworkId::generate();
        let to = NetworkId::generate();
        let player = PlayerRef::generate();
        let staff = AccountId::generate();
        let now = Timestamp::now();
        let age = 91 * 86_400;
        let before = |seconds| now.checked_sub(Duration::from_secs(seconds)).unwrap();
        store
            .write(|tx| {
                let id =
                    cases::open(tx, from, staff, player, "first".into(), &[], before(age))?.case_id;
                cases::open(tx, from, staff, player, "second".into(), &[], before(60))?;
                let case = cases::get(tx, from, id)?;
                let ticket = support::send(
                    tx,
                    from,
                    player,
                    OperationId::generate(),
                    "question",
                    support::Via::Game,
                    before(90),
                )?
                .ticket;
                let actor = support::Actor {
                    account: staff,
                    assigns: true,
                };
                support::change(tx, from, ticket, 1, actor, support::Step::Claim, before(89))?;
                support::reply(
                    tx,
                    from,
                    ticket,
                    staff,
                    OperationId::generate(),
                    "answer",
                    before(80),
                )?;
                let mut ended = support::change(
                    tx,
                    from,
                    ticket,
                    3,
                    actor,
                    support::Step::Resolve,
                    before(30),
                )?;
                // Only the ending is left in the retained change history.
                ended.history.drain(..2);
                // Simulate a network with domain rows predating the projection.
                tx.put(CASES, &(to, id), &case, Some(0))?;
                tx.put(TICKETS, &(to, ticket), &ended, Some(0))?;
                backfill(tx, to, now)?;
                backfill(tx, to, now)?;
                let totals = insights::activity(tx, to, None, Range::Hours24, now)?;
                assert_eq!(totals.unresolved, 1);
                assert_eq!(totals.oldest_seconds, Some(age));
                assert_eq!(totals.first_reply.samples, 1);
                assert_eq!(totals.resolution.samples, 1);
                assert_eq!(
                    insights::oversight(tx, to, Range::Hours24, now)?.repeat_reports,
                    1
                );
                Ok(())
            })
            .unwrap();
    }
}
