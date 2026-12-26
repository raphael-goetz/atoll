//! Project confirmed session boundaries in the session writer. Presence
//! refreshes and delayed disconnects never advance the counters.

use atoll_store::{
    WriteTx,
    insights::{self, Fact},
};
use atoll_types::{ApiError, Timestamp, players::Session};

use super::Subject;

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
