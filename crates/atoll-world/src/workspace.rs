//! Fenced build leases and the step 22 checkpoint handoff.

use std::path::Path;

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction};
use serde::Deserialize;

use crate::{MapId, MapStore, Result, WorldError, catalog, invalid, tree};

type Branch = (String, MapId, String);
// Table revisions stay unique even when an owner closes and reopens a branch.
const WRITERS: Table<Branch, BlobId> = Table::new("world.writers", 1);

pub(crate) fn leased(
    tx: &impl ReadTransaction,
    scope: &str,
    map: MapId,
    branch: &str,
) -> atoll_store::Result<bool> {
    Ok(tx
        .get(WRITERS, &(scope.into(), map, branch.into()))?
        .is_some())
}

/// Exclusive ownership of a branch's writable world. The base stays fixed while
/// successive checkpoints and optimistic metadata updates move the head.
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

impl MapStore {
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
            tx.delete(WRITERS, &key, Some(generation))?;
            Ok(())
        })?;
        Ok(())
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
            Ok(())
        })?;
        Ok(())
    }

    /// Import the immutable checkpoint named by an engine `Saved` receipt. Use
    /// the digest from that save, never a guess based on the mutable overlay.
    /// A COW save must bind to the exact exported base, even when no region
    /// changed. Use [Self::checkpoint_writable] for a complete writable save.
    pub fn checkpoint(
        &self,
        workspace: &Workspace,
        expected: BlobId,
        root: &Path,
        digest: BlobId,
    ) -> Result<BlobId> {
        self.publish_save(workspace, expected, root, digest, true)
    }

    /// Record a complete writable world, such as a generator's first save or
    /// an explicitly converted private copy. Never accept a partial overlay.
    pub fn checkpoint_writable(
        &self,
        workspace: &Workspace,
        expected: BlobId,
        root: &Path,
        digest: BlobId,
    ) -> Result<BlobId> {
        self.publish_save(workspace, expected, root, digest, false)
    }

    fn publish_save(
        &self,
        workspace: &Workspace,
        expected: BlobId,
        root: &Path,
        digest: BlobId,
        overlay: bool,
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
        let next = self.stage_tree(&path, Some(expected), base.as_ref())?;
        verify()?;
        if current(&control)? != saved {
            return Err(WorldError::Conflict);
        }
        self.store.write(|tx| {
            workspace.check(tx)?;
            catalog::advance(tx, scope, *map, branch, expected, &next)?;
            tx.append("map.checkpoint", (map, branch, expected, next.id()))?;
            Ok(())
        })?;
        Ok(next.id())
    }
}

#[cfg(test)]
mod tests;
