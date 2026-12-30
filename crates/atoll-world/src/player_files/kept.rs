//! The world an upgrade keeps while the way back is open, and the new names
//! of cleaned saves. A rollout records the digest of the save it can return
//! to. An erasure changes that digest, so remember old and new name before a
//! cleaned copy is published. The file holds digests of whole worlds only.

use std::{collections::BTreeMap, fs, path::Path};

use atoll_store::BlobId;

use super::{MAX_JSON, checkpoints, damaged, directory, present, replace, sync};
use crate::{Result, tree};

/// Folder of the save from before an upgrade, beside the live world.
pub const KEPT: &str = "rollout-checkpoint";
/// Prefix of a copy the node has not published or has already replaced.
pub const KEPT_STAGING: &str = ".tmp-rollout-v1-";
/// Length of the random name after [KEPT_STAGING].
pub const KEPT_SUFFIX: usize = 16;
const RENAMED: &str = "rollout-checkpoint.json";

type Names = BTreeMap<String, BlobId>;

fn names(instance: &Path) -> Result<Names> {
    let path = instance.join(RENAMED);
    if !present(&path)? {
        return Ok(Names::new());
    }
    serde_json::from_slice(&tree::read_small(&path, RENAMED, MAX_JSON)?).map_err(|_| damaged())
}

fn latest(names: &Names, digest: BlobId) -> Option<BlobId> {
    let mut last = None;
    // Every step takes another entry, so a damaged file cannot loop.
    for _ in 0..names.len() {
        match names.get(&last.unwrap_or(digest).to_string()) {
            Some(next) => last = Some(*next),
            None => break,
        }
    }
    last
}

/// The digest of a save after erasures cleaned it, if any did.
pub fn cleaned_digest(instance: &Path, digest: BlobId) -> Result<Option<BlobId>> {
    Ok(latest(&names(instance)?, digest))
}

/// Record a new name before anything carries it. Keep single steps: after an
/// interruption the next attempt replaces the last one, which may have been
/// for a copy that was never published.
pub(super) fn rename(instance: &Path, old: BlobId, new: BlobId) -> Result<()> {
    let mut names = names(instance)?;
    names.insert(old.to_string(), new);
    // The new name is final, also if a save returns to an earlier state.
    names.remove(&new.to_string());
    // Forget names of saves that both the engine and the node have removed.
    let mut current = checkpoints::names(&instance.join("world/.atoll/checkpoints"))?;
    current.extend(checkpoints::names(&instance.join(KEPT))?);
    // Stop at a copy that still exists. Its next name may only be a plan
    // recorded just before a previous cleanup was interrupted.
    let mut known = names.clone();
    for id in &current {
        known.remove(&id.to_string());
    }
    names.retain(|_, next| {
        let last = latest(&known, *next).unwrap_or(*next);
        last == new || current.contains(&last)
    });
    let text = serde_json::to_vec(&names).map_err(|_| damaged())?;
    replace(&instance.join(RENAMED), &text)
}

fn staged(instance: &Path) -> Result<Vec<fs::DirEntry>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(instance)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(KEPT_STAGING))
            .is_some_and(|s| s.len() == KEPT_SUFFIX && s.bytes().all(|c| c.is_ascii_alphanumeric()))
            && entry.file_type()?.is_dir()
        {
            found.push(entry);
        }
    }
    Ok(found)
}

/// Whether an instance holds a save from before an upgrade, or a part of one.
pub fn has_kept(instance: &Path) -> Result<bool> {
    Ok(directory(&instance.join(KEPT))? || !staged(instance)?.is_empty())
}

/// Delete unpublished copies. The caller holds the instance lock, which the
/// node also takes before it stages one.
pub(super) fn clear_staged(instance: &Path) -> Result<()> {
    let found = staged(instance)?;
    for entry in &found {
        fs::remove_dir_all(entry.path())?;
    }
    if !found.is_empty() {
        sync(instance)?;
    }
    Ok(())
}

/// A partial copy cannot establish whose records it contains.
pub(super) fn has_staged(instance: &Path) -> Result<bool> {
    Ok(!staged(instance)?.is_empty())
}
