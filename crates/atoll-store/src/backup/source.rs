//! Which files of a data directory a generation holds.
//!
//! Included: every regular file and directory, with these exceptions.
//!
//! | Path | Why it is left out |
//! | --- | --- |
//! | `atoll.redb` | Replaced by the consistent logical snapshot. |
//! | `blobs/private-exports/` | Short-lived privacy exports must not outlive their expiry in backups. |
//! | `node/<environment>/cache/` | Rebuilt from blobs on demand. |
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
//! restore copies that checkpoint back into the world directory. A running
//! server may publish the next checkpoint at any moment, so the manifest is
//! read exactly once per attempt and its text is what the generation stores.
//! The live files of a world without any checkpoint are kept as they are.

use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read},
    path::{Path, PathBuf},
};

use super::BackupError;

/// One item to back up, relative to the data directory.
pub(crate) struct Item {
    pub relative: String,
    pub path: PathBuf,
    pub directory: bool,
    pub mode: Option<u32>,
    /// Content that was read when the item was listed and must be stored
    /// instead of what the file holds later.
    pub content: Option<String>,
}

/// A persistent world, listed when its turn comes with [`world`].
pub(crate) struct World {
    relative: String,
    path: PathBuf,
}

/// One result of [`collect`].
pub(crate) enum Listed {
    Item(Item),
    World(World),
}

fn skipped_name(name: &str) -> bool {
    name.starts_with(".partial-") || name.starts_with(".tmp") || name.starts_with(".backup-")
}

fn skipped_path(relative: &str) -> bool {
    matches!(relative, "atoll.redb" | "blobs/private-exports" | "build")
        || node_dir(relative, "cache")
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

/// The hash that names a checkpoint, over its sorted tree. The definition
/// belongs to the server that writes checkpoints
/// (`crates/atoll-pumpkin/src/checkpoint.rs`): per entry a kind byte, the
/// length-prefixed relative path and, for a file, the hash of its content.
#[derive(Default)]
pub(crate) struct TreeHash(blake3::Hasher);

impl TreeHash {
    /// Add a file with its content hash, or a directory without one.
    pub(crate) fn add(&mut self, path: &str, content: Option<blake3::Hash>) {
        self.0.update(&[u8::from(content.is_none())]);
        self.0.update(&(path.len() as u64).to_le_bytes());
        self.0.update(path.as_bytes());
        if let Some(content) = content {
            self.0.update(content.as_bytes());
        }
    }

    pub(crate) fn finish(&self) -> String {
        self.0.finalize().to_hex().to_string()
    }
}

/// Compute the server's digest of an immutable checkpoint. Read each file
/// incrementally and refuse anything that cannot be restored as a normal
/// file or directory. The caller must keep the tree stable during the read.
pub fn checkpoint_digest(directory: &Path) -> Result<String, BackupError> {
    world_digest_unless(directory, false, &|| false)
}

/// Check a stopped world's data against a checkpoint, excluding only the
/// top-level control directory as the engine does. Hold the world lease
/// while comparing the digest and acting on it.
pub fn live_world_digest(directory: &Path) -> Result<String, BackupError> {
    world_digest_unless(directory, true, &|| false)
}

/// Hash a checkpoint or stopped live world, checking for withdrawal between
/// entries and chunks. Only a live world has a control directory to skip.
pub fn world_digest_unless(
    directory: &Path,
    live: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<String, BackupError> {
    if !fs::symlink_metadata(directory)?.is_dir() {
        return Err(BackupError::DamagedSource(
            "expected a checkpoint directory".into(),
        ));
    }
    let mut tree = TreeHash::default();
    let mut buffer = vec![0; 128 * 1024];
    walk_all(directory, "", live, &mut |item| {
        if cancelled() {
            return Err(io::Error::from(ErrorKind::Interrupted).into());
        }
        let content = if item.directory {
            None
        } else {
            let mut hash = blake3::Hasher::new();
            let mut input = File::open(&item.path)?;
            loop {
                if cancelled() {
                    return Err(io::Error::from(ErrorKind::Interrupted).into());
                }
                match input.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        hash.update(&buffer[..n]);
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error.into()),
                }
            }
            Some(hash.finalize())
        };
        tree.add(&item.relative, content);
        Ok(())
    })?;
    Ok(tree.finish())
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.into()
    } else {
        format!("{prefix}/{name}")
    }
}

/// List the items in a stable order: parents before children, names sorted.
pub(crate) fn collect(root: &Path) -> Result<Vec<Listed>, BackupError> {
    let mut items = Vec::new();
    walk(root, "", &mut items)?;
    Ok(items)
}

fn manifest(world: &Path) -> PathBuf {
    world.join(".atoll").join("CURRENT")
}

