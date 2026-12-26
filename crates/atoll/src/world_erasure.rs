//! Erase local node files which could otherwise be served or submitted again.
//! Apply the same rules to a backup's copy and to an earlier restored world.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Write,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use atoll_control::GameRecord;
use atoll_pumpkin::furniture::{FurnitureRecord, FurnitureStage};
use atoll_store::backup::{
    BackupError, Erasure, ErasureKey, FileEdit, FileFilter, checkpoint_digest,
};
use atoll_types::{NetworkId, PlayerId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn network(node: &Path) -> Result<NetworkId> {
    let read = |name: &str| -> Result<Option<Vec<u8>>> {
        let path = node.join(name);
        match path.symlink_metadata() {
            Ok(meta) => ensure!(meta.is_file(), "Invalid local node identity"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        Ok(Some(fs::read(path)?))
    };
    let mut binding = None;
    if let Some(bytes) = read("node.toml")? {
        let config: atoll_node::Config = toml::from_str(std::str::from_utf8(&bytes)?)
            .map_err(|_| anyhow::anyhow!("Cannot identify the node's network"))?;
        binding = Some((config.network_id, config.node_id, config.environment));
    }
    // Processes::open writes this binding before it creates any instances.
    // Check it here too: startup may repair node.toml only after replay.
    if let Some(bytes) = read("identity.json")? {
        let (_, network, id, environment): (String, NetworkId, atoll_types::NodeId, String) =
            serde_json::from_slice(&bytes)
                .map_err(|_| anyhow::anyhow!("Invalid local node identity"))?;
        let recorded = (network, id, environment);
        ensure!(
            binding
                .as_ref()
                .is_none_or(|configured| configured == &recorded),
            "The local node settings disagree with its recorded identity"
        );
        binding = Some(recorded);
    }
    Ok(binding.context("Missing local node identity")?.0)
}

// Provisioning writes the keys before the network and node exist. A snapshot
// at that point has no server files to erase and must be able to finish setup.
fn unprovisioned(node: &Path) -> Result<bool> {
    for entry in fs::read_dir(node)? {
        let entry = entry?;
        let name = entry.file_name();
        if !entry.file_type()?.is_file()
            || !matches!(
                name.to_str(),
                Some("identity.key" | "forwarding.secret" | "agent.lock")
            )
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) struct WorldFiles;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selector<'a> {
    version: u8,
    network: NetworkId,
    player: &'a str,
    #[serde(borrow)]
    winners: Vec<&'a str>,
    key_check: &'a str,
}

#[derive(Default)]
struct Selectors<'a> {
    players: BTreeSet<&'a str>,
    winners: BTreeSet<&'a str>,
}

impl Selectors<'_> {
    fn player(&self, key: &ErasureKey, network: NetworkId, player: PlayerId) -> bool {
        self.players.contains(
            key.digest("player", &format!("{network}/{player}"))
                .as_str(),
        )
    }

    fn winner(&self, key: &ErasureKey, network: NetworkId, name: &str) -> bool {
        let value = format!("{network}/{}", name.to_ascii_lowercase());
        self.winners.contains(key.digest("winner", &value).as_str())
    }
}

// Verify the entire queue before changing any files. A syntactically valid
// replacement key would otherwise match nobody and retire every decision.
fn selectors<'a>(
    key: &ErasureKey,
    active: impl IntoIterator<Item = &'a Erasure>,
) -> Result<BTreeMap<NetworkId, Selectors<'a>>, BackupError> {
    let invalid = || {
        BackupError::DamagedSource(
            "Cannot verify the local file erasures with this installation's erasure key".into(),
        )
    };
    let mut by_network = BTreeMap::<NetworkId, Selectors<'a>>::new();
    for decision in active {
        let replay = decision.replay.as_ref().ok_or_else(invalid)?;
        let Selector {
            version,
            network,
            player,
            winners,
            key_check,
        } = Selector::deserialize(replay).map_err(|_| invalid())?;
        let canonical = |value: &str| {
            blake3::Hash::from_hex(value).is_ok_and(|hash| hash.to_hex().as_str() == value)
        };
        let material = serde_json::to_string(&(version, network, player, &winners))?;
        if version != 1
            || !canonical(player)
            || !winners.iter().copied().all(canonical)
            || key.digest("file-selector", &material) != key_check
        {
            return Err(invalid());
        }
        let group = by_network.entry(network).or_default();
        group.players.insert(player);
        group.winners.extend(winners);
    }
    Ok(by_network)
}

// The previous process could only sanitize the backup copy. When the local
// node is offline, finish its live files and retire the temporary selectors.
pub(crate) fn finish_queued(store: &atoll_store::Store) -> Result<(), atoll_types::ApiError> {
    use atoll_store::{ReadTransaction, Storage, WriteTransaction, backup::FILE_ERASURES};
    use atoll_types::{ApiError, ErrorCode};
    let pending = store.read(|tx| tx.scan(FILE_ERASURES))?;
    if pending.is_empty() {
        return Ok(());
    }
    let invalid = || {
        ApiError::new(
            ErrorCode::Unavailable,
            "Cannot verify pending local file erasures. Check the original erasure key and restore the intact queue before restarting Atoll",
        )
    };
    let key = store.erasure_key().map_err(|_| invalid())?;
    let by_network =
        selectors(&key, pending.iter().map(|(_, row)| &row.value)).map_err(|_| invalid())?;
    erase_node(
        store.data_dir(),
        true,
        |network, player| by_network.get(&network).is_some_and(|s| s.player(&key, network, player)),
        |network, name| by_network.get(&network).is_some_and(|s| s.winner(&key, network, name)),
    )
    .map_err(|_| ApiError::new(
        ErrorCode::Unavailable,
        "Cannot finish privacy erasures on local files. Stop the node and its servers, check the world files and restart Atoll",
    ))?;
    store.write(|tx| {
        for (id, row) in &pending {
            tx.delete(FILE_ERASURES, id, Some(row.version))?;
        }
        Ok(())
    })?;
    Ok(())
}

