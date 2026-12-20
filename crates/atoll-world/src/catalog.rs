//! Scoped catalog, staged uploads and optimistic branch updates.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{BlobId, ReadTransaction, Record, Storage, Table, WriteTransaction, WriteTx};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Dependencies, Generator, MapMetadata, MapStore, Prepared, Result, WorldError, leased};

atoll_types::define_id!(MapId, "map");
atoll_types::define_id!(UploadId, "upl");

/// A map's mutable catalog entry. Branches point to immutable manifests.
/// Archived entries stay readable and retain their history.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MapRecord {
    /// Stable identity independent of display name.
    pub id: MapId,
    /// Builder-facing name.
    pub name: String,
    /// Optional grouping in the map browser.
    pub category: Option<String>,
    /// An archived map cannot be edited or leased.
    pub archived: bool,
    /// Branch names and their current BLAKE3 revision IDs.
    #[schemars(with = "BTreeMap<String, String>")]
    pub branches: BTreeMap<String, BlobId>,
}

impl MapRecord {
    /// Resolve a branch, including on an archived map.
    pub fn revision(&self, branch: &str) -> Result<BlobId> {
        self.branches
            .get(branch)
            .copied()
            .ok_or(WorldError::NotFound)
    }
}

// ReadTransaction exposes point lookups. Keep small explicit indexes for
// listing and GC so checkpointing rewrites only the affected map's record.
const MAPS: Table<(String, MapId), MapRecord> = Table::new("world.maps", 1);
const BY_SCOPE: Table<str, BTreeSet<MapId>> = Table::new("world.by_scope", 1);
const SCOPES: Table<(), BTreeSet<String>> = Table::new("world.scopes", 1);
const UPLOADS: Table<str, BTreeMap<UploadId, BlobId>> = Table::new("world.uploads", 1);

fn index_scope(tx: &mut WriteTx, scope: &str) -> Result<()> {
    let mut scopes = tx
        .get(SCOPES, &())?
        .map(|row| row.value)
        .unwrap_or_default();
    if scopes.insert(scope.to_owned()) {
        tx.put(SCOPES, &(), &scopes, None)?;
    }
    Ok(())
}

fn record(tx: &impl ReadTransaction, scope: &str, map: MapId) -> Result<Record<MapRecord>> {
    tx.get(MAPS, &(scope.to_owned(), map))?
        .ok_or(WorldError::NotFound)
}

fn editable(tx: &impl ReadTransaction, scope: &str, map: MapId) -> Result<Record<MapRecord>> {
    let row = record(tx, scope, map)?;
    if row.value.archived {
        return Err(WorldError::Conflict);
    }
    Ok(row)
}

pub(crate) fn head(
    tx: &impl ReadTransaction,
    scope: &str,
    map: MapId,
    branch: &str,
) -> Result<BlobId> {
    editable(tx, scope, map)?.value.revision(branch)
}

pub(crate) fn advance(
    tx: &mut WriteTx,
    scope: &str,
    map: MapId,
    branch: &str,
    expected: BlobId,
    next: &Prepared,
) -> Result<()> {
    let mut row = editable(tx, scope, map)?;
    let revision = row
        .value
        .branches
        .get_mut(branch)
        .ok_or(WorldError::NotFound)?;
    if *revision != expected {
        return Err(WorldError::Conflict);
    }
    next.check(tx)?;
    *revision = next.id();
    tx.put(
        MAPS,
        &(scope.to_owned(), map),
        &row.value,
        Some(row.version),
    )?;
    Ok(())
}

pub(crate) fn roots(tx: &impl ReadTransaction) -> atoll_store::Result<Vec<BlobId>> {
    let mut roots = vec![];
    if let Some(scopes) = tx.get(SCOPES, &())? {
        for scope in scopes.value {
            if let Some(uploads) = tx.get(UPLOADS, &scope)? {
                roots.extend(uploads.value.into_values());
            }
            if let Some(maps) = tx.get(BY_SCOPE, &scope)? {
                for id in maps.value {
                    roots.extend(record(tx, &scope, id)?.value.branches.into_values());
                }
            }
        }
    }
    Ok(roots)
}

