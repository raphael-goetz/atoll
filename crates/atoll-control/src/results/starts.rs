//! Evidence for outbox records outlives the short-lived arena command and
//! lease. Retain the assigned build and roster selectors, never console text.

use std::collections::{HashMap, HashSet};

use atoll_store::{BlobId, ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, InstanceId, NetworkId, NodeId, PlayerId, ReleaseId, Timestamp};
use atoll_world::{MapId, MapReleaseId, MapStore};
use serde::{Deserialize, Serialize};

use super::{GameRecord, privacy::identity};
use crate::{Assignment, Desired, Queued, invalid};

type Key = (NetworkId, InstanceId, u64, u32);
const STARTS: Table<Key, Start> = Table::new("control.game_starts", 1);
pub(super) const TABLE: &str = STARTS.name;

#[derive(Serialize, Deserialize)]
struct Start {
    node: NodeId,
    at: Timestamp,
    queued: bool,
    started: bool,
    players: HashSet<BlobId>,
    builds: HashMap<BlobId, BlobId>,
    // Older starts can still finalize their statistics. Never infer a
    // historical release from the current assignment or a channel head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    arena: Option<ArenaPin>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct ArenaPin {
    pub(super) content: ReleaseId,
    pub(super) world: MapId,
    pub(super) release: MapReleaseId,
    pub(super) manifest: BlobId,
}

fn arena_pin(
    tx: &impl ReadTransaction,
    a: &Assignment,
    manifest: &crate::Manifest,
) -> Result<Option<ArenaPin>, ApiError> {
    let Some(content) = manifest
        .content_release
        .filter(|_| manifest.distro != "dev")
    else {
        return Ok(None);
    };
    Ok(MapStore::instance_pin(tx, a.id, a.generation)?
        .filter(|pin| pin.ready)
        .map(|pin| ArenaPin {
            content,
            world: pin.map,
            release: pin.release,
            // A private lighting bake must still address the reviewed world.
            manifest: pin.source(),
        }))
}

fn key(desired: &Desired, a: &Assignment, slot: u32) -> Key {
    (desired.network.id, a.id, a.generation, slot)
}

fn begin(
    tx: &impl ReadTransaction,
    desired: &Desired,
    a: &Assignment,
    slot: u32,
    at: Timestamp,
    queued: bool,
) -> Result<Option<Start>, ApiError> {
    let manifest = desired.manifest(a.template_id, a.revision)?;
    let (Some(mut build), Some(mut pin)) = (manifest.game, manifest.game_manifest) else {
        return Ok(None);
    };
    // A development server can use a reviewed replacement on this same
    // generation. An explicit arena assignment takes priority over its default.
    if manifest.distro == "dev" {
        let selected = match desired.arena_command(a).map(|c| c.action) {
            Some(crate::ArenaAction::Game { match_id, build }) if match_id == slot => Some(build),
            _ => crate::NodeHealth {
                network_id: desired.network.id,
                node_id: a.node_id,
            }
            .latest_sample(tx)?
            .and_then(|sample| {
                sample
                    .heartbeat
                    .instances
                    .into_iter()
                    .find(|h| h.instance_id == a.id && h.generation == a.generation)
            })
            .and_then(|h| h.runtime?.dev?.build?.parse().ok()),
        };
        if let Some(selected) = selected
            && let Some(named) = desired
                .templates
                .get(&a.template_id)
                .and_then(|t| t.revisions.values().find(|m| m.game == Some(selected)))
                .and_then(|m| m.game_manifest)
        {
            build = selected;
            pin = named;
        }
    }
    Ok(Some(Start {
        node: a.node_id,
        at,
        queued,
        started: queued,
        players: HashSet::new(),
        builds: HashMap::from([(build, pin)]),
        arena: arena_pin(tx, a, manifest)?,
    }))
}

pub(crate) fn queue(
    tx: &mut WriteTx,
    desired: &Desired,
    a: &Assignment,
    slot: u32,
    at: Timestamp,
    players: impl Iterator<Item = PlayerId>,
) -> Result<(), ApiError> {
    if let Some(mut start) = begin(tx, desired, a, slot, at, true)? {
        start
            .players
            .extend(players.map(|id| identity(desired.network.id, id)));
        tx.put(STARTS, &key(desired, a, slot), &start, None)?;
    }
    Ok(())
}

pub(crate) fn known(tx: &impl ReadTransaction, key: Key) -> Result<bool, ApiError> {
    Ok(tx.get(STARTS, &key)?.is_some())
}

pub(crate) fn console(
    tx: &mut WriteTx,
    desired: &Desired,
    id: InstanceId,
    line: &Queued,
) -> Result<(), ApiError> {
    let mut words = line.command.split_whitespace();
    let (Some("game"), Some(verb @ ("place" | "start")), Some(slot)) = (
        words.next(),
        words.next(),
        words.next().and_then(|s| s.parse::<u32>().ok()),
    ) else {
        return Ok(());
    };
    let Some(a) = desired
        .assignments
        .get(&id)
        .filter(|a| a.generation == line.generation)
    else {
        return Ok(());
    };
    let key = key(desired, a, slot);
    if crate::queues::load(tx, key.0)?.protected(id, line.generation, Some(slot)) {
        return Ok(());
    }
    let mut start = match tx.get(STARTS, &key)? {
        Some(row) if row.value.queued => return Ok(()),
        Some(row) => row.value,
        None => {
            let Some(start) = begin(tx, desired, a, slot, line.accepted_at, false)? else {
                return Ok(());
            };
            start
        }
    };
    if verb == "place" {
        for word in words {
            let Ok(player) = word.parse() else {
                break;
            };
            if start.players.len() < super::RESULT_PLACEMENTS {
                start.players.insert(identity(key.0, player));
            }
        }
    } else {
        if !start.started {
            // A live rollout may have happened since the first placement.
            start.arena = arena_pin(tx, a, desired.manifest(a.template_id, a.revision)?)?;
        }
        start.started = true;
    }
    start.at = line.accepted_at;
    tx.put(STARTS, &key, &start, None)?;
    Ok(())
}

