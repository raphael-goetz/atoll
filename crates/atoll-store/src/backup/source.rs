//! Which files of a data directory a generation holds.
//!
//! Included: every regular file and directory, with these exceptions.
//!
//! | Path | Why it is left out |
//! | --- | --- |
//! | `atoll.redb` | Replaced by the consistent logical snapshot. |
//! | `blobs/uploads/` | Temporary transfers and unreferenced parts awaiting garbage collection. |
//! | `blobs/private-exports/` | Short-lived privacy exports must not outlive their expiry in backups. |
//! | `proxy/sanctions/` | The edge rebuilds this derived database from the restored authority. |
//! | `node/<environment>/cache/` | Rebuilt from blobs on demand. |
//! | `node/<environment>/instances/<id>/<generation>/world/` | Disposable terrain for that process only. |
//! | `privacy-nodes/` | Original volumes of offline hosts, mounted only for privacy work. |
//! | `.atoll-privacy/` | Delivery receipts have no meaning after restore. |
//! | Node console and arena commands, packed map, live menu state and clicks | Transient deliveries belong to just one process. |
//! | Node result files already present in the snapshot | Control has the sealed round. Unacknowledged results stay. |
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
//! A persistent writer creates `.atoll` before it writes live data. Its generation
//! counter, its manifest and the one checkpoint the manifest names are kept;
//! restore copies that checkpoint back into the world directory. A running
//! server may publish the next checkpoint at any moment, so the manifest is
//! read exactly once per attempt and its text is what the generation stores.
//! A missing first checkpoint prevents publication of the generation.

mod item;

use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use super::{BackupError, repo::directory};
use crate::dump::Required;
pub(crate) use item::Item;
use item::sorted_names;

/// A persistent world, listed when its turn comes with [`world`].
pub(crate) struct World {
    relative: String,
    path: PathBuf,
    identity: (u64, u64),
}

/// One result of [`collect`].
pub(crate) enum Listed {
    Item(Item),
    World(World),
}

fn skipped_name(name: &str) -> bool {
    name == ".atoll-privacy"
        || name == "item-deliveries-v1.json"
        || (name.starts_with("furniture-v1-") && name.ends_with(".json"))
        || name.starts_with(".partial-")
        || name.starts_with(".tmp")
        || name.starts_with(".backup-")
}

pub(super) fn edge_cache(relative: &str) -> bool {
    Path::new(relative).starts_with("proxy/sanctions")
}

fn skipped_path(relative: &str, required: &Required) -> bool {
    edge_cache(relative)
        || matches!(
            relative,
            "atoll.redb" | "blobs/private-exports" | "blobs/uploads" | "build" | "privacy-nodes"
        )
        || node_dir(relative, "cache")
        || disposable_world(relative)
        || delivered_or_transient(relative, required)
}

// Only recognize the node's instance layout. Never skip a similarly named
// directory inside a world, a release or another installation resource.
fn delivered_or_transient(relative: &str, required: &Required) -> bool {
    let Some(node) = relative.strip_prefix("node/") else {
        return false;
    };
    let Some(instance) = node
        .strip_prefix("instances/")
        .or_else(|| node.split_once('/')?.1.strip_prefix("instances/"))
    else {
        return false;
    };
    let Some((id, path)) = instance.split_once('/') else {
        return false;
    };
    if let Some(file) = path.strip_prefix("data/results/") {
        return !file.contains('/') && (file.ends_with(".partial") || required.accepted(id, file));
    }
    // Never carry rejected payloads, including unreadable quarantine files.
    matches!(path, "data/clicks" | "data/live.json" | "data/refused")
        || path.split_once('/').is_some_and(|(generation, name)| {
            generation.parse::<u64>().is_ok()
                && matches!(name, "console" | "arena.json" | "arena-map.json" | "stop")
        })
}

