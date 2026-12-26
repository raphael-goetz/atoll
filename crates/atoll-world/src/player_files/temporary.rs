//! Abandoned engine staging belongs to the same writer as the final save.
//! Only known unpublished names inside that writer's directories qualify.

use std::{fs, path::Path};

use super::{directory, present, sync};
use crate::{Result, WorldError, tree};

/// The default tempfile name used by the engine and node publishers.
pub fn temporary_name(name: &str) -> bool {
    name.strip_prefix(".tmp").is_some_and(|suffix| {
        suffix.len() == 6 && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
    })
}

pub(super) fn files(root: &Path, erase: bool) -> Result<bool> {
    let mut found = false;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(temporary_name) && !entry.file_type()?.is_dir() {
            if !erase {
                return Ok(true);
            }
            tree::regular(&entry.path())?;
            fs::remove_file(entry.path())?;
            found = true;
        }
    }
    if found {
        sync(root)?;
    }
    Ok(found)
}

// A conversion or a read-only overlay may have copied only one player or
// dimension directory when the process stopped, before level.dat existed.
fn scratch_save(entry: &fs::DirEntry) -> Result<bool> {
    if !entry.file_name().to_str().is_some_and(temporary_name) {
        return Ok(false);
    }
    let kind = entry.file_type()?;
    if kind.is_symlink() {
        return Err(WorldError::Forbidden);
    }
    if !kind.is_dir() {
        return Ok(false);
    }
    let root = entry.path();
    for name in [
        "players",
        "playerdata",
        "stats",
        "advancements",
        "entities",
        "dimensions",
        "DIM1",
        "DIM-1",
    ] {
        if directory(&root.join(name))? {
            return Ok(true);
        }
    }
    Ok(present(&root.join("level.dat"))? || present(&root.join(super::FURNITURE))?)
}

/// A read-only session can leave a private scratch save after process loss.
/// The next exclusive instance owner may discard that disposable overlay.
/// A partial copy cannot establish whose records it contains. Discover
/// it conservatively, without decoding or exporting any staged bytes.
pub fn has_scratch(instance: &Path) -> Result<bool> {
    for entry in fs::read_dir(instance)? {
        if scratch_save(&entry?)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn clear_scratch(instance: &Path) -> Result<()> {
    let mut removed = false;
    for entry in fs::read_dir(instance)? {
        let entry = entry?;
        if scratch_save(&entry)? {
            fs::remove_dir_all(entry.path())?;
            removed = true;
        }
    }
    if removed {
        sync(instance)?;
    }
    Ok(())
}
