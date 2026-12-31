use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, hash_map::Entry};

use atoll_store::{BlobId, ReadTransaction, Result, Table, WriteTransaction};
use atoll_types::{ApiError, ContentId, Cursor, ErrorCode, NetworkId, Page};
use serde_json::json;

use crate::{
    ContentKey, ListFilter, RevisionMetadata, Schema, index,
    schema::{ReferenceProblems, invalid},
};

pub(crate) const SCHEMAS: Table<(NetworkId, String, u32), Schema> = Table::new("kraken.schemas", 1);
pub(crate) const KEYS: Table<(NetworkId, ContentKey), ContentId> = Table::new("kraken.keys", 1);
pub(crate) const HEADS: Table<(NetworkId, ContentId), u64> = Table::new("kraken.heads", 1);
pub(crate) const REVISIONS: Table<(NetworkId, ContentId, u64), RevisionMetadata> =
    Table::new("kraken.revisions", 1);
pub(crate) const BLOBS: Table<(NetworkId, Option<BlobId>), Option<BlobId>> =
    Table::new("kraken.blobs", 1);

pub(crate) enum Change {
    Created,
    Updated,
    Renamed(ContentKey),
    Deleted,
}

pub(crate) fn lookup(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: ContentId,
    revision: Option<u64>,
) -> Result<Option<RevisionMetadata>> {
    let revision = match revision {
        Some(number) => number,
        None => {
            let Some(head) = tx.get(HEADS, &(network, id))? else {
                return Ok(None);
            };
            head.value
        }
    };
    Ok(tx
        .get(REVISIONS, &(network, id, revision))?
        .map(|row| row.value))
}

fn missing_revision() -> ApiError {
    ApiError::new(ErrorCode::Internal, "missing indexed Kraken revision")
}

pub(crate) fn list(
    tx: &impl ReadTransaction,
    network: NetworkId,
    filter: &ListFilter,
    limit: usize,
    cursor: Option<&Cursor>,
) -> Result<Page<RevisionMetadata>> {
    let page = index::page(tx, network, filter, limit, cursor)?;
    let mut items = Vec::with_capacity(page.items.len());
    for id in page.items {
        items.push(lookup(tx, network, id, None)?.ok_or_else(missing_revision)?);
    }
    Ok(Page {
        items,
        next_cursor: page.next_cursor,
    })
}

pub(crate) fn history(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: ContentId,
    limit: usize,
    cursor: Option<&Cursor>,
) -> Result<Page<RevisionMetadata>> {
    let head = tx
        .get(HEADS, &(network, id))?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown content ID"))?
        .value;
    let mut next = head;
    if let Some(cursor) = cursor {
        let bad_cursor = || invalid("invalid history cursor");
        let (owner, item, number): (NetworkId, ContentId, u64) =
            serde_json::from_str(cursor.as_str()).map_err(|_| bad_cursor())?;
        if owner != network || item != id || !(1..=head).contains(&number) {
            return Err(bad_cursor().into());
        }
        next = number;
    }
    let mut items = Vec::with_capacity(limit);
    // Collection can leave gaps between older retained pins. Advance the
    // cursor to the next existing row without rewriting immutable parents.
    while next > 0 {
        if let Some(row) = lookup(tx, network, id, Some(next))? {
            if items.len() == limit {
                break;
            }
            items.push(row);
        } else if next == head {
            return Err(missing_revision().into());
        }
        next -= 1;
    }
    let next_cursor = if next > 0 {
        Some(Cursor::new(serde_json::to_string(&(network, id, next))?))
    } else {
        None
    };
    Ok(Page { items, next_cursor })
}

pub(crate) fn check_expected(expected: u64, actual: u64) -> crate::Result<()> {
    if actual != expected {
        let mut error = ApiError::new(ErrorCode::Conflict, "content revision changed");
        error.details = json!({ "expected": expected, "actual": actual });
        return Err(error);
    }
    Ok(())
}

// The existing graph is acyclic. Only an edge back to the proposed identity
// can create a cycle. Inspect each reachable subgraph once, without recursion.
pub(crate) fn check_dependencies(
    tx: &impl ReadTransaction,
    network: NetworkId,
    entry: &RevisionMetadata,
    proposed: &BTreeMap<ContentId, RevisionMetadata>,
) -> Result<()> {
    let mut issues = ReferenceProblems::default();
    check_edges(
        tx,
        network,
        entry.id,
        entry.parent.is_some(),
        &entry.dependencies,
        proposed,
        &mut issues,
    )?;
    Ok(issues.finish()?)
}

