//! Scoped catalog, staged uploads and optimistic branch updates.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{BlobId, ReadTransaction, Record, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::OperationId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Dependencies, Generator, MapAction, MapStore, Prepared, Result, WorldError};

const MAIN: &str = "main";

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
// Only the trusted worker sees these batch IDs. The job checkpoint stays
// constant-sized even when the upload contains hundreds of thousands of blobs.
const CHECKS: Table<UploadId, Vec<OperationId>> = Table::new("world.upload_checks", 1);
const BATCHES: Table<OperationId, Vec<BlobId>> = Table::new("world.upload_batches", 1);

/// Private worker checkpoint. Never accept this value from a caller.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct UploadCheck {
    epoch: OperationId,
    completed: OperationId,
}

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

pub(crate) fn record(
    tx: &impl ReadTransaction,
    scope: &str,
    map: MapId,
) -> Result<Record<MapRecord>> {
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
    advance_checked(tx, scope, map, branch, expected, next, |_| {
        WorldError::Conflict
    })
}

// Only an operation with authority over the replacement revision can name
// that revision in a stale-write diagnostic.
pub(crate) fn advance_checked(
    tx: &mut WriteTx,
    scope: &str,
    map: MapId,
    branch: &str,
    expected: BlobId,
    next: &Prepared,
    stale: impl FnOnce(BlobId) -> WorldError,
) -> Result<()> {
    let mut row = editable(tx, scope, map)?;
    let revision = row
        .value
        .branches
        .get_mut(branch)
        .ok_or(WorldError::NotFound)?;
    if *revision != expected {
        return Err(stale(*revision));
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

pub(crate) fn roots(
    maps: &MapStore,
    tx: &impl ReadTransaction,
    live: &mut std::collections::HashSet<BlobId>,
) -> atoll_store::Result<Vec<BlobId>> {
    let mut roots = vec![];
    if let Some(scopes) = tx.get(SCOPES, &())? {
        for scope in scopes.value {
            if let Some(uploads) = tx.get(UPLOADS, &scope)? {
                roots.extend(uploads.value.into_values());
            }
            if let Some(entries) = tx.get(BY_SCOPE, &scope)? {
                for id in entries.value {
                    roots.extend(record(tx, &scope, id)?.value.branches.into_values());
                    crate::release::roots(maps, tx, &scope, id, &mut roots, live)?;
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
        self.stage_upload_with(scope, prepared, |_, _| Ok(()))
    }

    /// Record the caller's expiry in the same transaction as the pin and
    /// verification batches. A registration failure rolls back all three.
    pub fn stage_upload_with(
        &self,
        scope: &str,
        prepared: &Prepared,
        register: impl FnOnce(&mut WriteTx, UploadId) -> atoll_store::Result<()>,
    ) -> Result<UploadId> {
        let id = UploadId::generate();
        let objects = self.upload_objects(prepared.id())?;
        // A job can checkpoint at each integer percentage below 100. Keep
        // small uploads in one step and spread large ones over at most 100.
        let batch_size = objects.len().div_ceil(100).max(64);
        self.store.write(|tx| {
            prepared.check(tx)?;
            let mut batches = Vec::new();
            for batch in objects.chunks(batch_size) {
                let part = OperationId::generate();
                tx.put(BATCHES, &part, &batch.to_vec(), Some(0))?;
                batches.push(part);
            }
            tx.put(CHECKS, &id, &batches, Some(0))?;
            index_scope(tx, scope)?;
            let mut uploads = tx
                .get(UPLOADS, scope)?
                .map(|row| row.value)
                .unwrap_or_default();
            uploads.insert(id, prepared.id());
            tx.put(UPLOADS, scope, &uploads, None)?;
            register(tx, id)
        })?;
        Ok(id)
    }

    /// Recheck one batch of an already validated upload outside the writer
    /// lock. Replay with the same private checkpoint is side-effect free.
    /// A percentage of 100 means the check can be submitted for publication.
    pub fn check_upload(
        &self,
        scope: &str,
        upload: UploadId,
        previous: Option<UploadCheck>,
    ) -> Result<(UploadCheck, u8)> {
        let (cursor, percent, objects) = self.store.read(|tx| {
            if !tx
                .get(UPLOADS, scope)?
                .is_some_and(|row| row.value.contains_key(&upload))
            {
                return Err(WorldError::NotFound.into());
            }
            let epoch = tx
                .get(crate::snapshot::EPOCH, &())?
                .ok_or(WorldError::Conflict)?
                .value;
            let batches = tx.get(CHECKS, &upload)?.ok_or(WorldError::Conflict)?.value;
            let index = match previous {
                None => 0,
                Some(cursor) if cursor.epoch == epoch => {
                    batches
                        .iter()
                        .position(|&id| id == cursor.completed)
                        .ok_or(WorldError::Conflict)?
                        + 1
                }
                Some(_) => return Err(WorldError::Conflict.into()),
            };
            let completed = *batches.get(index).ok_or(WorldError::Conflict)?;
            let objects = tx
                .get(BATCHES, &completed)?
                .ok_or(WorldError::Conflict)?
                .value;
            let percent = ((index + 1) * 100 / batches.len()) as u8;
            Ok((UploadCheck { epoch, completed }, percent, objects))
        })?;
        for object in objects {
            self.store.blobs().verify(object)?;
        }
        Ok((cursor, percent))
    }

    /// Drop an abandoned upload's GC pin.
    pub fn discard_upload(&self, scope: &str, id: UploadId) -> Result<()> {
        self.store.write(|tx| Ok(remove_upload(tx, scope, id)?))?;
        Ok(())
    }

    /// Drop an expired pin, allowing for an import that consumed it.
    pub fn expire_upload(tx: &mut WriteTx, scope: &str, id: UploadId) -> Result<()> {
        match remove_upload(tx, scope, id) {
            Err(WorldError::NotFound) => Ok(()),
            result => result,
        }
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

    /// Fork an immutable publication, preserving its map policy even if a
    /// builder has since moved the branch. A retained release is a collection
    /// root and cannot lose its objects while the writer holds this snapshot.
    pub fn clone_release(
        &self,
        tx: &mut WriteTx,
        scope: &str,
        actor: &str,
        source: (MapId, crate::MapReleaseId),
        name: &str,
        category: Option<&str>,
    ) -> Result<MapRecord> {
        let (map, release) = source;
        let saved = self.map_release(tx, scope, actor, map, release)?;
        self.authorize_edit(
            tx,
            scope,
            actor,
            &MapEdit::CloneMap {
                map,
                branch: MAIN.into(),
                name: name.into(),
                category: category.map(str::to_owned),
            },
        )?;
        let epoch = tx
            .get(crate::snapshot::EPOCH, &())?
            .ok_or(WorldError::Conflict)?
            .value;
        let world = self.prepared(saved.candidate.revision, epoch);
        let copy = self.create(tx, scope, name, category, &world)?;
        crate::access::inherit_policy(tx, scope, map, copy.id)?;
        Ok(copy)
    }

    /// Whether [`Self::replace_world`] would put another world on the main
    /// branch: it still has the `expected` one, nobody builds there at the
    /// moment and the actor may edit it.
    pub fn may_replace(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        map: MapId,
        expected: BlobId,
    ) -> Result<bool> {
        match head(tx, scope, map, MAIN) {
            Ok(current) if current == expected => {}
            Ok(_) | Err(WorldError::Conflict | WorldError::NotFound) => return Ok(false),
            Err(error) => return Err(error),
        }
        if self.is_held(tx, scope, map, MAIN)? {
            return Ok(false);
        }
        match self.authorize_map(tx, scope, map, actor, MapAction::Edit, expected) {
            Ok(()) => Ok(true),
            Err(WorldError::Forbidden) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Put a generated world on the main branch in place of the `expected` one, which
    /// stays in every release that has it.
    pub fn replace_world(
        &self,
        tx: &mut WriteTx,
        scope: &str,
        actor: &str,
        map: MapId,
        expected: BlobId,
        next: &Prepared,
    ) -> Result<()> {
        if !self.may_replace(tx, scope, actor, map, expected)? {
            return Err(WorldError::Conflict);
        }
        advance(tx, scope, map, MAIN, expected, next)
    }

    /// Visit live main heads for trusted host maintenance. This is a catalog
    /// index, never a substitute for checking the reader of a derived object.
    pub fn visit_main_heads(
        tx: &impl ReadTransaction,
        mut visit: impl FnMut(String, MapId, BlobId) -> atoll_store::Result<()>,
    ) -> atoll_store::Result<()> {
        tx.visit(MAPS, |(scope, map), record| {
            if !record.value.archived
                && let Some(&revision) = record.value.branches.get(MAIN)
            {
                visit(scope, map, revision)?;
            }
            Ok(())
        })
    }

    /// Recheck a maintenance target inside the transaction publishing its
    /// derived data. An archive or branch advance invalidates old work.
    pub fn main_head(tx: &impl ReadTransaction, scope: &str, map: MapId) -> Result<BlobId> {
        head(tx, scope, map, MAIN)
    }

    /// List this scope's maps and all their branch heads in one snapshot.
    pub fn list(&self, scope: &str, include_archived: bool) -> Result<Vec<MapRecord>> {
        self.list_where(scope, include_archived, |_, _| Ok(true))
    }

    pub(crate) fn list_where(
        &self,
        scope: &str,
        include_archived: bool,
        visible: impl Fn(&atoll_store::Snapshot, &MapRecord) -> Result<bool>,
    ) -> Result<Vec<MapRecord>> {
        Ok(self.store.read(|tx| {
            let mut maps = vec![];
            if let Some(ids) = tx.get(BY_SCOPE, scope)? {
                for id in ids.value {
                    let map = record(tx, scope, id)?.value;
                    if (include_archived || !map.archived) && visible(tx, &map)? {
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

    /// Check the catalog in the same snapshot as a proposed reuse of an
    /// authorized publication. Archiving leaves the release itself intact.
    pub fn is_archived(&self, tx: &impl ReadTransaction, scope: &str, map: MapId) -> Result<bool> {
        Ok(record(tx, scope, map)?.value.archived)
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
        if self.store.read(|tx| {
            crate::access::require_unrestricted(tx, scope, map)?;
            Ok(head(tx, scope, map, branch)?)
        })? != expected
        {
            return Err(WorldError::Conflict);
        }
        let next = self.stage_dependencies(expected, dependencies)?;
        self.store.write(|tx| {
            crate::access::require_unrestricted(tx, scope, map)?;
            crate::workspace::unheld(tx, scope, map, branch)?;
            Ok(advance(tx, scope, map, branch, expected, &next)?)
        })?;
        Ok(next.id())
    }
}

fn remove_upload(tx: &mut WriteTx, scope: &str, id: UploadId) -> Result<()> {
    let mut row = tx.get(UPLOADS, scope)?.ok_or(WorldError::NotFound)?;
    row.value.remove(&id).ok_or(WorldError::NotFound)?;
    if let Some(batches) = tx.get(CHECKS, &id)? {
        for part in batches.value {
            tx.delete(BATCHES, &part, None)?;
        }
        tx.delete(CHECKS, &id, None)?;
    }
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
        /// Whether only the person who imports it can use the map at first.
        #[serde(skip_serializing_if = "Option::is_none")]
        restricted: Option<bool>,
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

impl MapObservation {
    /// Spawn over air in a scoped upload, if no terrain will fill the column.
    /// Reads the staged world, so call this before taking the catalog writer.
    pub fn empty_import_spawn(&self, maps: &MapStore) -> Result<Option<[i32; 3]>> {
        match (self.map, self.source) {
            (None, Some(revision)) => maps.empty_spawn(revision),
            _ => Ok(None),
        }
    }
}

/// A validated edit plus any durable content prepared before the transaction.
pub struct PreparedEdit {
    edit: MapEdit,
    scope: String,
    observed: MapObservation,
    policy_version: u64,
    snapshot: Option<Prepared>,
    actor: Option<String>,
}

impl MapEdit {
    /// Publish an import after the worker finishes the last check for this
    /// exact upload. The catalog change and removal of the pin and checklist
    /// participate in the caller's fenced job publication transaction.
    pub fn commit_upload(
        self,
        maps: &MapStore,
        tx: &mut WriteTx,
        scope: &str,
        actor: &str,
        check: UploadCheck,
    ) -> Result<MapRecord> {
        let Self::Import { upload, .. } = &self else {
            return Err(WorldError::Conflict);
        };
        let observed = self.observe(tx, scope)?;
        let revision = observed.source.ok_or(WorldError::Conflict)?;
        let batches = tx.get(CHECKS, upload)?.ok_or(WorldError::Conflict)?;
        if batches.value.last() != Some(&check.completed) {
            return Err(WorldError::Conflict);
        }
        PreparedEdit {
            edit: self,
            scope: scope.to_owned(),
            observed,
            policy_version: 0,
            snapshot: Some(maps.prepared(revision, check.epoch)),
            actor: Some(actor.to_owned()),
        }
        .commit(maps, tx)
    }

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
                if tx.get(CHECKS, upload)?.is_none() {
                    return Err(crate::invalid(
                        "upload",
                        "Restage this upload before importing it",
                    ));
                }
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
                    crate::workspace::unheld(tx, scope, *map, branch)?;
                }
                row
            }
        };
        observed.map = Some(row.value.id);
        observed.version = Some(row.version);
        Ok(observed)
    }

    /// Stage an unrestricted host edit. A restricted map requires
    /// [Self::prepare_for] with the authenticated subject.
    pub fn prepare(self, maps: &MapStore, scope: &str) -> Result<PreparedEdit> {
        self.stage(maps, scope, None, None)
    }

    /// Check world and region access before expensive verification, then
    /// fence publication against changes to the observed policy.
    pub fn prepare_for(self, maps: &MapStore, scope: &str, actor: &str) -> Result<PreparedEdit> {
        self.stage(maps, scope, Some(actor), None)
    }

    /// Clone the exact source already checked for a game. Bind access and
    /// the head to this edit just as for a standalone copy.
    pub fn prepare_game_copy(
        self,
        maps: &MapStore,
        scope: &str,
        actor: &str,
        arena: &crate::GameArena,
    ) -> Result<PreparedEdit> {
        if !matches!(self, Self::CloneMap { .. }) {
            return Err(WorldError::Conflict);
        }
        self.stage(maps, scope, Some(actor), Some(arena))
    }

    fn preflight(
        &self,
        maps: &MapStore,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: Option<&str>,
    ) -> Result<(MapObservation, u64)> {
        let observed = self.observe(tx, scope)?;
        let policy_version = match (actor, observed.map) {
            (Some(actor), _) => maps.authorize_edit(tx, scope, actor, self)?,
            (None, Some(map)) => {
                crate::access::require_unrestricted(tx, scope, map)?;
                crate::access::policy_version(tx, scope, map)?
            }
            (None, None) => 0,
        };
        Ok((observed, policy_version))
    }

    fn stage(
        self,
        maps: &MapStore,
        scope: &str,
        actor: Option<&str>,
        arena: Option<&crate::GameArena>,
    ) -> Result<PreparedEdit> {
        let (observed, policy_version) = maps
            .store
            .read(|tx| Ok(self.preflight(maps, tx, scope, actor)))??;
        let snapshot = match (&self, arena) {
            (Self::CloneMap { .. }, Some(checked)) => {
                if observed.source != Some(checked.world.id()) {
                    return Err(WorldError::Conflict);
                }
                Some(checked.world.clone())
            }
            (Self::Create { generator, .. }, _) => Some(maps.stage_new(*generator)?),
            _ => observed.source.map(|id| maps.verify(id)).transpose()?,
        };
        Ok(PreparedEdit {
            edit: self,
            scope: scope.to_owned(),
            observed,
            policy_version,
            snapshot,
            actor: actor.map(str::to_owned),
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
        if let Some(map) = self.observed.map
            && crate::access::policy_version(tx, scope, map)? != self.policy_version
        {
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
                let created = maps.create(tx, scope, name, category.as_deref(), snapshot()?)?;
                if let MapEdit::CloneMap { map, .. } = &self.edit {
                    crate::access::inherit_policy(tx, scope, *map, created.id)?;
                }
                if let MapEdit::Import {
                    restricted: Some(true),
                    ..
                } = &self.edit
                {
                    let actor = self.actor.as_deref().ok_or(WorldError::Forbidden)?;
                    crate::access::restrict_to(tx, scope, created.id, actor)?;
                }
                Ok(created)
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
    fn failed_expiry_registration_rolls_back_the_world_pin() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let staged = maps.stage_new(Generator::Void).unwrap();
        let mut attempted = None;
        let result = maps.stage_upload_with("a", &staged, |tx, id| {
            attempted = Some(id);
            assert!(tx.get(CHECKS, &id)?.is_some());
            Err(WorldError::Conflict.into())
        });
        assert!(matches!(result, Err(WorldError::Conflict)));
        let id = attempted.unwrap();
        store
            .read(|tx| {
                assert!(tx.get(UPLOADS, "a")?.is_none());
                assert!(tx.get(CHECKS, &id)?.is_none());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn legacy_uploads_require_restaging_before_admission() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let revision = maps.stage_new(Generator::Flat).unwrap().id();
        let upload = UploadId::generate();
        store
            .write(|tx| {
                tx.put(UPLOADS, "a", &BTreeMap::from([(upload, revision)]), Some(0))?;
                Ok(())
            })
            .unwrap();
        let edit = MapEdit::Import {
            upload,
            restricted: None,
            name: "Arena".into(),
            category: None,
        };
        let result = store.read(|tx| Ok(edit.observe(tx, "a"))).unwrap();
        assert!(matches!(result, Err(WorldError::Invalid { path, .. }) if path == "upload"));
        maps.discard_upload("a", upload).unwrap();
    }

    #[test]
    fn upload_batches_resume_after_restart_and_reject_incomplete_or_stale_checks() {
        let dir = tempfile::tempdir().unwrap();
        let (upload, first) = {
            let store = Store::open(dir.path()).unwrap();
            let maps = MapStore::new(store.clone());
            let mut manifest = maps
                .manifest(maps.stage_new(Generator::Flat).unwrap().id())
                .unwrap();
            for i in 0..70u8 {
                let blob = store.blobs().put(&[10, 0, 0, 1, 0, 1, b'x', i, 0]).unwrap();
                manifest.files.insert(format!("data/{i}.dat"), blob);
            }
            let staged = maps.finish(manifest).unwrap();
            let upload = maps.stage_upload("a", &staged).unwrap();
            let (first, percent) = maps.check_upload("a", upload, None).unwrap();
            assert!((1..100).contains(&percent));
            assert!(matches!(
                maps.check_upload("b", upload, None),
                Err(WorldError::NotFound)
            ));
            (upload, serde_json::to_value(first).unwrap())
        };
        let store = Store::open(dir.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let first = serde_json::from_value(first).unwrap();
        let publish = |check| {
            let edit = MapEdit::Import {
                upload,
                restricted: None,
                name: "Arena".into(),
                category: None,
            };
            store.write(|tx| Ok(edit.commit_upload(&maps, tx, "a", "builder", check)?))
        };
        assert!(publish(first).is_err());
        let (last, percent) = maps.check_upload("a", upload, Some(first)).unwrap();
        assert_eq!(percent, 100);
        maps.collect(Duration::ZERO, |_, _| Ok(())).unwrap();
        assert!(matches!(
            maps.check_upload("a", upload, Some(first)),
            Err(WorldError::Conflict)
        ));
        assert!(publish(last).is_err());
        assert!(maps.list("a", true).unwrap().is_empty());

        let (first, _) = maps.check_upload("a", upload, None).unwrap();
        let (last, _) = maps.check_upload("a", upload, Some(first)).unwrap();
        let batches = store
            .read(|tx| tx.get(CHECKS, &upload))
            .unwrap()
            .unwrap()
            .value;
        publish(last).unwrap();
        assert_eq!(maps.list("a", true).unwrap().len(), 1);
        store
            .read(|tx| {
                assert!(tx.get(CHECKS, &upload)?.is_none());
                for part in batches {
                    assert!(tx.get(BATCHES, &part)?.is_none());
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn a_damaged_dependency_cannot_be_published_from_a_pinned_upload() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let staged = maps.stage_new(Generator::Flat).unwrap();
        let upload = maps.stage_upload("a", &staged).unwrap();
        let id = maps.manifest(staged.id()).unwrap().metadata.to_string();
        std::fs::write(
            temp.path().join("blobs").join(&id[..2]).join(&id[2..]),
            b"damaged",
        )
        .unwrap();
        assert!(matches!(
            maps.check_upload("a", upload, None),
            Err(WorldError::Blob(_))
        ));
        maps.discard_upload("a", upload).unwrap();
        assert!(store.read(|tx| tx.get(CHECKS, &upload)).unwrap().is_none());
    }

    #[test]
    fn failed_expiry_registration_rolls_back_the_pin() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(dir.path()).unwrap();
        let maps = MapStore::new(db);
        let world = maps.stage_new(Generator::Flat).unwrap();
        let mut attempted = None;
        let result = maps.stage_upload_with("test", &world, |_, id| {
            attempted = Some(id);
            Err(atoll_store::Error::Exhausted)
        });
        assert!(result.is_err());
        let check = maps.check_upload("test", attempted.unwrap(), None);
        assert!(matches!(check, Err(WorldError::NotFound)));
    }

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
        let live_heads = || {
            store
                .read(|tx| {
                    let mut heads = Vec::new();
                    MapStore::visit_main_heads(tx, |scope, id, revision| {
                        assert_eq!(MapStore::main_head(tx, &scope, id)?, revision);
                        heads.push((scope, id, revision));
                        Ok(())
                    })?;
                    Ok(heads)
                })
                .unwrap()
        };
        assert_eq!(live_heads(), [("a".to_owned(), map.id, next)]);
        let archive = MapEdit::Archive {
            map: map.id,
            archived: true,
        }
        .prepare(&maps, "a")
        .unwrap();
        store.write(|tx| Ok(archive.commit(&maps, tx)?)).unwrap();
        assert!(live_heads().is_empty());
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
