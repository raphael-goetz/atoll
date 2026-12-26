//! Installation privacy hooks. Current relationships have no history. The
//! deadline index covers every transient offer and reconnect grace period.

use atoll_store::{ReadTransaction, WriteTransaction};
use atoll_types::{ApiError, NetworkId, Timestamp, players::PlayerRef, social::SocialEventKind};
use serde_json::{Value, json};

use crate::{
    overview,
    repository::{DEADLINES, Draft, PARTIES, PEOPLE, due, expire_due},
    sessions::PEERS,
};

/// All subject-bearing tables including secondary indexes.
pub const TABLES: &[&str] = &[PEOPLE.name, PARTIES.name, DEADLINES.name, PEERS.name];

/// Player rows own the reverse indexes for invitations and membership.
/// A unilateral block can exist even before its target has a social row.
pub fn discover(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<bool, ApiError> {
    let key = (network, player);
    if tx.get(PEOPLE, &key)?.is_some() || tx.get(PEERS, &key)?.is_some() {
        return Ok(true);
    }
    let mut found = false;
    tx.visit_group(PEOPLE, &network, |_, row| {
        found |= row.value.blocked.contains(&player);
        Ok(())
    })?;
    Ok(found)
}

/// Export settings and visible counts only. No group IDs, other players,
/// private session routes or staff concealment decisions enter the archive.
pub fn export(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    now: Timestamp,
) -> Result<Option<Value>, ApiError> {
    // The presence of a section must not disclose an incoming block.
    if tx.get(PEOPLE, &(network, player))?.is_none() {
        return Ok(None);
    }
    let view = overview(tx, network, player, now)?;
    Ok(Some(json!({
        "preferences": view.preferences, "friends": view.friends.len(),
        "blocked": view.blocked.len(), "incoming": view.incoming.len(),
        "outgoing": view.outgoing.len(), "party": view.party.is_some(), "invites": view.invites.len()
    })))
}

/// Remove reciprocal edges, offers, membership and incoming unilateral blocks
/// together. Scan for incoming blocks only on erasure to avoid an unbounded
/// reverse list on frequently blocked players.
pub fn erase(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<(), ApiError> {
    let mut draft = Draft::new(network);
    let own = draft.player(tx, player)?.clone();
    for party in own.party.into_iter().chain(own.invites) {
        draft.edit(tx, party, |p| p.remove(player).map(|_| ()))?;
    }
    let mut peers = own.friends;
    peers.extend(own.incoming);
    peers.extend(own.outgoing);
    tx.visit_group(PEOPLE, &network, |peer, row| {
        if row.value.blocked.contains(&player) {
            peers.insert(peer);
        }
        Ok(())
    })?;
    for peer in peers {
        let other = draft.player(tx, peer)?;
        other.set_block(player, false)?;
        other.friends.remove(&player);
        other.incoming.remove(&player);
        other.outgoing.remove(&player);
    }
    draft.forget(player);
    tx.delete(PEERS, &(network, player), None)?;
    draft.save(tx, SocialEventKind::Erasure)?;
    Ok(())
}

/// Count party rows with expired transient data.
pub fn preview(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
    Ok(due(tx, now)?.len())
}

/// Apply the same deadline policy as the control host timer.
pub fn retain(tx: &mut impl WriteTransaction, now: Timestamp) -> Result<usize, ApiError> {
    let keys = due(tx, now)?;
    for &key in &keys {
        expire_due(tx, key, now)?;
    }
    Ok(keys.len())
}
