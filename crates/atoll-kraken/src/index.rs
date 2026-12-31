//! Current members in order of entry into a schema, namespace or reverse
//! reference list. Each list
//! has one header at the `None` key, with the tail in `prev` and head in `next`.
//! Updating that row on every membership change invalidates old cursors,
//! including when an item leaves a namespace and later returns to its tail.

use atoll_store::{
    ReadTransaction, Result, Reversibility, StoreMigration, Table, WriteTransaction,
};
use atoll_types::{ApiError, ContentId, Cursor, ErrorCode, NetworkId, Page};
use serde::{Deserialize, Serialize};

/// Exact scope for listing live content in one network.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListFilter {
    /// Members of this schema across all schema versions.
    Schema(String),
    /// Members of this namespace across all schemas.
    Namespace(String),
    /// Live heads that refer to this permanent ID, once per source entry.
    References(ContentId),
}

#[derive(Default, Deserialize, Serialize)]
struct Links {
    prev: Option<ContentId>,
    next: Option<ContentId>,
}

type Key = (NetworkId, ListFilter, Option<ContentId>);
const MEMBERS: Table<Key, Links> = Table::new("kraken.members", 1);

#[derive(Serialize, Deserialize)]
struct Progress {
    networks: Vec<NetworkId>,
    after: Option<ContentId>,
}

/// Populate reverse references before a host can edit a pre-index store.
/// A previous binary would leave the index stale on its next edit.
pub const REFERENCE_INDEX: StoreMigration = StoreMigration {
    id: "kraken.reverse-references-v1",
    summary: "Index references from existing Kraken entries in each network",
    reversibility: Reversibility::RequiresRestore,
    batch: |tx, cursor| {
        use crate::storage::{HEADS, lookup};
        use std::{collections::BTreeSet, ops::ControlFlow};

        let mut progress = match cursor {
            Some(cursor) => serde_json::from_value(cursor)?,
            None => {
                let mut networks = Vec::new();
                tx.visit(HEADS, |(network, _), _| {
                    if networks.last() != Some(&network) {
                        networks.push(network);
                    }
                    Ok(())
                })?;
                Progress {
                    networks,
                    after: None,
                }
            }
        };
        let Some(&network) = progress.networks.last() else {
            return Ok(None);
        };
        let mut heads = Vec::new();
        let after = progress.after.take();
        tx.visit_group_from(HEADS, &network, after.as_ref(), |id, row| {
            if Some(id) != after {
                heads.push((id, row.value));
            }
            Ok(if heads.len() < 100 {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            })
        })?;
        if heads.len() < 100 {
            progress.networks.pop();
        } else {
            progress.after = heads.last().map(|(id, _)| *id);
        }
        for (id, revision) in heads {
            let row = lookup(tx, network, id, Some(revision))?
                .ok_or(atoll_store::Error::Corrupt("missing Kraken head revision"))?;
            if row.tombstone {
                continue;
            }
            for target in row
                .dependencies
                .iter()
                .map(|edge| edge.id)
                .collect::<BTreeSet<_>>()
            {
                let filter = ListFilter::References(target);
                // Imports and stores written by a preview build may already
                // contain some of the memberships.
                if tx
                    .get(MEMBERS, &(network, filter.clone(), Some(id)))?
                    .is_none()
                {
                    insert(tx, network, &filter, id)?;
                }
            }
        }
        Ok(Some(serde_json::to_value(progress)?))
    },
};

fn links(tx: &impl ReadTransaction, key: &Key) -> Result<Links> {
    tx.get(MEMBERS, key)?
        .map(|row| row.value)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "missing Kraken index link").into())
}

fn edit(tx: &mut impl WriteTransaction, key: Key, change: impl FnOnce(&mut Links)) -> Result<()> {
    let mut row = links(tx, &key)?;
    change(&mut row);
    tx.put(MEMBERS, &key, &row, None)?;
    Ok(())
}

pub(crate) fn insert(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    filter: &ListFilter,
    id: ContentId,
) -> Result<()> {
    let key = |id| (network, filter.clone(), id);
    let mut header = tx
        .get(MEMBERS, &key(None))?
        .map(|row| row.value)
        .unwrap_or_default();
    let member = Links {
        prev: header.prev,
        next: None,
    };
    tx.put(MEMBERS, &key(Some(id)), &member, Some(0))?;
    if let Some(tail) = header.prev {
        edit(tx, key(Some(tail)), |row| row.next = Some(id))?;
    } else {
        header.next = Some(id);
    }
    header.prev = Some(id);
    tx.put(MEMBERS, &key(None), &header, None)?;
    Ok(())
}

pub(crate) fn remove(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    filter: &ListFilter,
    id: ContentId,
) -> Result<()> {
    let key = |id| (network, filter.clone(), id);
    let member = links(tx, &key(Some(id)))?;
    let mut header = links(tx, &key(None))?;
    if let Some(prev) = member.prev {
        edit(tx, key(Some(prev)), |row| row.next = member.next)?;
    } else {
        header.next = member.next;
    }
    if let Some(next) = member.next {
        edit(tx, key(Some(next)), |row| row.prev = member.prev)?;
    } else {
        header.prev = member.prev;
    }
    tx.delete(MEMBERS, &key(Some(id)), None)?;
    if header.next.is_some() {
        tx.put(MEMBERS, &key(None), &header, None)?;
    } else {
        tx.delete(MEMBERS, &key(None), None)?;
    }
    Ok(())
}

fn invalid_cursor() -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, "invalid or stale list cursor")
}

pub(crate) fn page(
    tx: &impl ReadTransaction,
    network: NetworkId,
    filter: &ListFilter,
    limit: usize,
    cursor: Option<&Cursor>,
) -> Result<Page<ContentId>> {
    let mut key = (network, filter.clone(), None);
    let header = tx.get(MEMBERS, &key)?;
    let mut next = if let Some(cursor) = cursor {
        let (owner, scope, version, id): (NetworkId, ListFilter, u64, ContentId) =
            serde_json::from_str(cursor.as_str()).map_err(|_| invalid_cursor())?;
        if owner != network
            || &scope != filter
            || header.as_ref().is_none_or(|h| h.version != version)
        {
            return Err(invalid_cursor().into());
        }
        Some(id)
    } else {
        header.as_ref().and_then(|h| h.value.next)
    };

    let mut items = Vec::new();
    while let Some(id) = next
        && items.len() < limit
    {
        key.2 = Some(id);
        next = tx
            .get(MEMBERS, &key)?
            .ok_or_else(invalid_cursor)?
            .value
            .next;
        items.push(id);
    }
    let next_cursor = match (header, next) {
        (Some(header), Some(id)) => Some(Cursor::new(serde_json::to_string(&(
            network,
            filter,
            header.version,
            id,
        ))?)),
        _ => None,
    };
    Ok(Page { items, next_cursor })
}
