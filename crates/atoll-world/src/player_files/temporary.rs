//! Abandoned engine staging belongs to the same writer as the final save.
//! Only known unpublished names inside that writer's directories qualify.

use std::{fs, path::Path};

use super::{Action, Selector, directory, present, sync, world};
use crate::{Result, tree};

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

/// A read-only session can leave a private scratch save after process loss.
/// The next exclusive instance owner may discard that disposable overlay.
pub fn has_scratch(instance: &Path) -> Result<bool> {
    for entry in fs::read_dir(instance)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(temporary_name) && entry.file_type()?.is_dir() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn scratch(instance: &Path, subject: Option<Selector>) -> Result<bool> {
    let mut removed = false;
    for entry in fs::read_dir(instance)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(temporary_name) || !entry.file_type()?.is_dir() {
            continue;
        }
        let root = entry.path();
        if let Some(who) = subject {
            if world(&root, who, Action::Find, &mut Vec::new())? {
                return Ok(true);
            }
        } else if present(&root.join("level.dat"))?
            || directory(&root.join("players"))?
            || directory(&root.join("playerdata"))?
            || present(&root.join(super::FURNITURE))?
        {
            fs::remove_dir_all(&root)?;
            removed = true;
        }
    }
    if removed {
        sync(instance)?;
    }
    Ok(false)
}