fn walk(dir: &Path, prefix: &str, items: &mut Vec<Listed>) -> Result<(), BackupError> {
    // This is an immutable pre-upgrade save, outside the engine's rotating
    // checkpoint directory. Even names like .tmp* are part of its digest.
    if prefix.ends_with("/data/rollout-checkpoint")
        && matches!(
            prefix.split('/').collect::<Vec<_>>().as_slice(),
            ["node", "instances", _, "data", "rollout-checkpoint"]
                | ["node", _, "instances", _, "data", "rollout-checkpoint"]
        )
    {
        return walk_all(dir, prefix, false, &mut |item| {
            items.push(Listed::Item(item));
            Ok(())
        });
    }
    let mut entries = match fs::read_dir(dir) {
        Ok(entries) => entries.collect::<io::Result<Vec<_>>>()?,
        // A directory removed while walking, such as a finished instance.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    entries.sort_by_key(|entry| entry.file_name());
    // Checked after the listing: a first checkpoint published in between
    // makes this directory a world and its live files are left out.
    if !prefix.is_empty() && fs::symlink_metadata(manifest(dir)).is_ok_and(|m| m.is_file()) {
        items.push(Listed::World(World {
            relative: prefix.into(),
            path: dir.into(),
        }));
        return Ok(());
    }
    for entry in entries {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let relative = join(prefix, &name);
        if skipped_name(&name)
            || skipped_path(&relative)
            || relative.ends_with("/.atoll/checkpoints")
            || relative.ends_with("/.atoll/CURRENT")
        {
            // The last two appear only while a world without a checkpoint
            // publishes its first one. The next generation holds it.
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
                content: None,
            };
            items.push(Listed::Item(item));
            walk(&entry.path(), &relative, items)?;
        } else if metadata.is_file() {
            items.push(Listed::Item(Item {
                relative,
                path: entry.path(),
                directory: false,
                mode: mode(&metadata),
                content: None,
            }));
        }
    }
    Ok(())
}

/// The items of one world, and what keeps their checkpoint in place while they
/// are read.
pub(crate) struct Held {
    pub items: Vec<Item>,
    pub hold: Option<File>,
}

/// Take a shared lock on a checkpoint directory. A server removes a superseded
/// checkpoint only under an exclusive one (`prune` in
/// `crates/atoll-pumpkin/src/checkpoint.rs`). The lock ends with the process,
/// so a backup that dies holds nothing back.
#[cfg(unix)]
fn hold(checkpoint: &Path) -> Result<Option<File>, BackupError> {
    let directory = File::open(checkpoint)?;
    match directory.lock_shared() {
        Ok(()) => Ok(Some(directory)),
        // Without locks on this filesystem a superseded checkpoint can still
        // disappear, and the caller starts over.
        Err(error) if error.kind() == ErrorKind::Unsupported => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(unix))]
fn hold(_: &Path) -> Result<Option<File>, BackupError> {
    Ok(None)
}

/// List a world's control files and the checkpoint its manifest names now.
/// `None` means the world was removed since [`collect`] saw it. An error can
/// mean that the checkpoint was superseded and pruned; the caller retries.
pub(crate) fn world(world: &World) -> Result<Option<Held>, BackupError> {
    let (dir, prefix) = (world.path.as_path(), world.relative.as_str());
    let manifest = manifest(dir);
    let text = match fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut items = Vec::new();
    let digest = current_checkpoint(&text)
        .ok_or_else(|| BackupError::DamagedSource(format!("{prefix}/.atoll/CURRENT")))?;
    let control = dir.join(".atoll");
    let checkpoint = control.join("checkpoints").join(digest);
    if !fs::symlink_metadata(&checkpoint).is_ok_and(|m| m.is_dir()) {
        return Err(BackupError::DamagedSource(format!(
            "{prefix}: world checkpoint {digest} is missing"
        )));
    }
    let hold = hold(&checkpoint)?;
    let control_prefix = join(prefix, ".atoll");
    for (relative, path, directory) in [
        (control_prefix.clone(), control.clone(), true),
        (
            join(&control_prefix, "checkpoints"),
            control.join("checkpoints"),
            true,
        ),
        (join(&control_prefix, "CURRENT"), manifest.clone(), false),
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
                content: (path == manifest).then(|| text.clone()),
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
        content: None,
    });
    // A checkpoint is immutable once published, so walk all of it.
    walk_all(&checkpoint, "", false, &mut |mut item| {
        item.relative = join(&checkpoint_prefix, &item.relative);
        items.push(item);
        Ok(())
    })?;
    Ok(Some(Held { items, hold }))
}

fn walk_all(
    dir: &Path,
    prefix: &str,
    live: bool,
    visit: &mut impl FnMut(Item) -> Result<(), BackupError>,
) -> Result<(), BackupError> {
    let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| BackupError::DamagedSource("non-UTF-8 checkpoint entry".into()))?;
        let relative = join(prefix, &name);
        let metadata = fs::symlink_metadata(entry.path())?;
        if live && relative == ".atoll" && metadata.is_dir() {
            continue;
        }
        if relative == ".atoll" || !(metadata.is_dir() || metadata.is_file()) {
            return Err(BackupError::DamagedSource(
                "unexpected checkpoint entry".into(),
            ));
        }
        visit(Item {
            relative: relative.clone(),
            path: entry.path(),
            directory: metadata.is_dir(),
            mode: mode(&metadata),
            content: None,
        })?;
        if metadata.is_dir() {
            walk_all(&entry.path(), &relative, false, visit)?;
        }
    }
    Ok(())
}
