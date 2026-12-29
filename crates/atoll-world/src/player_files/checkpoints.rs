//! Never edit a digest-named checkpoint in place. The live world and its
//! latest good save can differ, so sanitize a copy of the save itself. Publish
//! its new name and CURRENT durably before retiring any copy. Repeating after
//! any interruption either finishes publication or retires the old tree.

use std::{
    fs::{self, File},
    io,
    path::Path,
};

use atoll_store::BlobId;
use serde::Deserialize;

use super::{
    Action, KEPT, Selector, damaged, directory, kept, present, replace, sync, temporary, world,
};
use crate::{Result, WorldError, tree};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    generation: u64,
    digest: BlobId,
}

fn manifest(control: &Path) -> Result<Option<Manifest>> {
    let path = control.join("CURRENT");
    if !present(&path)? {
        return Ok(None);
    }
    let bytes = tree::read_small(&path, "CURRENT", 256)?;
    let text = str::from_utf8(&bytes).map_err(|_| damaged())?;
    let receipt: Manifest = toml::from_str(text).map_err(|_| damaged())?;
    tree::directory(&control.join("checkpoints").join(receipt.digest.to_string()))?;
    Ok(Some(receipt))
}

// Neither kind can be named by CURRENT. An interrupted copy or removal
// may contain a truncated region, so never try to decode it as a save.
fn unpublished(name: &str) -> bool {
    temporary::temporary_name(name)
        || name
            .strip_prefix(".tmp-retired-")
            .is_some_and(|id| id.parse::<BlobId>().is_ok())
}

// The engine names a save by its digest. The node puts the generation of the
// writer in front of the copy it keeps for the way back.
fn digest_of(name: &str) -> Option<BlobId> {
    let digest = match name.split_once('-') {
        Some((generation, digest)) => {
            generation.parse::<u64>().ok()?;
            digest
        }
        None => name,
    };
    digest.parse().ok()
}

/// Digests of the published saves in one folder.
pub(super) fn names(saves: &Path) -> Result<Vec<BlobId>> {
    let mut found = Vec::new();
    if directory(saves)? {
        for entry in fs::read_dir(saves)? {
            found.extend(entry?.file_name().to_str().and_then(digest_of));
        }
    }
    Ok(found)
}

fn mentioned(saves: &Path, who: Selector) -> Result<bool> {
    if directory(saves)? {
        for entry in fs::read_dir(saves)? {
            let entry = entry?;
            let path = entry.path();
            tree::directory(&path)?;
            if entry.file_name().to_str().is_some_and(unpublished)
                || world(&path, who, Action::Find, &mut Vec::new())?
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) fn discover(root: &Path, who: Selector) -> Result<bool> {
    let control = root.join(".atoll");
    if !directory(&control)? {
        return Ok(false);
    }
    // The engine also stages a complete import directly under .atoll.
    if temporary::has_scratch(&control)? {
        return Ok(true);
    }
    mentioned(&control.join("checkpoints"), who)
}

/// Look into the copy kept for the way back from an upgrade.
pub(super) fn discover_kept(instance: &Path, who: Selector) -> Result<bool> {
    if kept::has_staged(instance)? {
        return Ok(true);
    }
    match mentioned(&instance.join(KEPT), who) {
        // Nobody can tell whose records an unreadable copy contains.
        // Erasure checks its digest before deciding whether to delete it.
        Err(error) if unusable(&error) => Ok(true),
        found => found,
    }
}

fn unusable(error: &WorldError) -> bool {
    // A full or unreachable disk says nothing about the copy. Try again later.
    !matches!(error, WorldError::Io(_))
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir(&dest)?;
            copy(&path, &dest)?;
        } else {
            tree::regular(&path)?;
            let mut out = File::create_new(dest)?;
            io::copy(&mut File::open(path)?, &mut out)?;
            out.sync_all()?;
        }
    }
    sync(to)
}

