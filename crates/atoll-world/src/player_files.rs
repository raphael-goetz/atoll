//! Private data in a writable server instance. A player file or an ownership
//! link is current game state until the world is retired or the player erased.
//! Only the engine's exclusive writer can replace files or retire checkpoints.

mod checkpoints;
mod entities;
mod kept;
mod lists;
mod reports;
mod temporary;

pub use entities::RegionCursor;
pub use kept::{KEPT, KEPT_STAGING, KEPT_SUFFIX, cleaned_digest, has_kept};
pub use lists::{expired_lists, held_bans};
pub use reports::{has_live_reports, live_report};
pub use temporary::{has_scratch, temporary_name};

use std::{
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    path::Path,
};

use atoll_store::BlobId;
use atoll_types::{NetworkId, PlayerId, Timestamp};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Result, WorldError, chunk, invalid, tree};

const FURNITURE: &str = "atoll-furniture.json";
const NOBODY: &str = "00000000-0000-0000-0000-000000000000";
const MAX_JSON: usize = 16 * 1024 * 1024;

/// Opaque, network-bound selector for a pending erasure. Never put the game
/// UUID in an outbox, a file name or a diagnostic.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selector {
    network: NetworkId,
    digest: BlobId,
}

impl Selector {
    /// Bind an authenticated game identity to its network.
    pub fn new(network: NetworkId, player: PlayerId) -> Self {
        Self {
            network,
            digest: BlobId::digest(format!("world-v1/{network}/{player}").as_bytes()),
        }
    }

    /// Check a UUID in any spelling accepted by the engine.
    pub fn matches(self, text: &str) -> bool {
        text.parse()
            .is_ok_and(|id: PlayerId| !id.0.is_nil() && self == Self::new(self.network, id))
    }
}

// Read each component without following a link, including a dangling link.
fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => Err(WorldError::Forbidden),
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn directory(path: &Path) -> Result<bool> {
    if !present(path)? {
        return Ok(false);
    }
    tree::directory(path)?;
    Ok(true)
}

fn damaged() -> WorldError {
    invalid("world", "Cannot read the server's saved player data")
}

fn json_file(path: &Path) -> Result<Value> {
    serde_json::from_slice(&tree::read_small(path, "world", MAX_JSON)?).map_err(|_| damaged())
}

fn sync(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    publish(path, bytes, None)
}

/// Atomically replace one private file below a verified instance directory.
/// Preserve the original timestamp when scrubbing a time-limited outbox file.
pub fn publish(path: &Path, bytes: &[u8], modified: Option<std::time::SystemTime>) -> Result<()> {
    let dir = path.parent().ok_or_else(damaged)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    if let Some(at) = modified {
        temp.as_file().set_modified(at)?;
    }
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    sync(dir)
}

