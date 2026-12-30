//! A notice names a stored result. Never copy a roster, summary, player
//! selector or other personal data into the permanent outbox.

use atoll_store::{BlobId, Table, WriteTransaction, WriteTx};
use atoll_types::NetworkId;
use serde::{Deserialize, Serialize};

use super::{RoundEnd, StoredResult, starts::ArenaPin};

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

#[cfg(test)]
mod tests;
