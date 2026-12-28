//! Waiting rooms that a player can enter from the server they are on, without
//! a menu or an address. `/play` on the proxy shows them.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::ReadTransaction;
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, NetworkId, ReleaseId};

use crate::{GroupKind, queues::RoomPolicy, repository::Snapshot, takes_menu_transfers};

/// The open rooms of one environment, seen from one server.
#[derive(Clone, Debug, Default)]
pub struct OpenRooms {
    /// Group of the server, absent for the proxy's own waiting room.
    pub from: Option<GroupId>,
    /// Release that a lobby shows. Absent on every other server.
    pub lobby: Option<Option<ReleaseId>>,
    /// Whether a lobby without a way to a game may name the open ones.
    pub announce: bool,
    /// Rooms a menu on this server could lead to at this moment.
    pub rooms: Vec<RoomPolicy>,
    /// Groups of the environment where people play, open or not.
    pub games: BTreeSet<GroupId>,
    /// Group of every server of the network.
    pub servers: BTreeMap<InstanceId, GroupId>,
}

/// Read the rooms with the checks of a menu transfer: the same environment, a
/// kind of group that takes players, and a release that Kraken did not
/// withdraw. A player in the waiting room sees those of the network's lobby.
pub fn open_rooms(
    tx: &impl ReadTransaction,
    network: NetworkId,
    server: InstanceId,
) -> Result<OpenRooms, ApiError> {
    let policy = crate::queues::settings(tx, network)?.policy;
    let mut open = OpenRooms {
        announce: policy.announce_games,
        ..OpenRooms::default()
    };
    // A network without games pays nothing more for each arrival.
    if policy.rooms.is_empty() {
        return Ok(open);
    }
    let state = match Snapshot::load(tx, network) {
        Ok(state) => state,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(open),
        Err(error) => return Err(error),
    };
    let desired = &state.desired;
    let assignment = desired.assignments.get(&server);
    open.from = assignment.map(|a| a.group_id);
    let Some(source) = open
        .from
        .or(policy.lobby)
        .and_then(|id| desired.groups.get(&id))
    else {
        return Ok(open);
    };
    if let Some(a) = assignment
        && source.kind == GroupKind::Lobby
    {
        open.lobby = Some(desired.manifest(a.template_id, a.revision)?.content_release);
    }
    open.servers = desired
        .assignments
        .iter()
        .map(|(id, a)| (*id, a.group_id))
        .collect();
    open.games = desired
        .groups
        .iter()
        .filter(|(_, group)| {
            group.environment == source.environment
                && takes_menu_transfers(group.kind)
                && group.kind != GroupKind::Lobby
        })
        .map(|(id, _)| *id)
        .collect();
    for room in policy.rooms {
        if open.games.contains(&room.group)
            && crate::live::menu_entry_open(tx, desired, room.group, Some(&room))?
        {
            open.rooms.push(room);
        }
    }
    Ok(open)
}

#[cfg(test)]
mod tests {
    use crate::queues::QueuePolicy;

    #[test]
    fn settings_from_before_the_switch_name_the_open_games() {
        let before: QueuePolicy = serde_json::from_str(r#"{"capacity":64}"#).unwrap();
        assert!(before.announce_games);
        let off: QueuePolicy = serde_json::from_str(r#"{"announce_games":false}"#).unwrap();
        assert!(!off.announce_games);
    }
}