impl FileFilter for WorldFiles {
    fn includes(&self, path: &Path) -> bool {
        sidecar(path).is_some() && path.iter().any(|part| part == "node")
    }

    fn edit(
        &self,
        data: &Path,
        path: &Path,
        bytes: &[u8],
        key: &ErasureKey,
        active: &[Erasure],
    ) -> Result<FileEdit, BackupError> {
        let Some(file) = sidecar(path) else {
            return Ok(FileEdit::Keep);
        };
        let node = data.join("node");
        if active.is_empty() || !path.starts_with(&node) {
            return Ok(FileEdit::Keep);
        }
        let local = network(&node).map_err(|_| {
            BackupError::DamagedSource("Cannot identify the local node for privacy erasure".into())
        })?;
        let by_network = selectors(key, active)?;
        let Some(group) = by_network.get(&local) else {
            return Ok(FileEdit::Keep);
        };
        let targets = Targets {
            player: &|id| group.player(key, local, id),
            winner: &|name| group.winner(key, local, name),
        };
        targets.edit(file, bytes).map_err(|_| {
            BackupError::DamagedSource("Cannot apply privacy erasures to local node files".into())
        })
    }
}

pub(crate) fn erase(
    data_dir: &Path,
    matches: impl Fn(NetworkId, PlayerId) -> bool,
    winner: impl Fn(NetworkId, &str) -> bool,
) -> Result<()> {
    erase_node(data_dir, false, matches, winner)
}

fn erase_node(
    data_dir: &Path,
    required: bool,
    matches: impl Fn(NetworkId, PlayerId) -> bool,
    winner: impl Fn(NetworkId, &str) -> bool,
) -> Result<()> {
    let node = data_dir.join("node");
    // Only the live queue proves the node existed. Do not lose that queue
    // while the volume is unmounted or an empty mount point is visible.
    match node.symlink_metadata() {
        Err(error) if !required && error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
        Ok(meta) => ensure!(meta.is_dir(), "Invalid local node directory"),
    }
    if unprovisioned(&node)? {
        ensure!(!required, "Missing local node identity");
        return Ok(());
    }
    // The local node takes this same lock before starting a process or
    // submitting any pending round. A remote node is outside this backup.
    let lock = node.join("agent.lock");
    let lease = if lock.try_exists()? {
        ensure!(lock.symlink_metadata()?.is_file(), "Invalid node lock");
        File::open(lock)?
    } else {
        File::create_new(lock)?
    };
    lease
        .try_lock()
        .context("Stop the local node before replaying erasures")?;
    let local = network(&node)?;
    let targets = Targets {
        player: &|id| matches(local, id),
        winner: &|name| winner(local, name),
    };
    targets.walk(&node, false, &mut apply)?;
    ensure!(
        network(&node)? == local,
        "The local node changed during erasure"
    );
    Ok(())
}

struct Targets<'a> {
    player: &'a dyn Fn(PlayerId) -> bool,
    winner: &'a dyn Fn(&str) -> bool,
}

// A detached monitor or its server can outlive the agent. Take their leases
// before changing the instance's shared data. Keep them through the whole walk.
fn leases(dir: &Path, entries: &[fs::DirEntry]) -> Result<Vec<File>> {
    let mut held = Vec::new();
    let mut lock = |path: &Path| -> Result<()> {
        let file = File::open(path)?;
        file.try_lock()
            .context("Stop the local servers before replaying erasures")?;
        held.push(file);
        Ok(())
    };
    let instance = dir
        .parent()
        .is_some_and(|parent| parent.ends_with("instances"));
    for entry in entries {
        let name = entry.file_name();
        if instance && name.to_str().is_some_and(|s| s.parse::<u64>().is_ok()) {
            directory(&entry.path())?;
            for name in ["monitor.lock", "server.lock"] {
                let path = entry.path().join(name);
                if path.try_exists()? {
                    ensure!(path.symlink_metadata()?.is_file(), "Invalid server lock");
                    lock(&path)?;
                }
            }
        } else if name == ".atoll.lock" {
            ensure!(entry.file_type()?.is_file(), "Invalid instance lock");
            lock(&entry.path())?;
        }
        #[cfg(unix)]
        if name == ".atoll" {
            lock(dir)?;
        }
    }
    Ok(held)
}

#[derive(Clone, Copy)]
enum Sidecar {
    Furniture,
    Result,
    Player(PlayerId),
    Disposable,
}

