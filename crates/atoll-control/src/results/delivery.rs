//! A notice names a stored result. Never copy a roster, summary, player
//! selector or other personal data into the permanent outbox.

use std::collections::BTreeSet;

use atoll_kraken::{Kraken, RevisionMetadata, builtin};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId, PlayerId};
use atoll_world::{MapId, MapReleaseId};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{RESULTS, RoundEnd, StoredResult, starts::ArenaPin};
use crate::settlement::{Evidence, Trigger};

/// Private outbox topic for the host's network worker.
pub const ROUND_CONFIRMED: &str = "parts.round.confirmed";

/// Durable lookup key. A notice alone grants no authority to settle a result.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RoundNotice {
    /// Network that accepted the report.
    pub network: NetworkId,
    /// Opaque reference to this exact sealed round.
    pub digest: BlobId,
}

impl RoundNotice {
    fn new(network: NetworkId, key: &str) -> Self {
        Self {
            network,
            digest: BlobId::digest(format!("round/{network}/{key}").as_bytes()),
        }
    }

    fn key(self) -> (NetworkId, BlobId) {
        (self.network, self.digest)
    }
}

#[derive(Serialize, Deserialize)]
struct Source {
    key: String,
    arena: ArenaPin,
    // The erasure path can remove the winner. Never reclassify that as a draw.
    decided: bool,
}

const SOURCES: Table<(NetworkId, BlobId), Source> = Table::new("control.round_sources", 1);
pub(super) const TABLE: &str = SOURCES.name;

fn occurrence(row: &StoredResult) -> Option<u64> {
    let record = &row.record;
    if row.development
        || record.origin() != Some((row.instance_id, row.generation))
        || record.sealed_at? > row.recorded_at
        || record.result_at > record.sealed_at
        || record.winner.is_some() != record.winner_player.is_some()
    {
        // A team name, a place or a free-form summary cannot prove who won.
        return None;
    }
    let at = match record.outcome {
        RoundEnd::Finished => record.result_at?,
        RoundEnd::Aborted if record.winner.is_none() => record.sealed_at?,
        RoundEnd::Aborted => return None,
    };
    u64::try_from(at.into_jiff().as_millisecond()).ok()
}

pub(super) fn capture(
    tx: &mut WriteTx,
    network: NetworkId,
    row: &StoredResult,
    arena: ArenaPin,
) -> atoll_store::Result<()> {
    let record = &row.record;
    if occurrence(row).is_none()
        || (record.winner_player.is_none()
            && record.placements.is_empty()
            && record.stats.is_empty())
    {
        return Ok(());
    }
    let notice = RoundNotice::new(network, &record.key);
    let source = Source {
        key: record.key.clone(),
        arena,
        decided: record.winner_player.is_some(),
    };
    tx.put(SOURCES, &notice.key(), &source, Some(0))?;
    tx.append(ROUND_CONFIRMED, notice)?;
    Ok(())
}

pub(super) fn retire(tx: &mut WriteTx, network: NetworkId, key: &str) -> atoll_store::Result<()> {
    tx.delete(SOURCES, &RoundNotice::new(network, key).key(), None)?;
    Ok(())
}

/// One verified subject. Resolve the player's network reference before
/// constructing the guest delivery. Do not serialize the server identity.
#[derive(Clone)]
pub struct ConfirmedRound {
    /// Player already checked against the roster of the original start.
    pub player: PlayerId,
    /// The notice which led to this delivery.
    pub notice: RoundNotice,
    /// Public event and host evidence, without any roster fields.
    pub event: Trigger,
    // Keep the map selection and its provenance private. Callers cannot
    // construct this from an operation body or supply a different map.
    checked: Checked,
}

#[derive(Clone, Copy)]
struct Checked {
    notice: RoundNotice,
    player: PlayerId,
    map: ContentId,
    game: Option<ContentId>,
    versions: (u64, u64),
}

struct Round {
    row: StoredResult,
    arena: ArenaPin,
    occurred_at: u64,
    versions: (u64, u64),
}

fn load(tx: &impl ReadTransaction, notice: RoundNotice) -> atoll_store::Result<Option<Round>> {
    let Some(source) = tx.get(SOURCES, &notice.key())? else {
        return Ok(None);
    };
    let Some(result) = tx.get(RESULTS, &(notice.network, source.value.key))? else {
        return Ok(None);
    };
    let record = &result.value.record;
    if notice != RoundNotice::new(notice.network, &record.key)
        || source.value.decided != record.winner_player.is_some()
    {
        return Ok(None);
    }
    Ok(occurrence(&result.value).map(|occurred_at| Round {
        row: result.value,
        arena: source.value.arena,
        occurred_at,
        versions: (source.version, result.version),
    }))
}

// Only fields from the trusted map importer, verified against the exact
// publication and component. Neither world names nor the order of the
// definitions in a release can select a map.
#[derive(Deserialize)]
struct Projection {
    world: MapId,
    release: MapReleaseId,
    manifest: BlobId,
    /// Missing on the map of a lobby, where no round ends.
    component: Option<BlobId>,
}