fn replace_json(path: &Path, value: &Value) -> Result<()> {
    replace(path, &serde_json::to_vec(value).map_err(|_| damaged())?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Find,
    Export,
    Erase,
}

fn furniture(path: &Path, who: Selector, action: Action, rows: &mut Vec<Value>) -> Result<bool> {
    if !present(path)? {
        return Ok(false);
    }
    let mut saved = json_file(path)?;
    if saved["format"] != "atoll:furniture-world/v1" {
        return Err(damaged());
    }
    let mut changed = false;
    for piece in saved["pieces"].as_array_mut().ok_or_else(damaged)? {
        let owner = who.matches(piece["owner"].as_str().ok_or_else(damaged)?);
        let paying = match piece["stage"]["kind"].as_str() {
            Some("placing" | "removing") => {
                who.matches(piece["stage"]["player"].as_str().ok_or_else(damaged)?)
            }
            Some("ready" | "turning") => false,
            _ => return Err(damaged()),
        };
        if !owner && !paying {
            continue;
        }
        changed = true;
        match action {
            Action::Find => return Ok(true),
            Action::Export => {
                let cell: [i32; 3] =
                    serde_json::from_value(piece["cell"].clone()).map_err(|_| damaged())?;
                rows.push(json!({"furniture": cell, "owned":owner, "pending":paying}));
            }
            Action::Erase => {
                if owner {
                    piece["owner"] = json!(NOBODY);
                }
                // The erased inventory cannot settle an unfinished transfer.
                // Keep the piece and its cells, with no pending item payment.
                // Preserve someone else's in-flight removal and turn recovery.
                if paying {
                    piece["stage"] = json!({"kind":"ready"});
                }
            }
        }
    }
    if action == Action::Erase && changed {
        replace_json(path, &saved)?;
    }
    Ok(changed)
}

// Imported files may contain arbitrary extension keys, even in the default
// namespace. Only project the vanilla paths and counter names we recognize.
fn component(s: &str) -> bool {
    s.len() <= 128
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && s.parse::<PlayerId>().is_err()
}

fn advancement(name: &str) -> bool {
    name.len() <= 128
        && name.split_once('/').is_some_and(|(group, path)| {
            matches!(
                group,
                "minecraft:story"
                    | "minecraft:adventure"
                    | "minecraft:end"
                    | "minecraft:nether"
                    | "minecraft:husbandry"
                    | "minecraft:recipes"
            ) && path.split('/').all(component)
        })
}

fn statistic(category: &str) -> bool {
    matches!(
        category,
        "minecraft:mined"
            | "minecraft:crafted"
            | "minecraft:used"
            | "minecraft:broken"
            | "minecraft:picked_up"
            | "minecraft:dropped"
            | "minecraft:killed"
            | "minecraft:killed_by"
            | "minecraft:custom"
    )
}

fn project(path: &Path, kind: &str) -> Result<Value> {
    match kind {
        "data" => {
            tree::regular(path)?;
            let mut bytes = Vec::new();
            GzDecoder::new(File::open(path)?)
                .take(chunk::MAX_NBT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            Ok(json!({"save":chunk::player_summary(&bytes).map_err(|_| damaged())?}))
        }
        "stats" => {
            let input = json_file(path)?;
            let mut stats = json!({});
            for (category, group) in input["stats"].as_object().ok_or_else(damaged)? {
                if statistic(category)
                    && let Some(entries) = group.as_object()
                {
                    for (key, value) in entries {
                        if key.strip_prefix("minecraft:").is_some_and(component)
                            && value.as_i64().is_some_and(|n| i32::try_from(n).is_ok())
                        {
                            stats[category][key] = value.clone();
                        }
                    }
                }
            }
            Ok(json!({"statistics":stats}))
        }
        _ => {
            let input = json_file(path)?;
            let mut progress = json!({});
            for (id, value) in input.as_object().ok_or_else(damaged)? {
                if advancement(id) && value.is_object() {
                    progress[id] = json!({
                        "done":value["done"].as_bool(),
                        "criteria":value["criteria"].as_object().map_or(0, |v| v.len())
                    });
                }
            }
            Ok(json!({"advancements":progress}))
        }
    }
}

// The legacy layout is still a source: conversion moves it on first startup.
fn profile(root: &Path, who: Selector, action: Action, rows: &mut Vec<Value>) -> Result<bool> {
    if action == Action::Erase {
        temporary::files(root, true)?;
    }
    let mut found = furniture(&root.join(FURNITURE), who, action, rows)?;
    for legacy in [false, true] {
        let base = if legacy {
            root.to_owned()
        } else {
            root.join("players")
        };
        if !directory(&base)? {
            continue;
        }
        for kind in ["data", "stats", "advancements"] {
            let dir = base.join(if legacy && kind == "data" {
                "playerdata"
            } else {
                kind
            });
            if !directory(&dir)? {
                continue;
            }
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some((id, extension)) = name.to_str().and_then(|s| s.split_once('.')) else {
                    continue;
                };
                if !who.matches(id)
                    || !matches!(
                        extension,
                        "dat" | "dat.new" | "dat_old" | "dat.old" | "json" | "json.new"
                    )
                {
                    continue;
                }
                let path = entry.path();
                tree::regular(&path)?;
                found = true;
                match action {
                    Action::Find => return Ok(true),
                    Action::Export
                        if matches!(
                            (kind, extension),
                            ("data", "dat") | ("stats" | "advancements", "json")
                        ) =>
                    {
                        rows.push(project(&path, kind)?);
                    }
                    Action::Export => {}
                    Action::Erase => {
                        fs::remove_file(path)?;
                        sync(&dir)?;
                    }
                }
            }
        }
    }
    Ok(found)
}

fn world(root: &Path, who: Selector, action: Action, rows: &mut Vec<Value>) -> Result<bool> {
    let mut found = profile(root, who, action, rows)?;
    if action != Action::Find || !found {
        found |= entities::scan(root, who, action, rows)?;
    }
    Ok(found)
}

/// Read a managed live save in bounded region batches. Recovery copies are
/// never exported. The post-commit writer cleans them under the world lease.
pub fn inspect_page(
    instance: &Path,
    who: Selector,
    now: Timestamp,
    export: bool,
    cursor: Option<RegionCursor>,
) -> Result<(Vec<Value>, Option<RegionCursor>)> {
    let action = if export { Action::Export } else { Action::Find };
    let mut rows = Vec::new();
    if cursor.is_none() {
        lists::scan(instance, Some(who), Some(now), action, &mut rows)?;
    }
    let root = instance.join("world");
    if !directory(&root)? {
        if cursor.is_some() {
            return Err(damaged());
        }
        return Ok((rows, None));
    }
    if cursor.is_none() {
        profile(&root, who, action, &mut rows)?;
    }
    let (_, next) = entities::window(&root, who, action, &mut rows, cursor, 4)?;
    Ok((rows, next))
}

/// Discover even an interrupted save or a superseded checkpoint. Export only
/// live records, excluding recovery copies, paths, peer IDs and arbitrary text.
pub fn inspect(
    instance: &Path,
    who: Selector,
    now: Timestamp,
    export: bool,
) -> Result<(bool, Vec<Value>)> {
    let action = if export { Action::Export } else { Action::Find };
    let mut rows = Vec::new();
    let mut found = lists::scan(instance, Some(who), Some(now), action, &mut rows)?.0;
    let root = instance.join("world");
    if directory(&root)? {
        found |= world(&root, who, action, &mut rows)?;
        if !export && !found {
            found = checkpoints::discover(&root, who)?;
        }
    }
    if !export && !found {
        // The archive uses the canonical save. A stale report cannot add
        // another person's details, or an owner the world no longer has.
        // The copy from before an upgrade is no live record either.
        found = reports::mentions(instance, who)?
            || has_scratch(instance)?
            || checkpoints::discover_kept(instance, who)?;
    }
    Ok((found, rows))
}

fn lock(file: File) -> Result<Option<File>> {
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Apply pending selectors and prune the expired name cache. Returns false if
/// an engine is still writing. The caller must retain the selectors and retry
/// after drain, before the next process opens this instance.
pub fn clean(instance: &Path, pending: &[Selector], now: Timestamp) -> Result<bool> {
    clean_inner(instance, pending, Some(now))
}

/// Deliver committed erasures during the restore review period without
/// expiring unrelated cache entries or native restrictions.
pub fn erase_only(instance: &Path, pending: &[Selector]) -> Result<bool> {
    clean_inner(instance, pending, None)
}

fn clean_inner(instance: &Path, pending: &[Selector], now: Option<Timestamp>) -> Result<bool> {
    let file = instance.join(".atoll.lock");
    if present(&file)? {
        tree::regular(&file)?;
    } else if pending.is_empty()
        && !present(&instance.join("data"))?
        && !has_live_reports(instance)?
        && !has_scratch(instance)?
    {
        return Ok(true);
    }
    let lease = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(file)?;
    let Some(_lease) = lock(lease)? else {
        return Ok(false);
    };
    reports::clear(instance)?;
    temporary::clear_scratch(instance)?;
    if pending.is_empty() {
        lists::scan(instance, None, now, Action::Erase, &mut Vec::new())?;
        return Ok(true);
    }
    let root = instance.join("world");
    if directory(&root)? {
        // Same lock order as atoll-pumpkin's StorageConfig::open.
        #[cfg(unix)]
        let world_lease = File::open(&root)?;
        #[cfg(not(unix))]
        let world_lease = {
            let control = root.join(".atoll");
            tree::directory(&control)?;
            let file = control.join(".atoll.lock");
            tree::regular(&file)?;
            File::options().read(true).write(true).open(file)?
        };
        let Some(_writer) = lock(world_lease)? else {
            return Ok(false);
        };
        for &who in pending {
            world(&root, who, Action::Erase, &mut Vec::new())?;
            checkpoints::erase(instance, who)?;
        }
    }
    for &who in pending {
        checkpoints::erase_kept(instance, who)?;
        lists::scan(instance, Some(who), now, Action::Erase, &mut Vec::new())?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