fn sidecar(path: &Path) -> Option<Sidecar> {
    let dir = path.parent()?;
    let name = path.file_name()?.to_str()?;
    if name == "atoll-furniture.json" {
        return Some(Sidecar::Furniture);
    }
    // Servers regenerate the cached pages from the records on startup.
    if dir.ends_with("data")
        && name
            .strip_prefix("furniture-v1-")
            .and_then(|s| s.strip_suffix(".json"))
            .is_some_and(|s| s.parse::<usize>().is_ok())
    {
        return Some(Sidecar::Disposable);
    }
    if dir.ends_with("data/results") || dir.ends_with("data/refused") {
        if name.ends_with(".partial") {
            return Some(Sidecar::Disposable);
        }
        if name.ends_with(".json") {
            return Some(Sidecar::Result);
        }
    }
    // Cover both the current layout and files waiting for world migration.
    let (id, extension) = name.split_once('.')?;
    if ((dir.ends_with("players/data") || dir.ends_with("playerdata"))
        && matches!(extension, "dat" | "dat.new" | "dat_old"))
        || ((dir.ends_with("stats") || dir.ends_with("advancements")) && extension == "json")
    {
        return Some(Sidecar::Player(id.parse().ok()?));
    }
    None
}

fn apply(path: &Path, edit: FileEdit) -> Result<()> {
    let parent = path.parent().context("Missing restore directory")?;
    match edit {
        FileEdit::Keep => return Ok(()),
        FileEdit::Replace(bytes) => {
            // Reuse a known scratch name. A crash before rename must not
            // leave a hidden copy naming players from later decisions.
            let scratch = parent.join(".tmp-erasure-write");
            if scratch.try_exists()? {
                fs::remove_file(&scratch)?;
            }
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&scratch)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(scratch, path)?;
        }
        FileEdit::Remove => fs::remove_file(path)?,
    }
    sync(parent)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Furniture {
    format: String,
    pieces: Vec<FurnitureRecord>,
    #[serde(default)]
    freed: Vec<[i32; 3]>,
}

