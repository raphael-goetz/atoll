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

use super::{Action, Selector, damaged, directory, present, replace, sync, temporary, world};
use crate::{Result, tree};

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

pub(super) fn discover(root: &Path, who: Selector) -> Result<bool> {
    let control = root.join(".atoll");
    if !directory(&control)? {
        return Ok(false);
    }
    // The engine also stages a complete import directly under .atoll.
    if temporary::has_scratch(&control)? {
        return Ok(true);
    }
    let snapshots = control.join("checkpoints");
    if directory(&snapshots)? {
        for entry in fs::read_dir(snapshots)? {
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

pub(super) fn erase(root: &Path, who: Selector) -> Result<()> {
    let control = root.join(".atoll");
    if !directory(&control)? {
        return Ok(());
    }
    // Conversion starts from a separate source and never resumes a staging
    // directory. The instance and world leases rule out a live conversion.
    temporary::clear_scratch(&control)?;
    let snapshots = control.join("checkpoints");
    if !directory(&snapshots)? {
        return Ok(());
    }
    let mut current = manifest(&control)?;
    let entries = fs::read_dir(&snapshots)?.collect::<io::Result<Vec<_>>>()?;
    for entry in entries {
        let old = entry.path();
        tree::directory(&old)?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(damaged)?;
        if unpublished(name) {
            // An interrupted staging copy, never a published save. No engine
            // can still be writing while this process holds the world lease.
            fs::remove_dir_all(&old)?;
            sync(&snapshots)?;
            continue;
        }
        let id = name.parse::<BlobId>().map_err(|_| damaged())?;
        if !world(&old, who, Action::Find, &mut Vec::new())? && !temporary::files(&old, false)? {
            continue;
        }
        let temp = tempfile::TempDir::new_in(&snapshots)?;
        if tree::saved_digest(&old)? != name {
            return Err(damaged());
        }
        copy(&old, temp.path())?;
        if tree::saved_digest(temp.path())? != name {
            return Err(damaged());
        }
        world(temp.path(), who, Action::Erase, &mut Vec::new())?;
        let digest = tree::saved_digest(temp.path())?;
        let target = snapshots.join(&digest);
        if digest == name {
            return Err(damaged());
        }
        if directory(&target)? {
            if tree::saved_digest(&target)? != digest {
                return Err(damaged());
            }
        } else {
            fs::rename(temp.path(), &target)?;
            sync(&snapshots)?;
        }
        if let Some(receipt) = &mut current
            && receipt.digest == id
        {
            let generation = receipt.generation;
            let manifest = format!("generation = {generation}\ndigest = \"{digest}\"\n");
            replace(&control.join("CURRENT"), manifest.as_bytes())?;
            receipt.digest = digest.parse()?;
        }
        // A crash during recursive deletion must leave a recognizable
        // temporary tree, never a damaged digest-named checkpoint.
        let retired = snapshots.join(format!(".tmp-retired-{name}"));
        fs::rename(&old, &retired)?;
        sync(&snapshots)?;
        fs::remove_dir_all(retired)?;
        sync(&snapshots)?;
    }
    Ok(())
}
