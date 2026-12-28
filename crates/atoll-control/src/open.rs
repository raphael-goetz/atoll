//! Waiting rooms that a player can enter from the server they are on, without
//! a menu or an address. `/play` on the proxy shows them.

use std::collections::BTreeMap;

use atoll_store::ReadTransaction;
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, NetworkId, PlayerId, ReleaseId};

use crate::{GroupKind, queues::RoomPolicy, repository::Snapshot, takes_menu_transfers};

/// The open rooms of one environment, seen from one server.
#[derive(Clone, Debug, Default)]
pub struct OpenRooms {
    /// Group of the server, absent for the proxy's own waiting room.
    pub from: Option<GroupId>,
    /// Release that a lobby shows. Absent on every other server.
    pub lobby: Option<Option<ReleaseId>>,
    /// Rooms a menu on this server could lead to at this moment.
    pub rooms: Vec<RoomPolicy>,
    /// Group of every server of the network.
    pub servers: BTreeMap<InstanceId, GroupId>,
}

/// What the proxies and lobbies of a network do by themselves.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LobbyHelp {
    /// Whether a lobby without a way to a game may name the open ones.
    pub announce: bool,
    /// Whether the proxy answers `/play` and `/lobby`.
    pub commands: bool,
}

/// Read the switches alone, without the rooms.
pub fn lobby_help(tx: &impl ReadTransaction, network: NetworkId) -> Result<LobbyHelp, ApiError> {
    let policy = crate::queues::settings(tx, network)?.policy;
    Ok(LobbyHelp {
        announce: policy.announce_games,
        commands: policy.player_commands,
    })
}

/// Whether a round that has not ended still counts on this player. Until then
/// no waiting room takes them, whether or not they left its server.
pub fn in_round(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerId,
) -> Result<bool, ApiError> {
    Ok(crate::queues::load(tx, network)?.matched(player))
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
    let mut open = OpenRooms::default();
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
    for room in policy.rooms {
        let plays = desired.groups.get(&room.group).is_some_and(|group| {
            group.environment == source.environment
                && takes_menu_transfers(group.kind)
                && group.kind != GroupKind::Lobby
        });
        if plays && crate::live::menu_entry_open(tx, desired, room.group, Some(&room))? {
            open.rooms.push(room);
        }
    }
    Ok(open)
}

#[cfg(test)]
mod tests {
    use crate::queues::QueuePolicy;

    #[test]
    fn the_switches_are_on_and_stored_only_when_off() {
        let before = r#"{"capacity":64}"#;
        let policy: QueuePolicy = serde_json::from_str(before).unwrap();
        assert!(policy.announce_games && policy.player_commands);
        // The version before reads this row and refuses fields it cannot know.
        let stored = serde_json::to_value(&policy).unwrap();
        assert!(stored.get("announce_games").is_none());
        assert!(stored.get("player_commands").is_none());
        let off = r#"{"announce_games":false,"player_commands":false}"#;
        let off: QueuePolicy = serde_json::from_str(off).unwrap();
        assert!(!off.announce_games && !off.player_commands);
        let stored = serde_json::to_value(&off).unwrap();
        assert_eq!(stored["announce_games"], false);
        assert_eq!(stored["player_commands"], false);
    }
}