impl Targets<'_> {
    fn furniture(&self, bytes: &[u8]) -> Result<FileEdit> {
        let mut world: Furniture = serde_json::from_slice(bytes)
            .map_err(|_| anyhow::anyhow!("Cannot read restored furniture records"))?;
        ensure!(
            world.format == "atoll:furniture-world/v1",
            "Unknown furniture format"
        );
        let matches = |id: Uuid| !id.is_nil() && (self.player)(PlayerId(id));
        let mut changed = false;
        world.pieces.retain_mut(|piece| {
            if matches(piece.owner) {
                // Nil means an unowned piece, as for furniture on a map.
                piece.owner = Uuid::nil();
                changed = true;
            }
            // The erasure also removes the player's inventory. Follow the
            // engine's recovery rule for a missing payment record: undo a
            // placement and cancel a removal. Other payers still settle at boot.
            match piece.stage {
                FurnitureStage::Placing { player } if matches(player) => {
                    changed = true;
                    world.freed.extend(&piece.cells);
                    return false;
                }
                FurnitureStage::Removing { player } if matches(player) => {
                    changed = true;
                    piece.stage = FurnitureStage::Ready;
                }
                _ => {}
            }
            true
        });
        if changed {
            return Ok(FileEdit::Replace(serde_json::to_vec(&world)?));
        }
        Ok(FileEdit::Keep)
    }

    fn result(&self, bytes: &[u8]) -> Result<FileEdit> {
        let mut record: GameRecord = serde_json::from_slice(bytes)
            .map_err(|_| anyhow::anyhow!("Cannot read a restored game result"))?;
        let mut valid = true;
        let mut keep = |id: &str| match id.parse() {
            Ok(player) => !(self.player)(player),
            Err(_) => {
                valid = false;
                false
            }
        };
        let before = record.placements.len() + record.stats.len();
        record.placements.retain(|p| keep(&p.player));
        record.stats.retain(|s| keep(&s.player));
        ensure!(valid, "Invalid player in a restored game result");
        if before == record.placements.len() + record.stats.len()
            && !record.winner.as_deref().is_some_and(self.winner)
        {
            return Ok(FileEdit::Keep);
        }
        // As in the registered game_results handler, keep the round key and
        // other players' scores. Both texts can include this player's name.
        record.winner = None;
        record.summary.clear();
        Ok(FileEdit::Replace(serde_json::to_vec(&record)?))
    }

    fn edit(&self, file: Sidecar, bytes: &[u8]) -> Result<FileEdit> {
        match file {
            Sidecar::Furniture => self.furniture(bytes),
            Sidecar::Result => self.result(bytes),
            Sidecar::Player(id) if !(self.player)(id) => Ok(FileEdit::Keep),
            Sidecar::Disposable | Sidecar::Player(_) => Ok(FileEdit::Remove),
        }
    }

    fn walk(
        &self,
        dir: &Path,
        snapshot: bool,
        apply: &mut dyn FnMut(&Path, FileEdit) -> Result<()>,
    ) -> Result<()> {
        let entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
        let _held = (!snapshot).then(|| leases(dir, &entries)).transpose()?;
        for entry in entries {
            if !snapshot && entry.file_name() == ".tmp-erasure-write" {
                if entry.path().try_exists()? {
                    fs::remove_file(entry.path())?;
                }
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if !snapshot
                    && entry.file_name() == ".atoll"
                    && (path.join("CURRENT").try_exists()?
                        || path.join("checkpoints").try_exists()?)
                {
                    self.checkpoints(&path)?;
                } else {
                    self.walk(&path, snapshot, apply)?;
                }
            } else {
                ensure!(
                    kind.is_file(),
                    "Unexpected link or special file in restored node"
                );
                if let Some(file) = sidecar(&path) {
                    let bytes = match file {
                        Sidecar::Furniture | Sidecar::Result => fs::read(&path)?,
                        _ => Vec::new(),
                    };
                    let edit = self.edit(file, &bytes)?;
                    if !matches!(edit, FileEdit::Keep) {
                        apply(&path, edit)?;
                    }
                }
            }
        }
        // A previous attempt can have stopped just after unlink or rename,
        // before its parent was synced. There may be no edit left to repeat.
        if !snapshot {
            sync(dir)?;
        }
        Ok(())
    }

    fn checkpoints(&self, control: &Path) -> Result<()> {
        let current = control.join("CURRENT");
        let checkpoints = control.join("checkpoints");
        directory(&checkpoints)?;
        let manifest = if current.try_exists()? {
            ensure!(
                current.symlink_metadata()?.is_file(),
                "Invalid checkpoint manifest"
            );
            Some(fs::read_to_string(&current)?)
        } else {
            None
        };
        let digest = if let Some(text) = manifest.as_deref() {
            let id = text
                .lines()
                .find_map(|line| line.strip_prefix("digest = \"")?.strip_suffix('"'))
                .context("Invalid checkpoint manifest")?;
            ensure!(
                blake3::Hash::from_hex(id)?.to_hex().as_str() == id,
                "Invalid checkpoint digest"
            );
            directory(&checkpoints.join(id))?;
            Some(id)
        } else {
            None
        };

        // A crash may leave an old checkpoint whose removal was interrupted.
        let previous = control.join(".tmp-erasure-previous");
        if previous.try_exists()? {
            let old = blake3::Hash::from_hex(fs::read_to_string(&previous)?)?;
            if Some(old.to_hex().as_str()) != digest {
                if let Some(id) = digest {
                    ensure!(
                        checkpoint_digest(&checkpoints.join(id))? == id,
                        "Damaged replacement checkpoint"
                    );
                }
                sync(control)?;
                retire(&checkpoints, &previous, &old.to_hex())?;
            }
        }

        // A restore has one snapshot. On restart after a live erasure the
        // engine may also have retained its predecessor and a dead writer's
        // staging copies. No writer holds this world now.
        let mut ids = Vec::new();
        let entries = fs::read_dir(&checkpoints)?.collect::<std::io::Result<Vec<_>>>()?;
        for entry in entries {
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("Invalid checkpoint name"))?;
            ensure!(entry.file_type()?.is_dir(), "Invalid checkpoint directory");
            if name.starts_with(".tmp") {
                fs::remove_dir_all(entry.path())?;
                sync(&checkpoints)?;
            } else {
                ensure!(
                    blake3::Hash::from_hex(&name)?.to_hex().as_str() == name,
                    "Invalid checkpoint name"
                );
                ids.push(name);
            }
        }
        for id in ids {
            let update = manifest.as_deref().filter(|_| digest == Some(id.as_str()));
            self.rewrite(control, &id, update)?;
        }
        Ok(())
    }

    fn rewrite(&self, control: &Path, digest: &str, manifest: Option<&str>) -> Result<()> {
        let checkpoints = control.join("checkpoints");
        let source = checkpoints.join(digest);
        let staging = checkpoints.join(".tmp-erasure");
        let previous = control.join(".tmp-erasure-previous");
        let mut edits = Vec::new();
        self.walk(&source, true, &mut |path, edit| {
            edits.push((path.strip_prefix(&source)?.to_owned(), edit));
            Ok(())
        })?;
        if edits.is_empty() {
            return Ok(());
        }
        #[cfg(unix)]
        let _lease = {
            let file = File::open(&source)?;
            file.try_lock()
                .context("A backup is still reading the checkpoint")?;
            file
        };
        ensure!(
            checkpoint_digest(&source)? == digest,
            "Damaged restored checkpoint"
        );
        link_tree(&source, &staging)?;
        for (path, edit) in edits {
            apply(&staging.join(path), edit)?;
        }
        let next = checkpoint_digest(&staging)?;
        ensure!(next != digest, "Checkpoint erasure made no change");
        let destination = checkpoints.join(&next);
        if destination.try_exists()? {
            // Interrupted between installing the new directory and CURRENT.
            directory(&destination)?;
            ensure!(
                checkpoint_digest(&destination)? == next,
                "Damaged replacement checkpoint"
            );
            fs::remove_dir_all(&staging)?;
        } else {
            fs::rename(&staging, &destination)?;
        }
        sync(&checkpoints)?;
        apply(&previous, FileEdit::Replace(digest.as_bytes().to_vec()))?;
        if let Some(text) = manifest {
            apply(
                &control.join("CURRENT"),
                FileEdit::Replace(text.replace(digest, &next).into_bytes()),
            )?;
        }
        retire(&checkpoints, &previous, digest)
    }
}

