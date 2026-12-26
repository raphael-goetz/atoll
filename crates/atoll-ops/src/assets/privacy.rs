//! An uploader and the file name supplied by their device are attribution.
//! Editing those fields leaves the library's index, bytes and bindings intact.

use atoll_store::{ReadTransaction, WriteTransaction, WriteTx};
use atoll_types::{ApiError, Timestamp};
use serde_json::{Value, json};

use super::{AssetEntry, ENTRIES};

/// The index has only the published binding, format and byte count.
pub const TABLES: &[&str] = &[ENTRIES.name];

const UNASSIGNED: &str = "unassigned";

fn unlink(entry: &mut AssetEntry) {
    entry.registered_by = UNASSIGNED.into();
    entry.file_name = None;
}

/// Reading a file from the library does not grant access to another
/// contributor's account identifier or the file name on their machine.
pub(super) fn for_reader(mut entry: AssetEntry, reader: &str) -> AssetEntry {
    if entry.registered_by != reader {
        unlink(&mut entry);
    }
    entry
}

/// Find every matching asset, including expired and embedded registrations.
pub fn discover(tx: &impl ReadTransaction, actors: &[String]) -> Result<bool, ApiError> {
    let mut found = false;
    tx.visit(ENTRIES, |_, row| {
        found |= actors.contains(&row.value.registered_by);
        Ok(())
    })?;
    Ok(found)
}

/// Exclude names, content, asset paths, digests and validation findings.
pub fn export(
    tx: &impl ReadTransaction,
    actors: &[String],
    cutoff: Timestamp,
) -> Result<Vec<Value>, ApiError> {
    let mut rows = Vec::new();
    tx.visit(ENTRIES, |_, row| {
        let entry = row.value;
        if entry.registered_at > cutoff && actors.contains(&entry.registered_by) {
            rows.push(
                json!({"at": entry.registered_at, "use": entry.used_as, "bytes": entry.size}),
            );
        }
        Ok(())
    })?;
    Ok(rows)
}

fn scrub(tx: &mut WriteTx, selected: impl Fn(&AssetEntry) -> bool) -> Result<usize, ApiError> {
    let mut keys = Vec::new();
    tx.visit(ENTRIES, |key, row| {
        if selected(&row.value) {
            keys.push(key);
        }
        Ok(())
    })?;
    for key in &keys {
        if let Some(mut row) = tx.get(ENTRIES, key)? {
            unlink(&mut row.value);
            tx.put(ENTRIES, key, &row.value, Some(row.version))?;
        }
    }
    Ok(keys.len())
}

/// Unlink the registrant across all networks of this installation.
pub fn erase(tx: &mut WriteTx, actors: &[String]) -> Result<(), ApiError> {
    scrub(tx, |entry| actors.contains(&entry.registered_by))?;
    Ok(())
}

fn due(entry: &AssetEntry, cutoff: Timestamp) -> bool {
    entry.registered_at <= cutoff
        && (entry.registered_by != UNASSIGNED || entry.file_name.is_some())
}

/// Count only records with attribution left to clear.
pub fn expired(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize, ApiError> {
    let mut count = 0;
    tx.visit(ENTRIES, |_, row| {
        count += usize::from(due(&row.value, cutoff));
        Ok(())
    })?;
    Ok(count)
}

/// Drop attribution at the audit cutoff.
pub fn retain(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize, ApiError> {
    scrub(tx, |entry| due(entry, cutoff))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{
        AssetKind, AssetMetadata, AssetUse, INDEX, Index, find, insert, library_hashes,
    };
    use atoll_store::{Storage, Store};
    use atoll_types::{AccountId, NetworkId};
    use std::time::Duration;

    #[test]
    fn erasing_an_uploader_keeps_library_bindings_and_other_registrants() -> atoll_store::Result<()>
    {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let own = [AccountId::generate().to_string()];
        let other = [AccountId::generate().to_string()];
        let at = Timestamp::now();
        let earlier = at.checked_sub(Duration::from_secs(1)).unwrap();
        let hash = store.blobs().put(b"shared")?;
        let asset = |who: &str| AssetEntry {
            path: "demo:shared.schem".into(),
            hash,
            kind: AssetKind::Schematic,
            used_as: AssetUse::Schematic,
            size: 6,
            metadata: AssetMetadata::Schematic {
                size: [1; 3],
                data_version: 1,
            },
            findings: Vec::new(),
            textures: Vec::new(),
            file_name: Some("private.schem".into()),
            registered_at: at,
            registered_by: who.into(),
        };
        let scopes = [
            NetworkId::generate(),
            NetworkId::generate(),
            NetworkId::generate(),
        ]
        .map(|id| format!("network:{id}"));
        store.write(|tx| {
            for (scope, actor) in scopes.iter().zip([&own[0], &own[0], &other[0]]) {
                let mut index = Index::default();
                insert(tx, scope, &mut index, &asset(actor), false)?;
                tx.put(INDEX, scope.as_str(), &index, None)?;
            }
            assert!(discover(tx, &own)?);
            let archive = export(tx, &own, earlier)?;
            assert_eq!(archive.len(), 2);
            let text = json!(archive).to_string();
            assert!(
                !text.contains("private") && !text.contains("demo") && !text.contains(&other[0])
            );
            assert!(export(tx, &own, at)?.is_empty());
            assert_eq!(expired(tx, at)?, 3);
            erase(tx, &own)?;
            erase(tx, &own)?;
            assert!(!discover(tx, &own)? && discover(tx, &other)?);
            for scope in &scopes {
                assert!(library_hashes(tx, scope)?.contains(&hash));
            }
            let entry = find(tx, &scopes[0], None, Some(hash))?;
            assert!(entry.file_name.is_none() && entry.registered_by == UNASSIGNED);
            let preserved = find(tx, &scopes[2], None, Some(hash))?;
            assert!(for_reader(preserved.clone(), &other[0]).file_name.is_some());
            let public = for_reader(preserved, &own[0]);
            assert!(public.file_name.is_none() && public.registered_by == UNASSIGNED);
            assert_eq!(expired(tx, at)?, 1);
            assert_eq!(retain(tx, earlier)?, 0);
            assert_eq!(retain(tx, at)?, 1);
            assert_eq!(retain(tx, at)?, 0);
            assert!(!discover(tx, &other)?);
            Ok(())
        })
    }
}
