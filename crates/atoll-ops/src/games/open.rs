//! The games that `game.launch` opened, for the players' `/play`.

use atoll_store::ReadTransaction;
use atoll_types::{ApiError, GroupId, NetworkId};

/// A game that was opened to players at least once.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchedGame {
    /// Key given to `game.scaffold`.
    pub key: String,
    /// Display name of the last launch, as somebody typed it.
    pub name: String,
    /// Its arena group. Whether players can enter is up to its room.
    pub group: GroupId,
}

/// Every launched game of the network in the order of the keys.
pub fn launched(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<Vec<LaunchedGame>, ApiError> {
    Ok(super::records(tx, network)?
        .into_iter()
        .filter_map(|(key, game)| {
            Some(LaunchedGame {
                group: game.live?.group_id,
                name: game.opened_name().to_owned(),
                key,
            })
        })
        .collect())
}