pub(crate) fn check_edges(
    tx: &impl ReadTransaction,
    network: NetworkId,
    source: ContentId,
    updating: bool,
    edges: &[crate::Dependency],
    proposed: &BTreeMap<ContentId, RevisionMetadata>,
    issues: &mut ReferenceProblems,
) -> Result<()> {
    let mut visited = HashMap::new();
    for edge in edges {
        let mut pending = vec![edge.id];
        while let Some(id) = pending.pop() {
            if id == source {
                issues.add(source, &edge.path, "would create a cycle");
                break;
            }
            let live_schema = match visited.entry(id) {
                Entry::Occupied(slot) => slot.into_mut(),
                Entry::Vacant(slot) => {
                    let target = match proposed.get(&id) {
                        Some(row) => Some(row.clone()),
                        None => lookup(tx, network, id, None)?,
                    };
                    // A newly minted ID cannot already have incoming edges.
                    slot.insert(target.filter(|target| !target.tombstone).map(|target| {
                        if updating || !proposed.is_empty() {
                            pending.extend(target.dependencies.into_iter().map(|d| d.id));
                        }
                        target.schema
                    }))
                }
            };
            // Validate every direct occurrence even when another field has
            // already reached this target with a different required type.
            if live_schema.is_none()
                || (id == edge.id && live_schema.as_deref() != Some(&edge.schema))
            {
                issues.unresolved(source, edge);
                break;
            }
        }
    }
    Ok(())
}

// One reverse membership per pair regardless of how often the author
// selected the same target. Reordering an array changes no memberships.
pub(crate) fn index_references(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    old: Option<&RevisionMetadata>,
    entry: &RevisionMetadata,
) -> Result<()> {
    let targets = |row: &RevisionMetadata| {
        row.dependencies
            .iter()
            .map(|edge| edge.id)
            .collect::<BTreeSet<_>>()
    };
    let before = old.map(targets).unwrap_or_default();
    let after = if entry.tombstone {
        BTreeSet::new()
    } else {
        targets(entry)
    };
    for &id in before.difference(&after) {
        index::remove(tx, network, &ListFilter::References(id), entry.id)?;
    }
    for &id in after.difference(&before) {
        index::insert(tx, network, &ListFilter::References(id), entry.id)?;
    }
    Ok(())
}

// Inspect the whole overlay before the writer starts materializing it. An
// edit can unlink a target and retire it together in either insertion order.
pub(crate) fn check_retirement(
    tx: &impl ReadTransaction,
    network: NetworkId,
    target: ContentId,
    proposed: &BTreeMap<ContentId, RevisionMetadata>,
) -> Result<()> {
    let check = |row: &RevisionMetadata| -> crate::Result<()> {
        if row.tombstone || row.id == target {
            return Ok(());
        }
        let mut issues = ReferenceProblems::default();
        for edge in row.dependencies.iter().filter(|edge| edge.id == target) {
            issues.add(row.id, &edge.path, "still uses this entry");
        }
        issues.finish().map_err(|mut error| {
            error.code = ErrorCode::Conflict;
            error.message = format!(
                "Remove the link from {} before retiring this entry. {}",
                row.key, error.message
            );
            error
        })
    };
    for row in proposed.values() {
        check(row)?;
    }
    // At most proposed.len() heads can have a different set of references.
    // One further member is enough to witness an unchanged dependency.
    let incoming = index::page(
        tx,
        network,
        &ListFilter::References(target),
        proposed.len() + 1,
        None,
    )?;
    for id in incoming.items {
        if !proposed.contains_key(&id) {
            let row = lookup(tx, network, id, None)?.ok_or_else(missing_revision)?;
            check(&row)?;
        }
    }
    Ok(())
}

// The store offers point lookups. Keep one link per distinct retained payload
// so collection can enumerate roots without knowing every key or retired ID.
pub(crate) fn retain(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    digest: BlobId,
) -> Result<()> {
    let key = (network, Some(digest));
    if tx.get(BLOBS, &key)?.is_none() {
        let head = (network, None);
        let previous = tx.get(BLOBS, &head)?.and_then(|row| row.value);
        tx.put(BLOBS, &key, &previous, Some(0))?;
        tx.put(BLOBS, &head, &Some(digest), None)?;
    }
    Ok(())
}

