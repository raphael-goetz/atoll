//! Marked subjects and deadlines are saved with the record. These callbacks
//! therefore work after disabling or removing a part, without loading it.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;

use super::{
    BlobId, ControlFlow, Error, NetworkId, PREFIXES, PlayerRef, RECORDS, ReadTransaction, Result,
    Timestamp, VERSIONS, Value, WriteTx,
    index::{DUE, ENROLMENTS, RELEASES, SUBJECTS, Subject, deadline, replace},
    usage::USAGE,
};
use crate::settlement::ledger;

/// The primary records, lookup indexes, retention deadlines and replay guards.
pub const TABLES: &[&str] = &[
    RECORDS.name,
    VERSIONS.name,
    PREFIXES.name,
    SUBJECTS.name,
    ENROLMENTS.name,
    RELEASES.name,
    DUE.name,
    USAGE.name,
];

/// Discover live and expired records, including record account associations.
pub fn discover(tx: &impl ReadTransaction, network: NetworkId, player: PlayerRef) -> Result<bool> {
    let mut found = false;
    tx.visit_group_prefix(SUBJECTS, &(network, player), 1, |_, _| {
        found = true;
        Ok(())
    })?;
    Ok(found)
}

/// A record with more than one subject can contain information about each
/// of them. Export only the activity metadata in that case, never the peers.
pub fn export(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    now: Timestamp,
) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    tx.visit_group(SUBJECTS, &(network, player), |id, _| {
        let index = tx
            .get(VERSIONS, &id)?
            .and_then(|row| row.value)
            .ok_or(Error::Corrupt("missing part record index"))?;
        if index.network != network || !index.subjects.contains(&player) {
            return Err(Error::Corrupt("wrong part record subject"));
        }
        let Some(address) = index.address.filter(|_| index.expires > now) else {
            return Ok(());
        };
        let row = tx
            .get(RECORDS, &address)?
            .ok_or(Error::Corrupt("missing part record"))?
            .value;
        let ((_, part, state), _) = address;
        let mut item = json!({
            "part": part,
            "state": state,
            "schema": row.schema,
            "changed_at": row.changed_at,
        });
        if index.subjects.len() == 1 {
            item["key"] = row.key;
            item["value"] = row.value;
        }
        rows.push(item);
        Ok(())
    })?;
    Ok(rows)
}

/// Arbitrary records have no guaranteed valid representation with a required
/// player missing. Remove the whole affected row and all its secondary keys.
pub fn erase(tx: &mut WriteTx, network: NetworkId, player: PlayerRef) -> Result<()> {
    let subject = (network, player);
    let mut ids = Vec::new();
    tx.visit_group(SUBJECTS, &subject, |id, _| {
        ids.push(id);
        Ok(())
    })?;
    purge(tx, &ids, Some(subject))
}

fn purge(tx: &mut WriteTx, ids: &[BlobId], subject: Option<Subject>) -> Result<()> {
    let mut accounts = BTreeMap::<NetworkId, BTreeSet<String>>::new();
    for &id in ids {
        let record = tx
            .get(VERSIONS, &id)?
            .ok_or(Error::Corrupt("missing part record version"))?;
        let index = record
            .value
            .ok_or(Error::Corrupt("missing part record index"))?;
        if let Some((network, player)) = subject
            && (index.network != network || !index.subjects.contains(&player))
        {
            return Err(Error::Corrupt("wrong part record subject"));
        }
        accounts
            .entry(index.network)
            .or_default()
            .insert(id.to_string());
        replace(tx, id, record.version, None, None, false)?;
    }
    for (network, ids) in accounts {
        ledger::privacy::erase_records(tx, network, &ids)?;
    }
    Ok(())
}

fn due(tx: &impl ReadTransaction, now: Timestamp, mut visit: impl FnMut(BlobId)) -> Result<()> {
    let end = deadline(now);
    tx.visit_group_from(DUE, &(), None, |(at, id), _| {
        if at > end {
            return Ok(ControlFlow::Break(()));
        }
        visit(id);
        Ok(ControlFlow::Continue(()))
    })
}

/// Count records and account associations due at or before this instant.
pub fn expired(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize> {
    let mut count = 0;
    due(tx, now, |_| count += 1)?;
    Ok(count)
}

/// Enforce the last write's declared retention period, even on quiet networks.
pub fn retain(tx: &mut WriteTx, now: Timestamp) -> Result<usize> {
    let mut ids = Vec::new();
    due(tx, now, |id| ids.push(id))?;
    purge(tx, &ids, None)?;
    Ok(ids.len())
}
