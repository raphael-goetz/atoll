//! Fenced build leases and the step 22 checkpoint handoff.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    MapId, MapStore, Placement, ProtectedRegion, Result, WorldError, catalog, invalid, tree,
};

type Branch = (String, MapId, String);
// Table revisions stay unique even when an owner closes and reopens a branch.
const WRITERS: Table<Branch, BlobId> = Table::new("world.writers", 1);

fn leased(
    tx: &impl ReadTransaction,
    scope: &str,
    map: MapId,
    branch: &str,
) -> atoll_store::Result<bool> {
    Ok(tx
        .get(WRITERS, &(scope.into(), map, branch.into()))?
        .is_some())
}

/// Refuse a change of a branch's head while a session holds it.
pub(crate) fn unheld(
    tx: &impl ReadTransaction,
    scope: &str,
    map: MapId,
    branch: &str,
) -> Result<()> {
    if !leased(tx, scope, map, branch)? {
        return Ok(());
    }
    let key = (scope.to_owned(), map, branch.to_owned());
    let branch = branch.into();
    Err(if tx.get(CLOSING, &key)?.is_some() {
        WorldError::Unsaved { branch }
    } else {
        WorldError::InUse { branch }
    })
}

/// Exclusive ownership of a branch's writable world. The base stays fixed while
/// the owner's successive checkpoints move the head. Nobody else can move it.
#[derive(Clone, Debug)]
pub struct Workspace {
    key: Branch,
    generation: u64,
    base: BlobId,
}

impl Workspace {
    /// Pass to the storage provider as its writer generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Export this revision to obtain the immutable overlay source.
    pub fn base(&self) -> BlobId {
        self.base
    }

    fn check(&self, tx: &impl ReadTransaction) -> Result<()> {
        let row = tx.get(WRITERS, &self.key)?.ok_or(WorldError::Conflict)?;
        if row.version != self.generation || row.value != self.base {
            return Err(WorldError::Conflict);
        }
        Ok(())
    }
}

/// A scoped role held only while the same writer and access policy remain
/// current. Checkpoints of that writer move the branch head and keep the
/// regions, so they do not end it. Rechecking it needs no terrain or metadata
/// IO.
#[derive(Clone)]
pub struct WorkspaceGrant {
    workspace: Workspace,
    version: u64,
    world: bool,
    barred: Arc<[ProtectedRegion]>,
}

impl WorkspaceGrant {
    /// Whether the visitor may edit the whole world, with every region in it.
    pub fn editor(&self) -> bool {
        self.world && self.barred.is_empty()
    }

    /// Whether the visitor may edit the world outside the regions that name
    /// other builders. Ask [`Self::permits`] for the place.
    pub fn builder(&self) -> bool {
        self.world
    }

    /// Whether the visitor may edit every block between two corners, both
    /// included. One block inside a barred region refuses the whole area.
    pub fn permits(&self, dimension: &str, min: [i32; 3], max: [i32; 3]) -> bool {
        self.world
            && !self
                .barred
                .iter()
                .any(|region| region.reaches(dimension, min, max))
    }

    /// Check for a retired writer, an archived map or a revoked world policy.
    pub fn check(&self, tx: &impl ReadTransaction) -> Result<()> {
        self.workspace.check(tx)?;
        let (scope, map, branch) = &self.workspace.key;
        catalog::head(tx, scope, *map, branch)?;
        if crate::access::policy_version(tx, scope, *map)? != self.version {
            return Err(WorldError::Forbidden);
        }
        Ok(())
    }
}

impl MapStore {
    /// Resolve the authenticated actor's role for this branch. Vanilla edits
    /// can affect neighboring blocks, so only an actor whom every region
    /// permits is an editor. Anybody else with the world's grant edits
    /// through a host that checks [`WorkspaceGrant::permits`].
    pub fn workspace_grant(&self, workspace: &Workspace, actor: &str) -> Result<WorkspaceGrant> {
        let (scope, map, branch) = &workspace.key;
        Ok(self.store.read(|tx| {
            workspace.check(tx)?;
            let head = catalog::head(tx, scope, *map, branch)?;
            self.authorize_map(tx, scope, *map, actor, crate::MapAction::Read, head)?;
            let (world, barred) = self.edit_grants(tx, scope, *map, actor, head)?;
            Ok(WorkspaceGrant {
                workspace: workspace.clone(),
                version: crate::access::policy_version(tx, scope, *map)?,
                world,
                barred: barred.into(),
            })
        })?)
    }
}

#[derive(Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Current {
    generation: u64,
    digest: BlobId,
}

fn current(root: &Path) -> Result<Current> {
    let utf8 = |bytes| {
        String::from_utf8(bytes).map_err(|_| invalid("CURRENT", "invalid checkpoint control data"))
    };
    let generation = utf8(tree::read_small(
        &root.join("generation"),
        "generation",
        32,
    )?)?;
    let text = utf8(tree::read_small(&root.join("CURRENT"), "CURRENT", 256)?)?;
    let saved: Current =
        toml::from_str(&text).map_err(|_| invalid("CURRENT", "invalid checkpoint receipt"))?;
    if saved.generation.to_string() != generation {
        return Err(WorldError::Conflict);
    }
    Ok(saved)
}

