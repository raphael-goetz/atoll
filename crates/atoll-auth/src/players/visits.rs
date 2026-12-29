//! One small row per person with a retained visit, ordered by the start of the
//! last visit. The session writer updates it in its own transaction, so a page
//! of the player list reads the rows it shows and not every known player.

use atoll_store::{ReadTransaction, Reversibility, StoreMigration, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, NetworkId, PlayerId, Timestamp,
    players::{PlayerRef, Session},
};
use serde::{Deserialize, Serialize};

use super::{NAMES, PROFILES, RECENT, Subject, VISITS, missing, sessions};

/// Position in the list. Newer visits sort first, a reference breaks ties. A
/// transfer, a heartbeat or a departure does not move anybody.
pub(crate) type Slot = (String, PlayerRef);

#[derive(Serialize, Deserialize)]
pub(crate) struct Recent {
    pub(super) player: PlayerId,
    /// End of the last visit. Nobody online has one.
    pub(super) ended: Option<Timestamp>,
}

impl Recent {
    pub(super) fn retained(&self, cutoff: Timestamp) -> bool {
        self.ended.is_none_or(|end| end > cutoff)
    }
}

fn slot(started: Timestamp, reference: PlayerRef) -> Slot {
    // RFC 3339 with variable precision does not sort within one second.
    let ascending = (started.into_jiff().as_nanosecond() ^ i128::MIN) as u128;
    (format!("{:032x}", !ascending), reference)
}

fn place(
    tx: &mut WriteTx,
    subject: Subject,
    started: Timestamp,
    ended: Option<Timestamp>,
) -> Result<(), ApiError> {
    let reference = tx
        .get(PROFILES, &subject)?
        .ok_or_else(missing)?
        .value
        .reference;
    forget(tx, subject)?;
    let slot = slot(started, reference);
    let row = Recent {
        player: subject.player,
        ended,
    };
    tx.put(RECENT, &(subject.network, slot.clone()), &row, None)?;
    tx.put(VISITS, &subject, &slot, None)?;
    Ok(())
}

/// Somebody who was away joined. A move or a reconnect continues the visit.
pub(super) fn opened(tx: &mut WriteTx, subject: Subject, now: Timestamp) -> Result<(), ApiError> {
    place(tx, subject, now, None)
}

/// The visit ended. Its position in the list stays.
pub(super) fn closed(tx: &mut WriteTx, subject: Subject, at: Timestamp) -> Result<(), ApiError> {
    let Some(slot) = tx.get(VISITS, &subject)?.map(|row| row.value) else {
        return refresh(tx, subject);
    };
    let row = Recent {
        player: subject.player,
        ended: Some(at),
    };
    tx.put(RECENT, &(subject.network, slot), &row, None)?;
    Ok(())
}

/// Remove a person whose visits were erased or have expired.
pub(super) fn forget(tx: &mut WriteTx, subject: Subject) -> Result<(), ApiError> {
    if let Some(slot) = tx.get(VISITS, &subject)?.map(|row| row.value) {
        tx.delete(RECENT, &(subject.network, slot), None)?;
        tx.delete(VISITS, &subject, None)?;
    }
    Ok(())
}

/// Start of the last visit. The writer closes an epoch and starts the next one
/// at the exact same instant, an actual departure leaves a gap.
pub(super) fn last_start(history: &[Session]) -> Option<Timestamp> {
    let mut start = None;
    let mut end = None;
    for session in history {
        if end != Some(session.started_at) {
            start = Some(session.started_at);
        }
        end = session.ended_at;
    }
    start
}

/// Derive the row from the retained sessions again.
pub(super) fn refresh(tx: &mut WriteTx, subject: Subject) -> Result<(), ApiError> {
    let history = sessions::history(tx, subject)?;
    match last_start(&history).zip(history.last()) {
        Some((started, last)) => place(tx, subject, started, last.ended_at),
        None => forget(tx, subject),
    }
}

const BATCH: usize = 500;

/// Networks still to do, and the last name done in the final one of them.
#[derive(Default, Serialize, Deserialize)]
struct Progress {
    networks: Vec<NetworkId>,
    after: Option<String>,
}

/// Give stores from before this list its rows. An older binary would go on
/// writing sessions without them.
pub(crate) const FILL: StoreMigration = StoreMigration {
    id: "players.recent-visits-v1",
    summary: "Order known players by their last visit",
    reversibility: Reversibility::RequiresRestore,
    batch: |tx, cursor| {
        let mut progress = match cursor {
            Some(cursor) => serde_json::from_value(cursor)?,
            None => {
                let mut networks = Vec::new();
                tx.visit(NAMES, |(network, _), _| {
                    if networks.last() != Some(&network) {
                        networks.push(network);
                    }
                    Ok(())
                })?;
                Progress {
                    networks,
                    after: None,
                }
            }
        };
        let Some(&network) = progress.networks.last() else {
            return Ok(None);
        };
        let mut found = Vec::new();
        let after = progress.after.take();
        tx.visit_group_from(NAMES, &network, after.as_ref(), |name, row| {
            if Some(&name) != after.as_ref() {
                found.push((name, row.value));
            }
            Ok(if found.len() < BATCH {
                std::ops::ControlFlow::Continue(())
            } else {
                std::ops::ControlFlow::Break(())
            })
        })?;
        if found.len() < BATCH {
            progress.networks.pop();
        } else {
            progress.after = found.last().map(|(name, _)| name.clone());
        }
        for (_, player) in found {
            let subject = Subject { network, player };
            // A name without a profile is no known player.
            if tx.get(PROFILES, &subject)?.is_some() {
                refresh(tx, subject)?;
            }
        }
        Ok(Some(serde_json::to_value(progress)?))
    },
};