fn label(name: &str, category: Option<&str>) -> Result<()> {
    for (path, text) in [("name", Some(name)), ("category", category)] {
        if let Some(text) = text
            && (text.is_empty()
                || text.len() > 128
                || text.trim() != text
                || text.contains(char::is_control))
        {
            return Err(WorldError::Invalid {
                path: path.into(),
                reason: "expected a trimmed label of 1–128 bytes without control characters",
            });
        }
    }
    Ok(())
}

impl MapStore {
    /// Pin a verified directory or ZIP import for a single scope. Only the
    /// trusted upload handler sees a filesystem path. The operation takes this
    /// opaque handle and consumes it atomically with the new catalog entry.
    pub fn stage_upload(&self, scope: &str, prepared: &Prepared) -> Result<UploadId> {
        let id = UploadId::generate();
        self.store.write(|tx| {
            prepared.check(tx)?;
            index_scope(tx, scope)?;
            let mut uploads = tx
                .get(UPLOADS, scope)?
                .map(|row| row.value)
                .unwrap_or_default();
            uploads.insert(id, prepared.id());
            tx.put(UPLOADS, scope, &uploads, None)?;
            Ok(())
        })?;
        Ok(id)
    }

    /// Drop an abandoned upload's GC pin.
    pub fn discard_upload(&self, scope: &str, id: UploadId) -> Result<()> {
        self.store.write(|tx| Ok(remove_upload(tx, scope, id)?))?;
        Ok(())
    }

    /// Insert a new map with a single main branch in the caller's transaction.
    pub fn create(
        &self,
        tx: &mut WriteTx,
        scope: &str,
        name: &str,
        category: Option<&str>,
        prepared: &Prepared,
    ) -> Result<MapRecord> {
        label(name, category)?;
        prepared.check(tx)?;
        let map = MapRecord {
            id: MapId::generate(),
            name: name.into(),
            category: category.map(String::from),
            archived: false,
            branches: BTreeMap::from([("main".into(), prepared.id())]),
        };
        index_scope(tx, scope)?;
        let mut ids = tx
            .get(BY_SCOPE, scope)?
            .map(|row| row.value)
            .unwrap_or_default();
        ids.insert(map.id);
        tx.put(BY_SCOPE, scope, &ids, None)?;
        tx.put(MAPS, &(scope.to_owned(), map.id), &map, Some(0))?;
        Ok(map)
    }

    /// List this scope's maps and all their branch heads in one snapshot.
    pub fn list(&self, scope: &str, include_archived: bool) -> Result<Vec<MapRecord>> {
        Ok(self.store.read(|tx| {
            let mut maps = vec![];
            if let Some(ids) = tx.get(BY_SCOPE, scope)? {
                for id in ids.value {
                    let map = record(tx, scope, id)?.value;
                    if include_archived || !map.archived {
                        maps.push(map);
                    }
                }
            }
            Ok(maps)
        })?)
    }

    /// Resolve a catalog entry within the caller's authorized scope.
    pub fn get(&self, scope: &str, map: MapId) -> Result<MapRecord> {
        Ok(self.store.read(|tx| Ok(record(tx, scope, map)?.value))?)
    }

    /// Publish metadata on the expected head. A concurrent checkpoint or
    /// metadata edit conflicts even if it won while the bytes were staged.
    pub fn update_metadata(
        &self,
        scope: &str,
        map: MapId,
        branch: &str,
        expected: BlobId,
        metadata: &MapMetadata,
    ) -> Result<BlobId> {
        self.update(scope, map, branch, expected, || {
            self.stage_metadata(expected, metadata)
        })
    }

    /// Pin a pack, compiled registry and capabilities to a new child revision.
    pub fn update_dependencies(
        &self,
        scope: &str,
        map: MapId,
        branch: &str,
        expected: BlobId,
        dependencies: Dependencies,
    ) -> Result<BlobId> {
        self.update(scope, map, branch, expected, || {
            self.stage_dependencies(expected, dependencies)
        })
    }

    fn update(
        &self,
        scope: &str,
        map: MapId,
        branch: &str,
        expected: BlobId,
        stage: impl FnOnce() -> Result<Prepared>,
    ) -> Result<BlobId> {
        if self.store.read(|tx| Ok(head(tx, scope, map, branch)?))? != expected {
            return Err(WorldError::Conflict);
        }
        let next = stage()?;
        self.store
            .write(|tx| Ok(advance(tx, scope, map, branch, expected, &next)?))?;
        Ok(next.id())
    }
}