/// Delete the checkpoints of a world that a later one has replaced, and keep
/// the one that `CURRENT` names. The folder is then complete at every moment,
/// so a backup can read it. Without a readable receipt nothing is deleted.
/// Only the owner of the world's writer may call this, and not during a save.
pub fn drop_old_checkpoints(world: &Path) -> Result<()> {
    let control = world.join(".atoll");
    let newest = current(&control)?.digest.to_string();
    let checkpoints = control.join("checkpoints");
    tree::directory(&checkpoints)?;
    for entry in std::fs::read_dir(&checkpoints)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.file_name() != newest.as_str() {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// A session that began its last save and never finished it. The world stays
/// where it was, and nobody may take the branch over before an operator has
/// given that world up.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UnsavedSession {
    /// Writer generation of the session.
    pub generation: u64,
    /// Name of the session's folder below the host's build folder.
    pub folder: String,
    /// When the save began.
    pub at: Timestamp,
}

const CLOSING: Table<Branch, UnsavedSession> = Table::new("world.closing", 1);

impl MapStore {
    /// Note that the last save of a session begins. A successful
    /// [`Self::close_workspace`] removes the note, so whatever goes wrong in
    /// between leaves it behind.
    pub fn begin_close(&self, workspace: &Workspace, folder: &str) -> Result<()> {
        let row = UnsavedSession {
            generation: workspace.generation,
            folder: folder.into(),
            at: Timestamp::now(),
        };
        self.store.write(|tx| {
            workspace.check(tx)?;
            tx.put(CLOSING, &workspace.key, &row, None)?;
            Ok(())
        })?;
        Ok(())
    }

    /// The session of this branch whose last save did not finish. While the
    /// save runs, this is the running one.
    pub fn unsaved_session(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        map: MapId,
        branch: &str,
    ) -> Result<Option<UnsavedSession>> {
        Ok(tx
            .get(CLOSING, &(scope.to_owned(), map, branch.to_owned()))?
            .map(|row| row.value))
    }

    /// Give up a session whose last save failed: the branch continues from its
    /// last revision. The files of the session stay. The caller must make sure
    /// that no save of it runs any more, and that an operator decided this.
    pub fn abandon_session(
        &self,
        tx: &mut WriteTx,
        scope: &str,
        map: MapId,
        branch: &str,
        generation: u64,
    ) -> Result<()> {
        let key = (scope.to_owned(), map, branch.to_owned());
        let row = tx.get(CLOSING, &key)?.ok_or(WorldError::NotFound)?;
        if row.value.generation != generation {
            return Err(WorldError::Conflict);
        }
        tx.delete(CLOSING, &key, Some(row.version))?;
        if tx.get(WRITERS, &key)?.is_some() {
            tx.delete(WRITERS, &key, Some(generation))?;
        }
        Ok(())
    }

    /// Whether a build session holds this branch. The published revision then
    /// lacks what was built since its last save.
    pub fn is_held(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        map: MapId,
        branch: &str,
    ) -> Result<bool> {
        Ok(leased(tx, scope, map, branch)?)
    }

    /// Whether the actor may edit this branch's world, apart from regions that
    /// bar them.
    pub fn edits_world(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        map: MapId,
        branch: &str,
        actor: &str,
    ) -> Result<bool> {
        let head = catalog::head(tx, scope, map, branch)?;
        Ok(self.edit_grants(tx, scope, map, actor, head)?.0)
    }

    /// Inspect a persistent lease after a host restart. The caller must
    /// establish that the previous engine writer has stopped before recovery.
    pub fn writer_generation(&self, scope: &str, map: MapId, branch: &str) -> Result<Option<u64>> {
        let key = (scope.to_owned(), map, branch.to_owned());
        Ok(self
            .store
            .read(|tx| Ok(tx.get(WRITERS, &key)?.map(|row| row.version)))?)
    }

    /// Retire an observed abandoned writer. A later owner can never be evicted
    /// with the old generation. Only the trusted build host may perform recovery.
    /// A session whose last save failed is refused, see [`Self::abandon_session`].
    pub fn recover_workspace(
        &self,
        scope: &str,
        map: MapId,
        branch: &str,
        generation: u64,
    ) -> Result<()> {
        if generation == 0 {
            return Err(WorldError::Conflict);
        }
        let key = (scope.to_owned(), map, branch.to_owned());
        self.store.write(|tx| {
            if tx.get(CLOSING, &key)?.is_some() {
                return Err(WorldError::Conflict.into());
            }
            tx.delete(WRITERS, &key, Some(generation))?;
            Ok(())
        })?;
        Ok(())
    }

    /// Retire every writer of a scope that no last save waits for, and return
    /// the branches with the retired generations. For a host that owns the
    /// store alone, before it opens its first world: whatever is claimed then
    /// was left by a host that was killed.
    pub fn retire_writers(&self, scope: &str) -> Result<Vec<(MapId, String, u64)>> {
        Ok(self.store.write(|tx| {
            let mut left = Vec::new();
            tx.visit(WRITERS, |key: Branch, row| {
                if key.0 == scope {
                    left.push((key, row.version));
                }
                Ok(())
            })?;
            let mut retired = Vec::new();
            for (key, generation) in left {
                if tx.get(CLOSING, &key)?.is_none() {
                    tx.delete(WRITERS, &key, Some(generation))?;
                    retired.push((key.1, key.2, generation));
                }
            }
            Ok(retired)
        })?)
    }

    /// Claim one writer atomically. Concurrent claimants receive a conflict.
    pub fn open_workspace(&self, scope: &str, map: MapId, branch: &str) -> Result<Workspace> {
        let key = (scope.to_owned(), map, branch.to_owned());
        Ok(self.store.write(|tx| {
            let base = catalog::head(tx, scope, map, branch)?;
            let generation = tx.put(WRITERS, &key, &base, Some(0))?;
            Ok(Workspace {
                key,
                generation,
                base,
            })
        })?)
    }

    /// Release only this writer's lease. Stale handles cannot release a successor.
    pub fn close_workspace(&self, workspace: &Workspace) -> Result<()> {
        self.store.write(|tx| {
            workspace.check(tx)?;
            tx.delete(WRITERS, &workspace.key, Some(workspace.generation))?;
            tx.delete(CLOSING, &workspace.key, None)?;
            Ok(())
        })?;
        Ok(())
    }

    /// Import the immutable checkpoint named by an engine `Saved` receipt. Use
    /// the digest from that save, never a guess based on the mutable overlay.
    /// A COW save must bind to the exact exported base, even when no region
    /// changed. Use [Self::checkpoint_writable] for a complete writable save.
    ///
    /// No bulk edit may finish between that save and this call: the finished
    /// edits of the session are marked as published here, also one that the
    /// save does not hold.
    pub fn checkpoint(
        &self,
        workspace: &Workspace,
        expected: BlobId,
        root: &Path,
        digest: BlobId,
    ) -> Result<BlobId> {
        self.publish_save(workspace, expected, root, digest, true, None)
    }

    /// Record a complete writable world, such as a generator's first save or
    /// an explicitly converted private copy. Never accept a partial overlay.
    /// As for [Self::checkpoint], no bulk edit may finish after the save.
    /// `placements` replaces the placed models of the map, if it is given.
    pub fn checkpoint_writable(
        &self,
        workspace: &Workspace,
        expected: BlobId,
        root: &Path,
        digest: BlobId,
        placements: Option<BTreeMap<String, Placement>>,
    ) -> Result<BlobId> {
        self.publish_save(workspace, expected, root, digest, false, placements)
    }

    fn publish_save(
        &self,
        workspace: &Workspace,
        expected: BlobId,
        root: &Path,
        digest: BlobId,
        overlay: bool,
        placements: Option<BTreeMap<String, Placement>>,
    ) -> Result<BlobId> {
        let (scope, map, branch) = &workspace.key;
        let check = |tx: &atoll_store::Snapshot| {
            workspace.check(tx)?;
            if catalog::head(tx, scope, *map, branch)? != expected {
                return Err(WorldError::Conflict.into());
            }
            Ok(())
        };
        self.store.read(check)?;
        tree::directory(root)?;
        let control = root.join(".atoll");
        tree::directory(&control)?;
        let saved = current(&control)?;
        if saved.digest != digest || saved.generation != workspace.generation {
            return Err(WorldError::Conflict);
        }
        let checkpoints = control.join("checkpoints");
        tree::directory(&checkpoints)?;
        let path = checkpoints.join(digest.to_string());
        let verify = || -> Result<()> {
            if tree::digest(&path)? != digest.to_string() {
                return Err(invalid(
                    "CURRENT.digest",
                    "checkpoint failed tree verification",
                ));
            }
            Ok(())
        };
        verify()?;
        let binding = path.join(".atoll-base");
        if binding.try_exists()? != overlay {
            return Err(invalid(
                ".atoll-base",
                "save does not match the storage mode",
            ));
        }
        let base = if overlay {
            let base_hash = tree::read_small(&binding, ".atoll-base", 64)?;
            let temp = tempfile::tempdir()?;
            let source = temp.path().join("base");
            self.export(workspace.base, &source)?;
            if tree::digest(&source)?.as_bytes() != base_hash {
                return Err(invalid(".atoll-base", "checkpoint belongs to another base"));
            }
            Some(self.manifest(workspace.base)?)
        } else {
            None
        };
        let next = self.stage_tree(&path, Some(expected), base.as_ref(), placements)?;
        verify()?;
        if current(&control)? != saved {
            return Err(WorldError::Conflict);
        }
        self.store.write(|tx| {
            workspace.check(tx)?;
            catalog::advance(tx, scope, *map, branch, expected, &next)?;
            tx.append("map.checkpoint", (map, branch, expected, next.id()))?;
            // The undo history takes a session without this mark for lost.
            let branch = (scope.clone(), map.to_string(), branch.clone());
            atoll_store::edits::publish(tx, &branch, workspace.generation)?;
            Ok(())
        })?;
        Ok(next.id())
    }
}

#[cfg(test)]
mod tests;
