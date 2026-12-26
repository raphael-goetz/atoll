//! Which files of a data directory a generation holds.
//!
//! Included: every regular file and directory, with these exceptions.
//!
//! | Path | Why it is left out |
//! | --- | --- |
//! | `atoll.redb` | Replaced by the consistent logical snapshot. |
//! | `blobs/private-exports/` | Short-lived privacy exports must not outlive their expiry in backups. |
//! | `privacy-nodes/` | Original volumes of offline hosts, mounted only for privacy work. |
//! | `node/<environment>/cache/` | Rebuilt from blobs on demand. |
//! | `.atoll-privacy/` | Delivery receipts have no meaning after restore. |
//! | node console commands, queued clicks, live reports | Live generation only. |
//! | `build/` | Working copies of open build worlds. Their revisions are in the store. |
//! | `.partial-*`, `.tmp*`, `.backup-*` | Staging files carry no state. |
//! | live files of a persistent world | Only the published checkpoint is consistent. |
//!
//! Instance records stay: after a restore the node finds monitors whose
//! processes no longer exist and releases those generations through its
//! normal lost-monitor path, so control learns that they ended.
//!
//! The node keeps running during a backup, and its files are read after the
//! store snapshot. They can therefore describe assignments that the snapshot
//! does not know. Restore leaves out `node/<environment>/cursor.json`, the
//! newest assignments the node had seen, and puts the file `restored` there.
//! It tells the node to match its instance records with the store once.
//!
//! A persistent world is a directory with `.atoll/CURRENT`. Its generation
//! counter, its manifest and the one checkpoint the manifest names are kept;
//! restore copies that checkpoint back into the world directory.

use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use super::BackupError;

/// One item to back up, relative to the data directory.
pub(crate) struct Item {
    pub relative: String,
    pub path: PathBuf,
    pub directory: bool,
    pub mode: Option<u32>,
}

fn skipped_name(name: &str) -> bool {
    name == ".atoll-privacy"
        || name == "item-deliveries-v1.json"
        || (name.starts_with("furniture-v1-") && name.ends_with(".json"))
        || name.starts_with(".partial-")
        || name.starts_with(".tmp")
        || name.starts_with(".backup-")
}

fn skipped_path(relative: &str) -> bool {
    matches!(
        relative,
        "atoll.redb" | "blobs/private-exports" | "build" | "privacy-nodes"
    ) || (relative.starts_with("node/")
        && relative.contains("/results/")
        && relative.ends_with(".partial"))
        || node_dir(relative, "cache")
        || (relative.starts_with("node/")
            && matches!(
                relative.split('/').collect::<Vec<_>>().as_slice(),
                ["node", _, "instances", _, "data", "live.json" | "clicks"]
                    | ["node", _, "instances", _, _, "console", _] if !relative.ends_with("/last")
            ))
}

/// `node/<name>` or `node/<environment>/<name>`.
pub(super) fn node_dir(relative: &str, name: &str) -> bool {
    let parts: Vec<&str> = relative.split('/').collect();
    matches!(parts.as_slice(), ["node", last] if *last == name)
        || matches!(parts.as_slice(), ["node", _, last] if *last == name)
}

#[cfg(unix)]
fn mode(metadata: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode(_: &fs::Metadata) -> Option<u32> {
    None
}

/// The checkpoint digest named by a world manifest.
pub(crate) fn current_checkpoint(manifest: &str) -> Option<&str> {
    manifest.lines().find_map(|line| {
        let value = line.strip_prefix("digest = \"")?.strip_suffix('"')?;
        (value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())).then_some(value)
    })
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.into()
    } else {
        format!("{prefix}/{name}")
    }
}

/// List the items in a stable order: parents before children, names sorted.
pub(crate) fn collect(root: &Path) -> Result<Vec<Item>, BackupError> {
    let mut items = Vec::new();
    walk(root, "", &mut items)?;
    Ok(items)
}

fn walk(dir: &Path, prefix: &str, items: &mut Vec<Item>) -> Result<(), BackupError> {
    let manifest = dir.join(".atoll").join("CURRENT");
    if !prefix.is_empty() && fs::symlink_metadata(&manifest).is_ok_and(|m| m.is_file()) {
        return world(dir, prefix, &manifest, items);
    }
    let mut entries = match fs::read_dir(dir) {
        Ok(entries) => entries.collect::<io::Result<Vec<_>>>()?,
        // A directory removed while walking, such as a finished instance.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let relative = join(prefix, &name);
        if skipped_name(&name) || skipped_path(&relative) {
            continue;
        }
        let metadata = match fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if metadata.is_dir() {
            let item = Item {
                relative: relative.clone(),
                path: entry.path(),
                directory: true,
                mode: mode(&metadata),
            };
            items.push(item);
            walk(&entry.path(), &relative, items)?;
        } else if metadata.is_file() {
            items.push(Item {
                relative,
                path: entry.path(),
                directory: false,
                mode: mode(&metadata),
            });
        }
    }
    Ok(())
}

fn world(
    dir: &Path,
    prefix: &str,
    manifest: &Path,
    items: &mut Vec<Item>,
) -> Result<(), BackupError> {
    let text = fs::read_to_string(manifest)?;
    let digest = current_checkpoint(&text)
        .ok_or_else(|| BackupError::DamagedSource(format!("{prefix}/.atoll/CURRENT")))?;
    let control = dir.join(".atoll");
    let checkpoint = control.join("checkpoints").join(digest);
    if !fs::symlink_metadata(&checkpoint).is_ok_and(|m| m.is_dir()) {
        return Err(BackupError::DamagedSource(format!(
            "{prefix}: world checkpoint {digest} is missing"
        )));
    }
    let control_prefix = join(prefix, ".atoll");
    for (relative, path, directory) in [
        (control_prefix.clone(), control.clone(), true),
        (
            join(&control_prefix, "checkpoints"),
            control.join("checkpoints"),
            true,
        ),
        (
            join(&control_prefix, "CURRENT"),
            manifest.to_path_buf(),
            false,
        ),
        (
            join(&control_prefix, "generation"),
            control.join("generation"),
            false,
        ),
    ] {
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_dir() == directory {
            items.push(Item {
                relative,
                path,
                directory,
                mode: mode(&metadata),
            });
        }
    }
    let checkpoint_prefix = join(&join(&control_prefix, "checkpoints"), digest);
    items.push(Item {
        relative: checkpoint_prefix.clone(),
        path: checkpoint.clone(),
        directory: true,
        mode: mode(&fs::symlink_metadata(&checkpoint)?),
    });
    // A checkpoint is immutable once published, so walk all of it.
    walk_all(&checkpoint, &checkpoint_prefix, items)
}

fn walk_all(dir: &Path, prefix: &str, items: &mut Vec<Item>) -> Result<(), BackupError> {
    let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let relative = join(prefix, &name);
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.is_dir() {
            items.push(Item {
                relative: relative.clone(),
                path: entry.path(),
                directory: true,
                mode: mode(&metadata),
            });
            walk_all(&entry.path(), &relative, items)?;
        } else if metadata.is_file() {
            items.push(Item {
                relative,
                path: entry.path(),
                directory: false,
                mode: mode(&metadata),
            });
        }
    }
    Ok(())
}
