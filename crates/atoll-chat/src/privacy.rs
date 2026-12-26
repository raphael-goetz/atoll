//! Erasure of players from the memory-only evidence buffers.
//!
//! Every listener holds its own buffers, so an erasure commits one row per
//! player and each listener drops that player on its next policy refresh,
//! about once a second. Registry reads apply the rows first. A row outlives
//! the longest capture window and is then pruned.

use std::{collections::BTreeSet, time::Duration};

use atoll_store::{ReadTransaction, Table, WriteTransaction};
use atoll_types::{ApiError, NetworkId, Timestamp, players::PlayerRef};

const ERASED: Table<(NetworkId, PlayerRef), Timestamp> = Table::new("chat.erasures", 1);

/// Longest capture window of 24 hours, plus an hour for late listeners.
const KEEP: Duration = Duration::from_secs(25 * 3600);

/// Persistent data that refers to a player.
pub const TABLES: &[&str] = &[ERASED.name];

/// When the network told its listeners to forget this reference. A returning
/// player can reuse it while an active restriction still binds their identity.
pub fn notice(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<Option<Timestamp>, ApiError> {
    Ok(tx.get(ERASED, &(network, player))?.map(|row| row.value))
}

/// Exclusive deadline of the listener notification.
pub fn deadline(at: Timestamp) -> Option<Timestamp> {
    at.checked_add(KEEP)
}

/// Players whose messages no buffer of this network may hold.
pub fn erased(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<BTreeSet<PlayerRef>, ApiError> {
    let mut players = BTreeSet::new();
    tx.visit(ERASED, |(owner, player), _| {
        if owner == network {
            players.insert(player);
        }
        Ok(())
    })?;
    Ok(players)
}

/// Record an erasure in the transaction that removes the player.
pub fn erase(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerRef,
    now: Timestamp,
) -> Result<(), ApiError> {
    tx.put(ERASED, &(network, player), &now, None)?;
    Ok(())
}

fn expired(
    tx: &impl ReadTransaction,
    now: Timestamp,
) -> Result<Vec<(NetworkId, PlayerRef)>, ApiError> {
    let mut keys = Vec::new();
    tx.visit(ERASED, |key, row| {
        if deadline(row.value).is_some_and(|end| end <= now) {
            keys.push(key);
        }
        Ok(())
    })?;
    Ok(keys)
}

/// Count the rows [retain] would prune.
pub fn preview(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
    Ok(expired(tx, now)?.len())
}

/// Prune rows that no buffer can need any more.
pub fn retain(tx: &mut impl WriteTransaction, now: Timestamp) -> Result<usize, ApiError> {
    let keys = expired(tx, now)?;
    for key in &keys {
        tx.delete(ERASED, key, None)?;
    }
    Ok(keys.len())
}
