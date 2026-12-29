//! Who may join, at the edge. The authority decides in the transaction that
//! opens a session. This proxy keeps the last door it knew, for the server
//! list and for the sentence a refused person reads.

use std::{collections::BTreeSet, time::Duration};

use atoll_ops::access::Door;
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{
    InstanceId, NetworkId, Timestamp,
    access::Access,
    players::{PlayerRef, SessionEpoch},
};
use serde::{Deserialize, Serialize};

const DOOR: Table<NetworkId, Door> = Table::new("proxy.door", 1);
const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

/// The answer to a login. An admitted one looks as it always did.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Entry<T> {
    Refused {
        /// Reference of an account that was here before, to look for a ban.
        known: Option<PlayerRef>,
        door: Door,
        proxy: InstanceId,
    },
    Admitted(T),
}

impl<T> Entry<T> {
    pub(super) fn map<U>(self, change: impl FnOnce(T) -> U) -> Entry<U> {
        match self {
            Self::Refused { known, door, proxy } => Entry::Refused { known, door, proxy },
            Self::Admitted(entry) => Entry::Admitted(change(entry)),
        }
    }
}

/// Sent with every page of the enforcement feed.
#[derive(Serialize, Deserialize)]
pub(super) struct Doorway {
    pub door: Door,
    /// Sessions that have to end, because the owner sent these people home.
    pub home: BTreeSet<SessionEpoch>,
}

pub(super) fn load(store: &Store, network: NetworkId) -> atoll_store::Result<Option<Door>> {
    store.read(|tx| Ok(tx.get(DOOR, &network)?.map(|row| row.value)))
}

pub(super) fn save(store: &Store, network: NetworkId, door: &Door) -> atoll_store::Result<()> {
    store.write(|tx| {
        tx.put(DOOR, &network, door, None)?;
        Ok(())
    })
}

/// Whether the network is closed for players at this moment.
pub(super) fn closed(door: &Door, now: Timestamp) -> bool {
    door.access == Access::Team && !door.due(now)
}

/// As the client reports its language. Unknown before the first visit.
pub(super) fn is_german(locale: &str) -> bool {
    locale.starts_with("de_")
}

/// All that a refused person learns.
pub(super) fn text(door: &Door, german: bool, now: Timestamp) -> String {
    let mut text = match (door.access, german) {
        (Access::Team, false) => "This network is closed right now.",
        (Access::Team, true) => "Dieses Netzwerk ist gerade geschlossen.",
        (_, false) => "This network is private. Ask its owner for an invitation.",
        (_, true) => "Dieses Netzwerk ist privat. Frag nach einer Einladung.",
    }
    .to_owned();
    if door.access == Access::Team
        && let Some(at) = door.reopens_at
    {
        let left = wait(at.duration_since(now).unwrap_or_default(), german);
        text += &if german {
            format!(" Es öffnet in {left} wieder.")
        } else {
            format!(" It opens again in {left}.")
        };
    }
    if let Some(message) = &door.message {
        text.push('\n');
        text += message;
    }
    text
}

/// The time that is left, rounded up so nobody comes back too early.
fn wait(left: Duration, german: bool) -> String {
    let seconds = left.as_secs() + u64::from(left.subsec_nanos() > 0);
    let (count, unit) = if seconds <= 90 * MINUTE {
        (seconds.div_ceil(MINUTE).max(1), 0)
    } else if seconds <= 2 * DAY {
        (seconds.div_ceil(HOUR), 1)
    } else {
        (seconds.div_ceil(DAY), 2)
    };
    let [one, many] = match (german, unit) {
        (false, 0) => ["minute", "minutes"],
        (false, 1) => ["hour", "hours"],
        (false, _) => ["day", "days"],
        (true, 0) => ["Minute", "Minuten"],
        (true, 1) => ["Stunde", "Stunden"],
        (true, _) => ["Tag", "Tagen"],
    };
    format!("{count} {}", if count == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_person_reads_the_reason_the_time_and_the_owners_sentence() {
        let now = Timestamp::now();
        let mut door = Door {
            access: Access::Invited,
            message: Some("Ask in the club.".into()),
            reopens_at: None,
        };
        assert_eq!(
            text(&door, false, now),
            "This network is private. Ask its owner for an invitation.\nAsk in the club."
        );
        door.access = Access::Team;
        door.message = None;
        assert_eq!(text(&door, false, now), "This network is closed right now.");
        for (seconds, english, german) in [
            (1, "1 minute", "1 Minute"),
            (61, "2 minutes", "2 Minuten"),
            (90 * MINUTE, "90 minutes", "90 Minuten"),
            (90 * MINUTE + 1, "2 hours", "2 Stunden"),
            (2 * DAY, "48 hours", "48 Stunden"),
            (2 * DAY + 1, "3 days", "3 Tagen"),
        ] {
            door.reopens_at = now.checked_add(Duration::from_secs(seconds));
            assert_eq!(
                text(&door, false, now),
                format!("This network is closed right now. It opens again in {english}.")
            );
            assert_eq!(
                text(&door, true, now),
                format!("Dieses Netzwerk ist gerade geschlossen. Es öffnet in {german} wieder.")
            );
        }
    }

    #[test]
    fn a_login_answer_is_never_taken_for_the_other_kind() -> Result<(), serde_json::Error> {
        type Binding = (PlayerRef, SessionEpoch, InstanceId);
        let binding = (
            PlayerRef::generate(),
            SessionEpoch::generate(),
            InstanceId::generate(),
        );
        let admitted = serde_json::to_vec(&binding)?;
        assert!(matches!(
            serde_json::from_slice::<Entry<Binding>>(&admitted)?,
            Entry::Admitted(found) if found == binding
        ));
        let refused = serde_json::to_vec(&Entry::<Binding>::Refused {
            known: None,
            door: Door::default(),
            proxy: binding.2,
        })?;
        assert!(matches!(
            serde_json::from_slice::<Entry<Binding>>(&refused)?,
            Entry::Refused { known: None, .. }
        ));
        assert!(serde_json::from_slice::<Binding>(&refused).is_err());
        Ok(())
    }
}