pub(super) fn erase(instance: &Path, who: Selector) -> Result<()> {
    let control = instance.join("world/.atoll");
    if !directory(&control)? {
        return Ok(());
    }
    // Conversion starts from a separate source and never resumes a staging
    // directory. The instance and world leases rule out a live conversion.
    temporary::clear_scratch(&control)?;
    let snapshots = control.join("checkpoints");
    let mut current = if directory(&snapshots)? {
        manifest(&control)?
    } else {
        None
    };
    readdress(&snapshots, |name| {
        let Some(cleaned) = clean(instance, &snapshots, name, who)? else {
            return Ok(false);
        };
        if let Some(receipt) = &mut current
            && Some(receipt.digest) == digest_of(name)
        {
            let generation = receipt.generation;
            let manifest = format!("generation = {generation}\ndigest = \"{cleaned}\"\n");
            replace(&control.join("CURRENT"), manifest.as_bytes())?;
            receipt.digest = cleaned;
        }
        Ok(true)
    })
}

/// Clean the copy kept for the way back from an upgrade. A damaged copy could
/// not be restored either, because the node verifies it first. Delete it, so
/// it cannot hold up the erasure. A rollback then stops with that reason.
pub(super) fn erase_kept(instance: &Path, who: Selector) -> Result<()> {
    kept::clear_staged(instance)?;
    let saves = instance.join(KEPT);
    readdress(&saves, |name| {
        let intact = tree::saved_digest(&saves.join(name))
            .map(|digest| digest_of(name).is_some_and(|id| id.to_string() == digest));
        match intact {
            // Failure to publish a replacement says nothing about the original.
            Ok(true) => Ok(clean(instance, &saves, name, who)?.is_some()),
            Err(error) if !unusable(&error) => Err(error),
            Ok(false) | Err(_) => {
                tracing::warn!(
                    "Deleted a damaged copy of a world from before an upgrade. That upgrade cannot be rolled back."
                );
                Ok(true)
            }
        }
    })
}

// Visit every published save and retire those the callback has replaced.
fn readdress(saves: &Path, mut replaced: impl FnMut(&str) -> Result<bool>) -> Result<()> {
    if !directory(saves)? {
        return Ok(());
    }
    let entries = fs::read_dir(saves)?.collect::<io::Result<Vec<_>>>()?;
    for entry in entries {
        let old = entry.path();
        tree::directory(&old)?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(damaged)?;
        if unpublished(name) {
            // An interrupted staging copy, never a published save. No engine
            // can still be writing while this process holds the world lease.
            fs::remove_dir_all(&old)?;
            sync(saves)?;
            continue;
        }
        let id = digest_of(name).ok_or_else(damaged)?;
        if !replaced(name)? {
            continue;
        }
        // A crash during recursive deletion must leave a recognizable
        // temporary tree, never a damaged digest-named checkpoint.
        let retired = saves.join(format!(".tmp-retired-{id}"));
        fs::rename(&old, &retired)?;
        sync(saves)?;
        fs::remove_dir_all(retired)?;
        sync(saves)?;
    }
    Ok(())
}

// Publish a cleaned copy under its own digest, or return None if the save
// does not mention the player. The caller retires the old copy.
fn clean(instance: &Path, saves: &Path, name: &str, who: Selector) -> Result<Option<BlobId>> {
    let old = saves.join(name);
    let id = digest_of(name).ok_or_else(damaged)?;
    if !world(&old, who, Action::Find, &mut Vec::new())? && !temporary::files(&old, false)? {
        return Ok(None);
    }
    let temp = tempfile::TempDir::new_in(saves)?;
    if tree::saved_digest(&old)? != id.to_string() {
        return Err(damaged());
    }
    copy(&old, temp.path())?;
    if tree::saved_digest(temp.path())? != id.to_string() {
        return Err(damaged());
    }
    world(temp.path(), who, Action::Erase, &mut Vec::new())?;
    let digest = tree::saved_digest(temp.path())?;
    let cleaned = digest.parse::<BlobId>().map_err(|_| damaged())?;
    if cleaned == id {
        return Err(damaged());
    }
    // A rollout still knows the old digest. Without this record a crash after
    // the next step would end its way back.
    kept::rename(instance, id, cleaned)?;
    let prefix = name.strip_suffix(&id.to_string()).ok_or_else(damaged)?;
    let target = saves.join(format!("{prefix}{digest}"));
    if directory(&target)? {
        if tree::saved_digest(&target)? != digest {
            return Err(damaged());
        }
    } else {
        fs::rename(temp.path(), &target)?;
        sync(saves)?;
    }
    Ok(Some(cleaned))
}