// Hard links keep the terrain on disk just once. Every changed file is
// replaced by rename or unlinked, never written through an existing inode.
fn link_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let dest = to.join(entry.file_name());
        if kind.is_dir() {
            link_tree(&entry.path(), &dest)?;
        } else {
            ensure!(
                kind.is_file(),
                "Unexpected link or special file in checkpoint"
            );
            if let Err(error) = fs::hard_link(entry.path(), &dest) {
                if !matches!(
                    error.kind(),
                    std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
                ) {
                    return Err(error.into());
                }
                fs::copy(entry.path(), &dest)?;
                File::open(dest)?.sync_all()?;
            }
        }
    }
    sync(to)
}

fn retire(checkpoints: &Path, marker: &Path, old: &str) -> Result<()> {
    let path = checkpoints.join(old);
    if path.try_exists()? {
        fs::remove_dir_all(path)?;
    }
    sync(checkpoints)?;
    apply(marker, FileEdit::Remove)
}

fn directory(path: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.is_dir(),
        "Invalid restored directory"
    );
    Ok(())
}

fn sync(dir: &Path) -> Result<()> {
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use atoll_pumpkin::furniture::saved_furniture;
    use atoll_store::{
        ReadTransaction, Storage, Store, WriteTransaction,
        backup::{BackupOptions, FILE_ERASURES, RecoveryKey, Repository},
    };
    use atoll_types::{ContentId, NodeId, Timestamp};
    use serde_json::{Value, json};

    use super::*;

    const ERASED: PlayerId = PlayerId(Uuid::from_u128(42));
    const OTHER: PlayerId = PlayerId(Uuid::from_u128(43));

    fn config(root: &Path) -> Result<NetworkId> {
        let network = NetworkId::generate();
        fs::create_dir(root.join("node"))?;
        fs::write(
            root.join("node/node.toml"),
            format!(
                "network_id = '{network}'\nnode_id = '{}'\nenvironment = 'dev'\n",
                NodeId::generate()
            ),
        )?;
        Ok(network)
    }

    fn furniture() -> Result<Vec<u8>> {
        let piece = |x: i32, owner: PlayerId, stage: Value| {
            json!({
                "id": Uuid::from_u128(x as u128),
                "definition": ContentId::generate(),
                "revision": 1,
                "model": "a".repeat(64),
                "item": ContentId::generate(),
                "owner": owner,
                "cell": [x, 1, 0],
                "height": 1.0,
                "turn": 0.0,
                "cells": [[x, 1, 0]],
                "stage": stage
            })
        };
        Ok(serde_json::to_vec(&json!({
            "format": "atoll:furniture-world/v1",
            "pieces": [
                piece(1, ERASED, json!({"kind":"ready"})),
                piece(2, OTHER, json!({"kind":"removing", "player":ERASED})),
                piece(3, ERASED, json!({"kind":"placing", "player":ERASED})),
                piece(4, ERASED, json!({"kind":"removing", "player":OTHER})),
            ],
            "freed": [[0, 1, 0]]
        }))?)
    }

    fn selector(key: &ErasureKey, network: NetworkId) -> Result<Erasure> {
        let player = key.digest("player", &format!("{network}/{ERASED}"));
        let winners = vec![key.digest("winner", &format!("{network}/fixture"))];
        let material = serde_json::to_string(&(1u8, network, &player, &winners))?;
        Ok(Erasure {
            erased_at: Timestamp::now(),
            expire_at: Timestamp::now(),
            repository: None,
            generations: None,
            replay: Some(json!({
                "version": 1,
                "network": network,
                "player": player,
                "winners": winners,
                "key_check": key.digest("file-selector", &material),
            })),
        })
    }

    #[test]
    fn new_backup_filters_the_authenticated_bytes_without_changing_the_live_world() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path();
        let key = Store::open(data)?.erasure_key()?;
        let network = config(data)?;
        let world = data.join("node/dev/instances/fixture/data/world");
        fs::create_dir_all(&world)?;
        let path = world.join("atoll-furniture.json");
        let original = furniture()?;
        // The writer may already have published a different copy at this path.
        fs::write(&path, "later")?;
        let targets = [selector(&key, network)?];
        assert!(WorldFiles.includes(&path));
        assert!(!WorldFiles.includes(&world.join("region/r.0.0.mca")));
        let FileEdit::Replace(cleaned) = WorldFiles.edit(data, &path, &original, &key, &targets)?
        else {
            anyhow::bail!("erased owner in new backup")
        };
        assert!(!String::from_utf8(cleaned)?.contains(&ERASED.to_string()));
        assert_eq!(fs::read_to_string(&path)?, "later");
        assert!(WorldFiles.edit(data, &path, b"{", &key, &targets).is_err());
        let player = |id| world.join(format!("players/data/{id}.dat"));
        assert!(matches!(
            WorldFiles.edit(data, &player(ERASED), b"", &key, &targets)?,
            FileEdit::Remove
        ));
        assert!(matches!(
            WorldFiles.edit(data, &player(OTHER), b"", &key, &targets)?,
            FileEdit::Keep
        ));
        let mut malformed = targets;
        let other = key.digest("winner", &format!("{network}/other"));
        malformed[0].replay.as_mut().context("missing selector")?["winners"][0] = json!(other);
        assert!(
            WorldFiles
                .edit(data, &path, &original, &key, &malformed)
                .is_err()
        );
        malformed[0].replay = Some(json!({"version": 1, "network": network, "player": "bad"}));
        assert!(
            WorldFiles
                .edit(data, &path, &original, &key, &malformed)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn an_unprovisioned_restore_can_start_but_a_missing_live_mount_keeps_its_queue() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path();
        let store = Store::open(data)?;
        let network = NetworkId::generate();
        let decision = selector(&store.erasure_key()?, network)?;
        let job = atoll_ops::jobs::JobId::generate().to_string();
        store.write(|tx| tx.put(FILE_ERASURES, &job, &decision, Some(0)).map(drop))?;
        let queued = || store.read(|tx| Ok(tx.get(FILE_ERASURES, &job)?.is_some()));
        let replay = || erase(data, |_, _| true, |_, _| false);
        let node = data.join("node");
        replay()?;
        assert!(finish_queued(&store).is_err());
        assert!(queued()?);
        fs::create_dir(&node)?;
        replay()?;
        assert!(finish_queued(&store).is_err());
        assert!(queued()?);
        fs::write(node.join("identity.key"), b"provisioning")?;
        fs::write(node.join("forwarding.secret"), b"provisioning")?;
        replay()?;

        let file = node.join("atoll-furniture.json");
        fs::write(&file, furniture()?)?;
        assert!(replay().is_err());
        assert!(finish_queued(&store).is_err());
        assert!(queued()?);
        // The recorded binding is enough to clean the volume before setup
        // regenerates the missing node.toml.
        fs::write(
            node.join("identity.json"),
            serde_json::to_vec(&("control", network, NodeId::generate(), "dev"))?,
        )?;
        finish_queued(&store)?;
        assert!(!queued()?);
        assert!(!fs::read_to_string(file)?.contains(&ERASED.to_string()));
        Ok(())
    }

    #[test]
    fn a_conflicting_node_network_stops_backup_and_replay_before_retiring_the_queue() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let data = dir.path();
        let store = Store::open(data)?;
        let network = config(data)?;
        let node = data.join("node");
        let settings = node.join("node.toml");
        let original = fs::read_to_string(&settings)?;
        let config: atoll_node::Config = toml::from_str(&original)?;
        fs::write(
            node.join("identity.json"),
            serde_json::to_vec(&("control", network, config.node_id, "dev"))?,
        )?;
        fs::write(
            &settings,
            original.replace(&network.to_string(), &NetworkId::generate().to_string()),
        )?;
        let file = node.join("atoll-furniture.json");
        let bytes = furniture()?;
        fs::write(&file, &bytes)?;
        let key = store.erasure_key()?;
        let active = [selector(&key, network)?];
        let job = atoll_ops::jobs::JobId::generate().to_string();
        store.write(|tx| tx.put(FILE_ERASURES, &job, &active[0], Some(0)).map(drop))?;
        let queued = || store.read(|tx| Ok(tx.get(FILE_ERASURES, &job)?.is_some()));
        assert!(WorldFiles.edit(data, &file, &bytes, &key, &active).is_err());
        assert!(erase(data, |_, _| true, |_, _| false).is_err());
        assert!(finish_queued(&store).is_err());
        assert!(queued()?);
        assert_eq!(fs::read(&file)?, bytes);
        fs::write(settings, original)?;
        finish_queued(&store)?;
        assert!(!queued()?);
        assert!(!fs::read_to_string(file)?.contains(&ERASED.to_string()));
        Ok(())
    }

    #[test]
    fn a_replacement_key_cannot_retire_the_queue_or_publish_an_unredacted_winner() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path();
        let store = Store::open(data)?;
        let network = config(data)?;
        let files = data.join("node/dev/instances/fixture/data/results");
        fs::create_dir_all(&files)?;
        let path = files.join("round.json");
        let bytes = serde_json::to_vec(&json!({
            "key":"round", "match_id":1, "game":"fixture", "version":"1",
            "digest":"b".repeat(64), "round":1, "outcome":"finished",
            "winner":"FiXtUrE", "summary":"round",
            "placements":[{"player":OTHER, "rank":2, "score":4}], "stats":[]
        }))?;
        fs::write(&path, &bytes)?;
        let key = store.erasure_key()?;
        let active = [selector(&key, network)?];
        let job = atoll_ops::jobs::JobId::generate().to_string();
        store.write(|tx| tx.put(FILE_ERASURES, &job, &active[0], Some(0)).map(drop))?;
        let queued = || store.read(|tx| Ok(tx.get(FILE_ERASURES, &job)?.is_some()));

        let key_path = data.join(".backup-erasures.key");
        let original = zeroize::Zeroizing::new(fs::read(&key_path)?);
        let mut changed = original.clone();
        changed[0] ^= 1;
        fs::write(&key_path, changed.as_slice())?;
        let replacement = store.erasure_key()?;
        assert!(
            WorldFiles
                .edit(data, &path, &bytes, &replacement, &active)
                .is_err()
        );
        assert!(finish_queued(&store).is_err());
        assert!(queued()?);
        assert_eq!(fs::read(&path)?, bytes);

        fs::write(key_path, original.as_slice())?;
        let elsewhere = [selector(&key, NetworkId::generate())?];
        assert!(matches!(
            WorldFiles.edit(data, &path, &bytes, &key, &elsewhere)?,
            FileEdit::Keep
        ));
        let FileEdit::Replace(filtered) = WorldFiles.edit(data, &path, &bytes, &key, &active)?
        else {
            anyhow::bail!("winner remained in the backup")
        };
        let record: GameRecord = serde_json::from_slice(&filtered)?;
        assert!(record.winner.is_none() && record.summary.is_empty());
        assert_eq!(record.placements[0].player, OTHER.to_string());
        finish_queued(&store)?;
        assert!(!queued()?);
        assert_eq!(fs::read(path)?, filtered);
        Ok(())
    }

    #[test]
    fn a_new_generation_with_an_old_checkpoint_restores_clean_without_replay() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("control");
        let store = Store::open(&data)?.with_backup_filter(WorldFiles);
        let decision = selector(&store.erasure_key()?, config(&data)?)?;
        let job = atoll_ops::jobs::JobId::generate().to_string();
        store.write(|tx| tx.put(FILE_ERASURES, &job, &decision, Some(0)).map(drop))?;
        let world = Path::new("node/dev/instances/fixture/data/world");
        let control = data.join(world).join(".atoll");
        let checkpoints = control.join("checkpoints");
        let initial = checkpoints.join(".tmp-fixture");
        fs::create_dir_all(initial.join("players/data"))?;
        let player = format!("players/data/{ERASED}.dat");
        fs::write(initial.join(&player), "inventory")?;
        let mut original = furniture()?;
        fs::write(initial.join("atoll-furniture.json"), &original)?;
        let id = checkpoint_digest(&initial)?;
        let source = checkpoints.join(&id);
        fs::rename(initial, &source)?;
        fs::write(
            control.join("CURRENT"),
            format!("generation = 3\ndigest = \"{id}\"\n"),
        )?;

        let recovery = RecoveryKey::generate()?;
        let repo = Repository::init(dir.path().join("backups"), &recovery.recipient())?;
        let options = BackupOptions {
            dedup_key: zeroize::Zeroizing::new([7; 32]),
            max_bytes: None,
            created_at: None,
        };
        let generation = store.backup(&repo, &options)?;
        assert!(
            repo.verify(&generation.id, Some(&recovery))?
                .problems
                .is_empty()
        );
        let target = dir.path().join("restored");
        let report = repo.restore(None, &recovery, &target)?;
        assert_eq!((report.worlds, report.erasures_staged), (1, 0));
        let clean = target.join(world);
        assert!(!clean.join(player).exists());
        assert!(!clean.join(".atoll/checkpoints").join(&id).exists());
        let text = fs::read_to_string(clean.join("atoll-furniture.json"))?;
        assert!(!text.contains(&ERASED.to_string()));
        assert_eq!(checkpoint_digest(&source)?, id);

        // Even a change erased by the filter must fail original verification.
        original.push(b' ');
        fs::write(source.join("atoll-furniture.json"), original)?;
        assert!(matches!(
            store.backup(&repo, &options),
            Err(BackupError::DamagedSource(_))
        ));
        Ok(())
    }

    #[test]
    fn replay_scrubs_both_world_copies_and_resumes_after_publishing_current() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let network = config(root)?;
        let data = root.join("node/dev/instances/fixture/data");
        let world = data.join("world");
        let control = world.join(".atoll");
        let checkpoints = control.join("checkpoints");
        let staged = checkpoints.join("initial");
        let original = furniture()?;
        for copy in [&world, &staged] {
            fs::create_dir_all(copy.join("players/data"))?;
            fs::write(copy.join("atoll-furniture.json"), &original)?;
            fs::write(copy.join("level.dat"), "terrain")?;
            for player in [ERASED, OTHER] {
                fs::write(copy.join(format!("players/data/{player}.dat")), "inventory")?;
            }
            fs::write(
                copy.join(format!("players/data/{ERASED}.dat.new")),
                "partial",
            )?;
        }
        let cached = data.join("furniture-v1-0.json");
        fs::write(&cached, "stale report")?;
        let old = checkpoint_digest(&staged)?;
        fs::rename(&staged, checkpoints.join(&old))?;
        let current = control.join("CURRENT");
        let manifest = format!("generation = 3\ndigest = \"{old}\"\n");
        fs::write(&current, &manifest)?;

        // The same UUID in another network gives no authority over this world.
        erase(root, |net, id| net != network && id == ERASED, |_, _| false)?;
        assert_eq!(fs::read_to_string(&current)?, manifest);
        assert_eq!(fs::read(world.join("atoll-furniture.json"))?, original);

        let replay = || erase(root, |net, id| net == network && id == ERASED, |_, _| false);
        replay()?;
        let new_manifest = fs::read_to_string(&current)?;
        let parsed: toml::Value = toml::from_str(&new_manifest)?;
        let next = parsed["digest"].as_str().context("missing digest")?;
        assert_ne!(next, old);
        assert_eq!(parsed["generation"].as_integer(), Some(3));
        assert!(!checkpoints.join(&old).exists());
        assert!(!cached.exists());
        let published = checkpoints.join(next);
        assert_eq!(checkpoint_digest(&published)?, next);
        for copy in [&published, &world] {
            assert_eq!(fs::read_to_string(copy.join("level.dat"))?, "terrain");
            let pieces = saved_furniture(copy)?;
            assert_eq!(pieces.len(), 2);
            assert!(pieces[0].owner.is_nil());
            assert_eq!(pieces[1].owner, OTHER.0);
            let text = fs::read_to_string(copy.join("atoll-furniture.json"))?;
            assert!(!text.contains(&ERASED.to_string()));
            let saved: Furniture = serde_json::from_str(&text)?;
            assert_eq!(saved.freed, [[0, 1, 0], [3, 1, 0]]);
            assert_eq!(
                saved.pieces[2].stage,
                FurnitureStage::Removing { player: OTHER.0 }
            );
            assert!(!copy.join(format!("players/data/{ERASED}.dat")).exists());
            assert!(!copy.join(format!("players/data/{ERASED}.dat.new")).exists());
            assert!(copy.join(format!("players/data/{OTHER}.dat")).exists());
        }

        // Recreate a stop after CURRENT was published and before the old
        // directory's last file could be removed.
        fs::create_dir(checkpoints.join(&old))?;
        fs::write(
            checkpoints.join(&old).join("atoll-furniture.json"),
            original,
        )?;
        fs::write(control.join(".tmp-erasure-previous"), &old)?;
        replay()?;
        assert!(!checkpoints.join(&old).exists());
        assert!(!control.join(".tmp-erasure-previous").exists());
        assert_eq!(fs::read_to_string(current)?, new_manifest);
        assert_eq!(checkpoint_digest(&published)?, next);
        Ok(())
    }

    #[test]
    fn queued_rounds_cannot_reintroduce_the_player() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let network = config(root)?;
        let data = root.join("node/dev/instances/fixture/data");
        let results = data.join("results");
        let refused = data.join("refused");
        fs::create_dir_all(&results)?;
        fs::create_dir(&refused)?;
        let mut round = json!({
            "key":"round", "match_id":1, "game":"fixture", "version":"1",
            "digest":"b".repeat(64), "round":1, "outcome":"finished",
            "winner":"team", "summary":"round",
            "placements":[{"player":ERASED, "rank":1, "score":4},
                          {"player":OTHER, "rank":2, "score":2}],
            "stats":[{"player":ERASED, "stat":"score", "delta":4}]
        });
        fs::write(results.join("1.json"), serde_json::to_vec(&round)?)?;
        fs::write(results.join("1.partial"), b"unfinished")?;
        round["placements"] = json!([]);
        round["stats"] = json!([]);
        round["winner"] = json!("fixture");
        fs::write(refused.join("2.json"), serde_json::to_vec(&round)?)?;
        erase(
            root,
            |net, id| net == network && id == ERASED,
            |net, name| net == network && name == "fixture",
        )?;
        let first: GameRecord = serde_json::from_slice(&fs::read(results.join("1.json"))?)?;
        assert_eq!(first.key, "round");
        assert_eq!(first.placements.len(), 1);
        assert_eq!(first.placements[0].player, OTHER.to_string());
        assert!(first.stats.is_empty() && first.winner.is_none() && first.summary.is_empty());
        assert!(!results.join("1.partial").exists());
        let second: GameRecord = serde_json::from_slice(&fs::read(refused.join("2.json"))?)?;
        assert!(second.winner.is_none() && second.summary.is_empty());
        Ok(())
    }

    #[test]
    fn a_restart_also_cleans_the_previous_checkpoint_and_refuses_a_detached_server() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        config(root)?;
        let instance = root.join("node/dev/instances/fixture");
        let control = instance.join("data/world/.atoll");
        let checkpoints = control.join("checkpoints");
        let staging = checkpoints.join(".tmp-fixture");
        let mut original = Vec::new();
        for generation in 1..=2 {
            fs::create_dir_all(&staging)?;
            fs::write(staging.join("level.dat"), [generation])?;
            fs::write(staging.join("atoll-furniture.json"), furniture()?)?;
            let digest = checkpoint_digest(&staging)?;
            fs::rename(&staging, checkpoints.join(&digest))?;
            fs::write(
                control.join("CURRENT"),
                format!("generation = {generation}\ndigest = \"{digest}\"\n"),
            )?;
            original.push(digest);
        }
        fs::create_dir(&staging)?;
        fs::write(staging.join("atoll-furniture.json"), b"unfinished")?;
        let process = instance.join("1");
        fs::create_dir(&process)?;
        let server = File::create(process.join("server.lock"))?;
        server.try_lock()?;
        let replay = || erase(root, |_, id| id == ERASED, |_, _| false);
        assert!(replay().is_err());
        assert!(original.iter().all(|id| checkpoints.join(id).exists()));
        drop(server);
        replay()?;
        assert!(original.iter().all(|id| !checkpoints.join(id).exists()));
        let remaining = fs::read_dir(checkpoints)?.collect::<std::io::Result<Vec<_>>>()?;
        assert_eq!(remaining.len(), 2);
        for entry in remaining {
            assert_eq!(
                entry.file_name().to_str(),
                Some(checkpoint_digest(&entry.path())?.as_str())
            );
            let text = fs::read_to_string(entry.path().join("atoll-furniture.json"))?;
            assert!(!text.contains(&ERASED.to_string()));
        }
        Ok(())
    }

    #[test]
    fn a_busy_node_or_unreadable_record_stops_replay() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        config(root)?;
        let replay = || erase(root, |_, _| true, |_, _| false);
        let lock = File::create(root.join("node/agent.lock"))?;
        lock.try_lock()?;
        assert!(replay().is_err());
        drop(lock);
        let file = root.join("node/atoll-furniture.json");
        fs::write(&file, b"{")?;
        assert!(replay().is_err());
        assert_eq!(fs::read(&file)?, b"{");
        fs::write(file, furniture()?)?;
        replay()?;
        Ok(())
    }
}
