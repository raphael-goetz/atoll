//! Project confirmed session boundaries in the session writer. Presence
//! refreshes and delayed disconnects never advance the counters.

use atoll_store::{
    ReadTransaction, WriteTx,
    insights::{self, Fact},
};
use atoll_types::{ApiError, NetworkId, Timestamp, players::Session};

use super::{LIVE, SESSIONS, Subject};

pub(super) fn transition(
    tx: &mut WriteTx,
    subject: Subject,
    previous: Option<&Session>,
    next: Option<&Session>,
    now: Timestamp,
) -> Result<(), ApiError> {
    let network = subject.network;
    let groups = atoll_control::instance_groups(tx, network)?;
    if let Some(session) = previous {
        let group = groups.get(&session.destination.backend).copied();
        // A pre-upgrade session can disappear through erasure or retention
        // before the first import. Pair this exit while its source still exists.
        if !insights::initialized(tx, network)? {
            let start = session.started_at.max(insights::retention_floor(tx, now)?);
            let fact = if session.started_at < start {
                Fact::Carry { group }
            } else {
                Fact::Enter {
                    player: subject.player,
                    group,
                }
            };
            insights::record(tx, network, session.epoch, start, fact)?;
        }
        insights::record(
            tx,
            network,
            session.epoch,
            now,
            Fact::Leave {
                player: subject.player,
                started_at: session.started_at,
                group,
            },
        )?;
    }
    if let Some(session) = next {
        let group = groups.get(&session.destination.backend).copied();
        let player = subject.player;
        insights::record(
            tx,
            network,
            session.epoch,
            now,
            Fact::Enter { player, group },
        )?;
    }
    Ok(())
}

// Only the first materialization reads the archive. Keep the two boundaries
// of each retained interval, never the world or other session details.
pub(crate) fn backfill(
    tx: &mut WriteTx,
    network: NetworkId,
    now: Timestamp,
) -> Result<(), ApiError> {
    let floor = insights::retention_floor(tx, now)?;
    let groups = atoll_control::instance_groups(tx, network)?;
    let mut events = Vec::new();
    let mut collect = |subject: Subject, session: Session| {
        if subject.network != network || session.ended_at.is_some_and(|end| end <= floor) {
            return;
        }
        let group = groups.get(&session.destination.backend).copied();
        let start = session.started_at.max(floor);
        let fact = if session.started_at < floor {
            Fact::Carry { group }
        } else {
            Fact::Enter {
                player: subject.player,
                group,
            }
        };
        events.push((start, session.epoch, fact));
        if let Some(end) = session.ended_at {
            events.push((
                end,
                session.epoch,
                Fact::Leave {
                    player: subject.player,
                    started_at: session.started_at,
                    group,
                },
            ));
        }
    };
    tx.visit(SESSIONS, |subject, row| {
        for session in row.value {
            collect(subject, session);
        }
        Ok(())
    })?;
    tx.visit(LIVE, |subject, row| {
        collect(subject, row.value);
        Ok(())
    })?;
    events.sort_by_key(|(at, _, _)| *at);
    for (at, epoch, fact) in events {
        insights::record(tx, network, epoch, at, fact)?;
    }
    Ok(())
}