// Only an accepted restart changes the build of an existing development
// match. Its preceding round can still arrive from the same outbox.
pub(crate) fn reload(
    tx: &mut WriteTx,
    desired: &Desired,
    sample: &crate::HealthSample,
) -> Result<(), ApiError> {
    for h in &sample.heartbeat.instances {
        let Some(dev) = h
            .runtime
            .as_ref()
            .and_then(|r| r.dev.as_ref())
            .filter(|d| d.accepted)
        else {
            continue;
        };
        let Some(a) = desired
            .assignments
            .get(&h.instance_id)
            .filter(|a| a.generation == h.generation)
        else {
            continue;
        };
        let Some(command) = desired
            .dev_command(a)
            .filter(|c| c.sequence == dev.sequence)
        else {
            continue;
        };
        let crate::DevAction::Reload {
            build,
            manifest,
            restart: Some(review),
        } = command.action
        else {
            continue;
        };
        let key = key(desired, a, review.guest.match_id);
        if let Some(mut row) = tx.get(STARTS, &key)?
            && !row.value.queued
            && !row.value.builds.contains_key(&build)
        {
            row.value.builds.insert(build, manifest);
            row.value.at = sample.at;
            tx.put(STARTS, &key, &row.value, Some(row.version))?;
        }
    }
    Ok(())
}

pub(super) fn check(
    tx: &impl ReadTransaction,
    key: Key,
    node: NodeId,
    record: &GameRecord,
    now: Timestamp,
) -> Result<(BlobId, Option<ArenaPin>), ApiError> {
    let stored = tx.get(STARTS, &key)?;
    if stored.is_none()
        && record.round == 1
        && crate::queues::load(tx, key.0)?.awaiting_start_record(key.1, key.2, key.3, now)
    {
        return Err(ApiError::new(
            atoll_types::ErrorCode::Unavailable,
            "Waiting for the queue to restore this round's start record",
        ));
    }
    let Some(start) = stored
        .map(|row| row.value)
        .filter(|s| s.node == node && s.started && (!s.queued || record.round == 1))
    else {
        return Err(invalid(
            "records",
            "Report a round started on this arena generation",
        ));
    };
    let member = |id| start.players.contains(&identity(key.0, id));
    if !record
        .placements
        .iter()
        .map(|p| &p.player)
        .chain(record.stats.iter().map(|s| &s.player))
        .all(|id| id.parse().is_ok_and(member))
        || record.winner_player.is_some_and(|id| !member(id))
    {
        return Err(invalid(
            "records",
            "Report only players placed in this match",
        ));
    }
    record
        .digest
        .parse::<BlobId>()
        .ok()
        .and_then(|build| start.builds.get(&build).copied())
        .map(|pin| (pin, start.arena))
        .ok_or_else(|| invalid("records", "Report the build assigned to this match"))
}

// A queued slot can yield just one result. A negative Start acknowledgement
// also retires its authorization, unlike a late or lost heartbeat.
pub(crate) fn retire_queue(tx: &mut WriteTx, key: Key) -> Result<(), ApiError> {
    if let Some(row) = tx.get(STARTS, &key)?
        && row.value.queued
    {
        tx.delete(STARTS, &key, Some(row.version))?;
    }
    Ok(())
}

pub(super) fn contains(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerId,
) -> Result<bool, ApiError> {
    let selector = identity(network, player);
    let mut found = false;
    tx.visit(STARTS, |key, row| {
        found |= key.0 == network && row.value.players.contains(&selector);
        Ok(())
    })?;
    Ok(found)
}

pub(super) fn erase(
    tx: &mut WriteTx,
    network: NetworkId,
    selectors: &[BlobId],
) -> Result<(), ApiError> {
    let mut changes = Vec::new();
    tx.visit(STARTS, |key, mut row| {
        if key.0 == network {
            let before = row.value.players.len();
            row.value.players.retain(|p| !selectors.contains(p));
            if row.value.players.len() != before {
                changes.push((key, row));
            }
        }
        Ok(())
    })?;
    for (key, row) in changes {
        tx.put(STARTS, &key, &row.value, Some(row.version))?;
    }
    Ok(())
}

pub(super) fn expired(
    tx: &impl ReadTransaction,
    cutoff: Timestamp,
) -> Result<Vec<(Key, u64)>, ApiError> {
    let mut expired = Vec::new();
    tx.visit(STARTS, |key, row| {
        if row.value.at <= cutoff {
            expired.push((key, row.version));
        }
        Ok(())
    })?;
    Ok(expired)
}

pub(super) fn retain(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize, ApiError> {
    let expired = expired(tx, cutoff)?;
    for (key, version) in &expired {
        tx.delete(STARTS, key, Some(*version))?;
    }
    Ok(expired.len())
}