fn remove_upload(tx: &mut WriteTx, scope: &str, id: UploadId) -> Result<()> {
    let mut row = tx.get(UPLOADS, scope)?.ok_or(WorldError::NotFound)?;
    row.value.remove(&id).ok_or(WorldError::NotFound)?;
    tx.put(UPLOADS, scope, &row.value, Some(row.version))?;
    Ok(())
}

/// A scoped catalog change. Paths and caller-supplied manifest IDs never
/// identify an import or clone. Both resolve through an authorized scope.
#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MapEdit {
    /// Create an empty, generator-backed map.
    Create {
        /// New map name.
        name: String,
        /// Optional browser category.
        category: Option<String>,
        /// Generator for missing terrain.
        generator: Generator,
    },
    /// Consume a staged world upload.
    Import {
        /// New map name.
        name: String,
        /// Optional browser category.
        category: Option<String>,
        /// Scoped upload handle.
        upload: UploadId,
    },
    /// Start a new independent map at the source branch's current revision.
    #[serde(rename = "clone")]
    CloneMap {
        /// Source map.
        map: MapId,
        /// Source branch.
        branch: String,
        /// New map name.
        name: String,
        /// Optional browser category.
        category: Option<String>,
    },
    /// Update the display label, optionally reclassifying the map.
    Rename {
        /// Target map.
        map: MapId,
        /// New display name.
        name: String,
        /// An omitted category leaves the old category in place.
        category: Option<String>,
    },
    /// Toggle archival without losing branches or revisions.
    Archive {
        /// Target map.
        map: MapId,
        /// True to archive, false to restore.
        archived: bool,
    },
    /// Create an independent head in the existing map.
    Branch {
        /// Target map.
        map: MapId,
        /// Existing branch.
        branch: String,
        /// Name for the additional branch.
        name: String,
    },
}

/// Preconditions included in a reviewed plan. The row version protects against
/// rename/restore races even when the branch head itself did not change.
#[derive(PartialEq, Eq, Serialize)]
pub struct MapObservation {
    /// Affected catalog entry or source of a clone.
    pub map: Option<MapId>,
    version: Option<u64>,
    source: Option<BlobId>,
}

/// A validated edit plus any durable content prepared before the transaction.
pub struct PreparedEdit {
    edit: MapEdit,
    scope: String,
    observed: MapObservation,
    snapshot: Option<Prepared>,
}

impl MapEdit {
    /// Validate arguments and capture all catalog dependencies without writing.
    pub fn observe(&self, tx: &impl ReadTransaction, scope: &str) -> Result<MapObservation> {
        match self {
            Self::Create { name, category, .. }
            | Self::Import { name, category, .. }
            | Self::CloneMap { name, category, .. }
            | Self::Rename { name, category, .. } => label(name, category.as_deref())?,
            Self::Branch { name, .. } => {
                if name.is_empty()
                    || name.len() > 64
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                {
                    return Err(WorldError::Invalid {
                        path: "name".into(),
                        reason: "branch names require 1–64 letters, digits, underscores or hyphens",
                    });
                }
            }
            Self::Archive { .. } => (),
        }
        let mut observed = MapObservation {
            map: None,
            version: None,
            source: None,
        };
        let row = match self {
            Self::Create { .. } => return Ok(observed),
            Self::Import { upload, .. } => {
                let row = tx.get(UPLOADS, scope)?.ok_or(WorldError::NotFound)?;
                observed.source = Some(*row.value.get(upload).ok_or(WorldError::NotFound)?);
                return Ok(observed);
            }
            Self::CloneMap { map, branch, .. } | Self::Branch { map, branch, .. } => {
                let row = editable(tx, scope, *map)?;
                if let Self::Branch { name, .. } = self
                    && row.value.branches.contains_key(name)
                {
                    return Err(WorldError::Conflict);
                }
                observed.source = Some(row.value.revision(branch)?);
                row
            }
            Self::Rename { map, .. } => editable(tx, scope, *map)?,
            Self::Archive { map, archived } => {
                let row = record(tx, scope, *map)?;
                if row.value.archived == *archived {
                    return Err(WorldError::Conflict);
                }
                for branch in row.value.branches.keys() {
                    if leased(tx, scope, *map, branch)? {
                        return Err(WorldError::Conflict);
                    }
                }
                row
            }
        };
        observed.map = Some(row.value.id);
        observed.version = Some(row.version);
        Ok(observed)
    }

