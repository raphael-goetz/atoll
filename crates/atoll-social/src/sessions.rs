use std::collections::BTreeSet;

use atoll_store::{Table, WriteTransaction};
use atoll_types::{
    ApiError, GroupId, InstanceId, NetworkId, Timestamp,
    moderation::{AddressRange, Check, CheckContext},
    players::{PlayerRef, SessionEpoch},
    social::{Activity, Category, Presence, SessionEvent, SocialEventKind},
};
use serde::{Deserialize, Serialize};

use crate::{
    conflict,
    repository::{Draft, Person},
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Online {
    pub epoch: SessionEpoch,
    pub server: InstanceId,
    pub group: Option<GroupId>,
    pub activity: Option<Activity>,
    pub sequence: u64,
    peer_bound: bool,
}

// Keep keyed selectors separate from frequently read, player-visible data.
// The session owner removes them on every replacement and disconnect.
pub(super) const PEERS: Table<(NetworkId, PlayerRef), BTreeSet<AddressRange>> =
    Table::new("social.session_selectors", 1);

/// Bind the verified peer once per live connection. Only accept the output
/// of [atoll_moderation::policy::address_tokens] for the authenticated peer
/// and this network. Never accept selectors from a player or an operation.
pub fn bind_peer(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerRef,
    epoch: SessionEpoch,
    addresses: BTreeSet<AddressRange>,
) -> Result<(), ApiError> {
    let mut context = CheckContext::new(player, Check::Live);
    context.addresses = addresses;
    if !atoll_moderation::policy::verified_addresses(&context) {
        return Err(crate::unavailable());
    }
    let mut draft = Draft::new(network);
    let active = draft
        .player(tx, player)?
        .online
        .as_mut()
        .filter(|s| s.epoch == epoch)
        .ok_or_else(conflict)?;
    let key = (network, player);
    if active.peer_bound {
        return if tx
            .get(PEERS, &key)?
            .is_some_and(|row| row.value == context.addresses)
        {
            Ok(())
        } else {
            Err(conflict())
        };
    }
    active.peer_bound = true;
    tx.put(PEERS, &key, &context.addresses, Some(0))?;
    draft.save(tx, SocialEventKind::Presence)?;
    Ok(())
}

pub(super) fn presence(person: &Person) -> Presence {
    Presence {
        online: person.online.is_some(),
        destination: person
            .online
            .and_then(|s| s.activity)
            .map(|activity| match activity {
                Activity::Lobby => Category::Lobby,
                Activity::Queue => Category::Queue,
                Activity::ActiveGame | Activity::WaitingGame | Activity::Spectating => {
                    Category::Game
                }
            }),
    }
}

/// Feed a verified session transition in the same transaction as the player
/// registry. Only the owner opening a fresh epoch may submit Connected. Never
/// replay an old login from an outbox. Reports and disconnects are epoch-fenced.
pub fn session(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerRef,
    event: SessionEvent,
    now: Timestamp,
) -> Result<(), ApiError> {
    let mut draft = Draft::new(network);
    let person = draft.player(tx, player)?;
    let bound = person.online.is_some_and(|active| active.peer_bound);
    match event {
        SessionEvent::Connected { epoch, server } => {
            if let Some(active) = person.online
                && active.epoch == epoch
            {
                return if active.server == server {
                    Ok(())
                } else {
                    Err(conflict())
                };
            }
            person.online = Some(Online {
                epoch,
                server,
                group: None,
                activity: None,
                sequence: 0,
                peer_bound: false,
            });
        }
        SessionEvent::Activity {
            epoch,
            activity,
            group,
            sequence,
        } => {
            let active = person
                .online
                .as_mut()
                .filter(|s| s.epoch == epoch)
                .ok_or_else(conflict)?;
            if sequence <= active.sequence {
                return if sequence == active.sequence
                    && active.activity == Some(activity)
                    && active.group == group
                {
                    Ok(())
                } else {
                    Err(conflict())
                };
            }
            active.sequence = sequence;
            active.activity = Some(activity);
            active.group = group;
        }
        SessionEvent::Disconnected { epoch } => {
            if person.online.is_none() {
                return Ok(());
            }
            if person.online.is_none_or(|s| s.epoch != epoch) {
                return Err(conflict());
            }
            person.online = None;
        }
    }
    if bound && person.online.is_none_or(|active| !active.peer_bound) {
        tx.delete(PEERS, &(network, player), None)?;
    }
    let online = person.online.is_some();
    if let Some(id) = person.party {
        draft.edit(tx, id, |party| party.session(player, online, now))?;
    }
    draft.save(tx, SocialEventKind::Presence)?;
    Ok(())
}