fn projected_map<'a>(
    store: &Store,
    round: &Round,
    entries: impl Iterator<Item = &'a RevisionMetadata>,
) -> Result<Option<ContentId>, ApiError> {
    let mut matched = None;
    let mut remaining = 4 * 1024 * 1024_u64;
    let pin = round.arena;
    let maps = entries.filter(|item| item.schema == builtin::MAP && !item.tombstone);
    for (index, item) in maps.enumerate() {
        // Same ceiling as the service definition graph. Never truncate this
        // search and silently miss a second matching projection.
        if index >= 1024 || item.schema_version > builtin::MAP_VERSION {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "The map list is too large or uses an unknown version",
            ));
        }
        let bytes = store
            .blobs()
            .clone()
            .with_max_bytes(remaining)
            .get(item.digest)
            .map_err(atoll_store::Error::from)?;
        remaining -= bytes.len() as u64;
        if BlobId::digest(&bytes) != item.digest {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "Restore the reviewed map definition",
            ));
        }
        let map: Projection = serde_json::from_slice(&bytes).map_err(atoll_store::Error::from)?;
        if map.world != pin.world
            || map.release != pin.release
            || map.manifest != pin.manifest
            || map
                .component
                .is_none_or(|component| component.to_string() != round.row.record.digest)
        {
            continue;
        }
        if matched.replace(item.id).is_some() {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "More than one map entry names this arena release",
            ));
        }
    }
    Ok(matched)
}

#[derive(Deserialize)]
struct Program {
    component: BlobId,
}

/// The entry of the game that was played on this map. Without one, or with
/// two that run the same program there, the event names no game.
fn projected_game<'a>(
    store: &Store,
    round: &Round,
    map: ContentId,
    entries: impl Iterator<Item = &'a RevisionMetadata>,
) -> Result<Option<ContentId>, ApiError> {
    let on_map = |item: &&RevisionMetadata| {
        item.schema == builtin::GAME
            && !item.tombstone
            && item.dependencies.iter().any(|edge| edge.id == map)
    };
    let mut matched = None;
    // One map has a handful of games. More of them name none.
    for (index, item) in entries.filter(on_map).enumerate() {
        let bytes = store.blobs().get(item.digest);
        let bytes = bytes.map_err(atoll_store::Error::from)?;
        let game: Program = serde_json::from_slice(&bytes).map_err(atoll_store::Error::from)?;
        if game.component.to_string() != round.row.record.digest {
            continue;
        }
        if index >= 64 || matched.replace(item.id).is_some() {
            return Ok(None);
        }
    }
    Ok(matched)
}

impl Round {
    fn players(&self) -> BTreeSet<PlayerId> {
        let record = &self.row.record;
        record
            .placements
            .iter()
            .map(|p| &p.player)
            .chain(record.stats.iter().map(|s| &s.player))
            .filter_map(|id| id.parse().ok())
            .chain(record.winner_player)
            .collect()
    }

    fn trigger(&self, checked: Checked) -> Trigger {
        let record = &self.row.record;
        let outcome = match (record.outcome, record.winner_player) {
            (RoundEnd::Aborted, _) => "aborted",
            (_, Some(id)) if id == checked.player => "win",
            (_, Some(_)) => "loss",
            (_, None) => "draw",
        };
        let id = BlobId::digest(
            format!("participant/{}/{}", checked.notice.digest, checked.player).as_bytes(),
        );
        let mut body = json!({"map": checked.map, "outcome": outcome});
        if let Some(game) = checked.game {
            body["game"] = json!(game);
        }
        Trigger {
            id: id.to_string(),
            kind: "atoll.round.confirmed".into(),
            version: 1,
            source: self.row.instance_id.to_string(),
            occurred_at: self.occurred_at,
            body,
            proof: Some(Evidence {
                kind: "atoll.round.result".into(),
                version: 1,
                body: json!({
                    "game": record.game, "match": record.match_id,
                    "instance": self.row.instance_id, "generation": self.row.generation,
                    "round": record.round, "release": self.arena.content,
                }),
            }),
        }
    }

    fn deliveries(
        &self,
        notice: RoundNotice,
        (map, game): (ContentId, Option<ContentId>),
    ) -> Vec<ConfirmedRound> {
        self.players()
            .into_iter()
            .map(|player| {
                let checked = Checked {
                    notice,
                    player,
                    map,
                    game,
                    versions: self.versions,
                };
                ConfirmedRound {
                    player,
                    notice,
                    event: self.trigger(checked),
                    checked,
                }
            })
            .collect()
    }
}

/// Reconstruct one trigger per participant on a blocking worker, outside
/// the writer. An expired result or an arena with no matching published
/// definition has no deliverable event. Never fall back to a later release.
pub fn round_deliveries(
    store: &Store,
    notice: RoundNotice,
) -> Result<Vec<ConfirmedRound>, ApiError> {
    let Some(round) = store.read(|tx| load(tx, notice))? else {
        return Ok(Vec::new());
    };
    let release = Kraken::new(store.clone(), notice.network).release(round.arena.content)?;
    let Some(map) = projected_map(store, &round, release.content.values())? else {
        return Ok(Vec::new());
    };
    let game = projected_game(store, &round, map, release.content.values())?;
    Ok(round.deliveries(notice, (map, game)))
}

/// Recheck the sealed result, subject and every supplied event field in
/// the transaction that consumes this evidence. No file reads in the writer.
pub fn verify_round(tx: &impl ReadTransaction, round: &ConfirmedRound) -> Result<(), ApiError> {
    let checked = round.checked;
    if round.notice == checked.notice
        && round.player == checked.player
        && let Some(current) = load(tx, checked.notice)?
        && current.versions == checked.versions
        && current.players().contains(&checked.player)
        && current.trigger(checked) == round.event
    {
        return Ok(());
    }
    Err(crate::conflict("This round changed or expired"))
}

#[cfg(test)]
mod tests;