    /// Perform potentially expensive blob creation and verification off the
    /// transaction's write path. Nothing in the catalog is changed here.
    pub fn prepare(self, maps: &MapStore, scope: &str) -> Result<PreparedEdit> {
        let observed = maps.store.read(|tx| Ok(self.observe(tx, scope)))??;
        let snapshot = match self {
            Self::Create { generator, .. } => Some(maps.stage_new(generator)?),
            _ => observed.source.map(|id| maps.verify(id)).transpose()?,
        };
        Ok(PreparedEdit {
            edit: self,
            scope: scope.to_owned(),
            observed,
            snapshot,
        })
    }
}

impl PreparedEdit {
    /// Recheck state and publish the prepared change in the caller's audit
    /// transaction. The caller must propagate failure and abort that transaction.
    pub fn commit(&self, maps: &MapStore, tx: &mut WriteTx) -> Result<MapRecord> {
        let scope = &self.scope;
        if self.edit.observe(tx, scope)? != self.observed {
            return Err(WorldError::Conflict);
        }
        let snapshot = || self.snapshot.as_ref().ok_or(WorldError::Conflict);
        match &self.edit {
            MapEdit::Create { name, category, .. }
            | MapEdit::Import { name, category, .. }
            | MapEdit::CloneMap { name, category, .. } => {
                if let MapEdit::Import { upload, .. } = &self.edit {
                    remove_upload(tx, scope, *upload)?;
                }
                maps.create(tx, scope, name, category.as_deref(), snapshot()?)
            }
            edit => {
                let map = self.observed.map.ok_or(WorldError::Conflict)?;
                let mut row = record(tx, scope, map)?;
                match edit {
                    MapEdit::Rename { name, category, .. } => {
                        row.value.name.clone_from(name);
                        if category.is_some() {
                            row.value.category.clone_from(category);
                        }
                    }
                    MapEdit::Branch { name, .. } => {
                        let head = snapshot()?;
                        head.check(tx)?;
                        row.value.branches.insert(name.clone(), head.id());
                    }
                    MapEdit::Archive { archived, .. } => row.value.archived = *archived,
                    _ => return Err(WorldError::Conflict),
                }
                tx.put(MAPS, &(scope.clone(), map), &row.value, Some(row.version))?;
                Ok(row.value)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_store::Store;
    use std::time::Duration;

    #[test]
    fn upload_pins_are_scoped_and_an_archived_head_retains_its_history() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let main = maps.stage_new(Generator::Flat).unwrap();
        let map = store
            .write(|tx| Ok(maps.create(tx, "a", "Arena", None, &main)?))
            .unwrap();
        let mut metadata = maps.metadata(main.id()).unwrap();
        metadata.players.max += 1;
        let next = maps
            .update_metadata("a", map.id, "main", main.id(), &metadata)
            .unwrap();
        let archive = MapEdit::Archive {
            map: map.id,
            archived: true,
        }
        .prepare(&maps, "a")
        .unwrap();
        store.write(|tx| Ok(archive.commit(&maps, tx)?)).unwrap();
        assert!(matches!(
            maps.update_metadata("a", map.id, "main", next, &metadata),
            Err(WorldError::Conflict)
        ));

        let upload = maps.stage_new(Generator::Void).unwrap();
        let id = maps.stage_upload("b", &upload).unwrap();
        assert!(matches!(
            maps.discard_upload("a", id),
            Err(WorldError::NotFound)
        ));
        maps.collect(Duration::ZERO, |_, _| Ok(())).unwrap();
        maps.verify(upload.id()).unwrap();
        maps.discard_upload("b", id).unwrap();
        maps.collect(Duration::ZERO, |_, _| Ok(())).unwrap();
        assert!(store.blobs().get(upload.id()).is_err());
        maps.verify(main.id()).unwrap();
        maps.verify(next).unwrap();
    }
}