pub(crate) fn retained_blobs(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<HashSet<BlobId>> {
    let mut roots = HashSet::new();
    let mut next = tx.get(BLOBS, &(network, None))?.and_then(|row| row.value);
    while let Some(digest) = next {
        if !roots.insert(digest) {
            return Err(ApiError::new(ErrorCode::Internal, "cycle in Kraken blob index").into());
        }
        next = tx
            .get(BLOBS, &(network, Some(digest)))?
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "incomplete Kraken blob index"))?
            .value;
    }
    Ok(roots)
}

/// The only content mutation path. Head checks, graph resolution, both
/// indexes, revision insertion and the outbox share the same writer.
pub(crate) fn append(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    entry: &RevisionMetadata,
    change: Change,
) -> Result<()> {
    append_proposed(tx, network, entry, change, &BTreeMap::new())
}

/// Check a group of new revisions against its final graph independent of
/// insertion order, including references between newly proposed entries.
pub(crate) fn append_proposed(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    entry: &RevisionMetadata,
    change: Change,
    proposed: &BTreeMap<ContentId, RevisionMetadata>,
) -> Result<()> {
    crate::builtin::check_key(entry)?;
    let id = entry.id;
    let head = tx.get(HEADS, &(network, id))?;
    check_expected(
        entry.parent.unwrap_or(0),
        head.as_ref().map_or(0, |row| row.value),
    )?;
    crate::parts::ownership::writable(tx, network, &entry.schema, id)?;
    let previous = if let Some(head) = &head {
        let previous = lookup(tx, network, id, Some(head.value))?.ok_or_else(missing_revision)?;
        if previous.tombstone {
            return Err(ApiError::new(ErrorCode::Conflict, "content is retired").into());
        }
        Some(previous)
    } else {
        crate::retention::track(tx, network, crate::retention::Item::Content(id))?;
        None
    };
    if previous
        .as_ref()
        .is_none_or(|old| old.schema_version != entry.schema_version)
    {
        crate::parts::check_active(tx, network, &entry.schema, entry.schema_version)?;
    }
    if entry.tombstone {
        check_retirement(tx, network, id, proposed)?;
    }
    if matches!(change, Change::Created | Change::Updated)
        || (!entry.tombstone && !proposed.is_empty())
    {
        check_dependencies(tx, network, entry, proposed)?;
        retain(tx, network, entry.digest)?;
    }

    index_references(tx, network, previous.as_ref(), entry)?;
    let schema = ListFilter::Schema(entry.schema.clone());
    let namespace = ListFilter::Namespace(entry.key.namespace().to_owned());
    let topic = match change {
        Change::Created => {
            tx.put(KEYS, &(network, entry.key.clone()), &id, Some(0))?;
            index::insert(tx, network, &schema, id)?;
            index::insert(tx, network, &namespace, id)?;
            "kraken.content.created"
        }
        Change::Updated => "kraken.content.updated",
        Change::Renamed(old) => {
            tx.put(KEYS, &(network, entry.key.clone()), &id, Some(0))?;
            if old.namespace() != entry.key.namespace() {
                let previous = ListFilter::Namespace(old.namespace().to_owned());
                index::remove(tx, network, &previous, id)?;
                index::insert(tx, network, &namespace, id)?;
            }
            tx.delete(KEYS, &(network, old), None)?;
            "kraken.content.renamed"
        }
        Change::Deleted => {
            if let Some(old) = &previous
                && old.key != entry.key
            {
                tx.put(KEYS, &(network, entry.key.clone()), &id, Some(0))?;
                tx.delete(KEYS, &(network, old.key.clone()), None)?;
            }
            index::remove(tx, network, &schema, id)?;
            index::remove(tx, network, &namespace, id)?;
            "kraken.content.deleted"
        }
    };
    tx.put(REVISIONS, &(network, id, entry.revision), entry, Some(0))?;
    tx.put(crate::operations::SEARCH_VERSION, &network, &(), None)?;
    tx.put(
        HEADS,
        &(network, id),
        &entry.revision,
        Some(head.map_or(0, |row| row.version)),
    )?;
    tx.append(
        topic,
        json!({
            "network": network,
            "id": id,
            "revision": entry.revision,
            "schema": entry.schema,
            "schema_version": entry.schema_version,
            "digest": entry.digest,
        }),
    )?;
    Ok(())
}