// The node's artifact renderer puts temporary terrain in the numbered
// attempt directory. Persistent terrain lives in its sibling data/world.
fn disposable_world(relative: &str) -> bool {
    relative.ends_with("/world")
        && matches!(
            relative.split('/').collect::<Vec<_>>().as_slice(),
            ["node", "instances", _, generation, "world"]
                | ["node", _, "instances", _, generation, "world"]
                if generation.parse::<u64>().is_ok()
        )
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
/// Erasure uses it offline to publish a sanitized checkpoint.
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
            let mut input = item.open()?;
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
            item.check(&input)?;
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
pub(crate) fn collect(root: &Path, required: &Required) -> Result<Vec<Listed>, BackupError> {
    let mut items = Vec::new();
    walk(root, "", &mut items, required)?;
    Ok(items)
}

/// Read map references under the backup's existing collection pin. Opening
/// through BlobStore::get here could wait on our own pin behind a queued GC.
pub(crate) fn open_blob(root: &Path, id: crate::BlobId) -> Result<File, BackupError> {
    let id = id.to_string();
    let relative = format!("blobs/{}/{}", &id[..2], &id[2..]);
    let path = root.join(&relative);
    Item::listed(relative, path)?.open()
}

// A retained save is an immutable tree, not another running world.
pub(super) fn retained(path: &str) -> bool {
    path.starts_with("node/")
        && path.contains("/data/rollout-checkpoint")
        && matches!(
            path.split('/').collect::<Vec<_>>().as_slice(),
            ["node", "instances", _, "data", "rollout-checkpoint", ..]
                | ["node", _, "instances", _, "data", "rollout-checkpoint", ..]
        )
}

fn persistent_world(prefix: &str, names: &[String]) -> bool {
    // A managed instance's shared data/world is persistent even when its
    // entire control directory is missing. Other writers can choose any
    // location, but create .atoll before writing into the world.
    !prefix.is_empty()
        && (names.iter().any(|name| name == ".atoll")
            || (prefix.ends_with("/data/world")
                && matches!(
                    prefix.split('/').collect::<Vec<_>>().as_slice(),
                    ["node", "instances", _, "data", "world"]
                        | ["node", _, "instances", _, "data", "world"]
                )))
}

fn walk(
    dir: &Path,
    prefix: &str,
    items: &mut Vec<Listed>,
    required: &Required,
) -> Result<(), BackupError> {
    // Even temporary-looking names inside a retained checkpoint
    // contribute to the digest that the old writer will verify.
    if prefix.ends_with("/rollout-checkpoint") && retained(prefix) {
        return walk_all(dir, prefix, false, &mut |item| {
            items.push(Listed::Item(item));
            Ok(())
        });
    }
    let (metadata, names) = sorted_names(dir)?;
    if persistent_world(prefix, &names) {
        items.push(Listed::World(World {
            relative: prefix.into(),
            path: dir.into(),
            identity: (metadata.dev(), metadata.ino()),
        }));
        return Ok(());
    }
    for name in names {
        let relative = join(prefix, &name);
        if skipped_name(&name) || skipped_path(&relative, required) {
            continue;
        }
        let path = dir.join(name);
        let item = Item::listed(relative.clone(), path.clone())?;
        let directory = item.directory;
        items.push(Listed::Item(item));
        if directory {
            walk(&path, &relative, items, required)?;
        }
    }
    Ok(())
}

/// The items of one world, and what keeps their checkpoint in place while they
/// are read.
pub(crate) struct Held {
    pub items: Vec<Item>,
    pub hold: Option<File>,
    /// Local publication time of the captured checkpoint pointer, in Unix seconds.
    pub published_at: Option<u64>,
}

/// Take a shared lock on a checkpoint directory. A server removes a superseded
/// checkpoint only under an exclusive one (`prune` in
/// `crates/atoll-pumpkin/src/checkpoint.rs`). The lock ends with the process,
/// so a backup that dies holds nothing back.
#[cfg(unix)]
fn hold(checkpoint: &Path) -> Result<Option<File>, BackupError> {
    let directory = directory::open_dir(checkpoint, false)?;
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

/// A superseded checkpoint can disappear. Retry with a new pointer, but never
/// let a missing pointer or control file turn a discovered world into zero files.
pub(crate) fn world(world: &World) -> Result<Held, BackupError> {
    let (dir, prefix) = (world.path.as_path(), world.relative.as_str());
    let metadata = directory::open_dir(dir, false)?.metadata()?;
    if (metadata.dev(), metadata.ino()) != world.identity {
        return Err(BackupError::DamagedSource(
            "a world was replaced during backup".into(),
        ));
    }
    let control = dir.join(".atoll");
    let control_prefix = join(prefix, ".atoll");
    let listed = |name: &str| Item::listed(join(&control_prefix, name), control.join(name));
    let mut current = listed("CURRENT").map_err(|error| match error {
        BackupError::Io(e) if e.kind() == ErrorKind::NotFound => BackupError::DamagedSource(
            "a persistent world has no checkpoint. Save the world before backing up".into(),
        ),
        error => error,
    })?;
    let invalid = || BackupError::DamagedSource("invalid world checkpoint control files".into());
    let (text, published_at) = current.control_text()?;
    let digest = current_checkpoint(&text).ok_or_else(invalid)?;
    let saved = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("generation = "))
        .and_then(|number| number.parse::<u64>().ok())
        .ok_or_else(invalid)?;
    let counter = listed("generation").map_err(|error| match error {
        BackupError::Io(e) if e.kind() == ErrorKind::NotFound => invalid(),
        error => error,
    })?;
    let writer = counter
        .control_text()?
        .0
        .parse::<u64>()
        .map_err(|_| invalid())?;
    // A newly started writer can be ahead of its last published checkpoint.
    if saved == 0 || writer < saved || text.lines().count() != 2 {
        return Err(invalid());
    }
    let checkpoint = control.join("checkpoints").join(digest);
    let hold = hold(&checkpoint).map_err(|error| match error {
        BackupError::Io(e) if e.kind() == ErrorKind::NotFound => {
            BackupError::DamagedSource("a published world checkpoint is missing".into())
        }
        error => error,
    })?;
    let checkpoint_prefix = join(&join(&control_prefix, "checkpoints"), digest);
    current.content = Some(text);
    let mut items = vec![
        Item::listed(control_prefix.clone(), control.clone())?,
        listed("checkpoints")?,
        current,
        counter,
        Item::listed(checkpoint_prefix.clone(), checkpoint.clone())?,
    ];
    // A checkpoint is immutable once published, so walk all of it.
    walk_all(&checkpoint, "", false, &mut |mut item| {
        item.relative = join(&checkpoint_prefix, &item.relative);
        items.push(item);
        Ok(())
    })?;
    Ok(Held {
        items,
        hold,
        published_at,
    })
}

fn walk_all(
    dir: &Path,
    prefix: &str,
    live: bool,
    visit: &mut impl FnMut(Item) -> Result<(), BackupError>,
) -> Result<(), BackupError> {
    let (_, names) = sorted_names(dir)?;
    for name in names {
        let relative = join(prefix, &name);
        let path = dir.join(name);
        let item = Item::listed(relative.clone(), path.clone())?;
        let directory = item.directory;
        if relative == ".atoll" {
            if live && directory {
                continue;
            }
            return Err(BackupError::DamagedSource(
                "a checkpoint contains reserved world metadata".into(),
            ));
        }
        visit(item)?;
        if directory {
            walk_all(&path, &relative, false, visit)?;
        }
    }
    Ok(())
}
