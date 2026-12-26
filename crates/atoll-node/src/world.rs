//! Prepare the persistent world before handing a rollout to its monitor.
//! Keep the pre-upgrade checkpoint beside the world: the engine can prune
//! its own copies and an installation backup still includes this one.

use std::{
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    path::Path,
};

use atoll_control::{Checkpoint, WorldChange};
use atoll_store::{
    BlobId,
    backup::{BackupError, world_digest_unless},
};
use tempfile::TempDir;

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error("world storage is unavailable")]
    Io(#[from] io::Error),
    #[error("world is in use")]
    Busy(#[from] TryLockError),
    #[error("cannot verify the checkpoint")]
    Read(#[from] BackupError),
    #[error("world checkpoint does not match the recorded save")]
    Mismatch,
    #[error("world has changed since its final checkpoint")]
    Changed,
}

impl Error {
    pub(super) fn reason(&self) -> &'static str {
        match self {
            Self::Io(error) if error.kind() == io::ErrorKind::StorageFull => "world_disk_full",
            Self::Io(_) => "world_checkpoint_unavailable",
            Self::Busy(_) => "world_in_use",
            Self::Read(_) | Self::Mismatch => "world_checkpoint_invalid",
            Self::Changed => "world_changed_since_checkpoint",
        }
    }
}

type Result<T = ()> = std::result::Result<T, Error>;

// An erasure finds the same names while the server is stopped.
use atoll_world::player_files::{
    KEPT as RETAINED, KEPT_STAGING as STAGE_PREFIX, KEPT_SUFFIX as STAGE_SUFFIX_LEN,
};

fn staging(data: &Path) -> Result<TempDir> {
    Ok(tempfile::Builder::new()
        .prefix(STAGE_PREFIX)
        .rand_bytes(STAGE_SUFFIX_LEN)
        .tempdir_in(data)?)
}

/// A stopped process can leave a partial copy or, after the exchange, the
/// old world. Reclaim only our staging directories under both writer locks
/// and only after verifying the source of the next copy.
fn reclaim(data: &Path) -> Result {
    for entry in fs::read_dir(data)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(STAGE_PREFIX))
            .is_some_and(|suffix| {
                suffix.len() == STAGE_SUFFIX_LEN
                    && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
            })
            && entry.file_type()?.is_dir()
        {
            let lease = File::open(entry.path())?;
            lease.try_lock()?;
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn directory(path: &Path) -> Result {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(Error::Mismatch);
    }
    Ok(())
}

fn read(path: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > 1024 {
        return Err(Error::Mismatch);
    }
    Ok(fs::read_to_string(path)?)
}

fn check(cancelled: &dyn Fn() -> bool) -> Result {
    if cancelled() {
        return Err(io::Error::from(io::ErrorKind::Interrupted).into());
    }
    Ok(())
}

fn verify_unless(path: &Path, expected: &Checkpoint, cancelled: &dyn Fn() -> bool) -> Result {
    if world_digest_unless(path, false, cancelled)? != expected.digest {
        return Err(Error::Mismatch);
    }
    Ok(())
}

fn cleaned(data: &Path, save: &Checkpoint) -> Result<Option<Checkpoint>> {
    let digest = save.digest.parse().map_err(|_| Error::Mismatch)?;
    let digest =
        atoll_world::player_files::cleaned_digest(data, digest).map_err(|error| match error {
            atoll_world::WorldError::Io(error) => Error::Io(error),
            _ => Error::Mismatch,
        })?;
    Ok(digest.map(|digest| Checkpoint {
        generation: save.generation,
        digest: digest.to_string(),
    }))
}

/// Check both the saved bytes and the stopped writer's copy. In particular,
/// a stray write after shutdown must not become the input to a migration.
pub(super) fn prepare_unless(
    data: &Path,
    change: &WorldChange,
    cancelled: &dyn Fn() -> bool,
) -> Result {
    check(cancelled)?;
    directory(data)?;
    let lock = data.join(".atoll.lock");
    if lock.is_symlink() {
        return Err(Error::Mismatch);
    }
    // Take the instance and world locks in the same order as the engine.
    let instance = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock)?;
    instance.try_lock()?;
    let world = data.join("world");
    directory(&world)?;
    let lease = File::open(&world)?;
    lease.try_lock()?;
    let control = world.join(".atoll");
    directory(&control)?;
    let generation: u64 = read(&control.join("generation"))?
        .parse()
        .map_err(|_| Error::Mismatch)?;
    let latest;
    let expected = match change {
        WorldChange::Verify(c) | WorldChange::Preserve(c) | WorldChange::Restore(c) => c,
        WorldChange::RestoreLatest => {
            latest = toml::from_str::<Checkpoint>(&read(&control.join("CURRENT"))?)
                .map_err(|_| Error::Mismatch)?;
            &latest
        }
    };
    if expected.generation == 0
        || expected.digest.parse::<BlobId>().is_err()
        || generation < expected.generation
    {
        return Err(Error::Mismatch);
    }
    // An erasure since that save gives its cleaned copies a new digest.
    let cleaned = cleaned(data, expected)?;
    let retained = data.join(RETAINED);
    if retained.try_exists()? || retained.is_symlink() {
        directory(&retained)?;
    }
    let kept = |save: &Checkpoint| retained.join(format!("{}-{}", save.generation, save.digest));
    if matches!(change, WorldChange::Restore(_)) {
        for save in cleaned.iter().chain([expected]) {
            let saved = kept(save);
            if saved.try_exists()? || saved.is_symlink() {
                verify_unless(&saved, save, cancelled)?;
                return restore(data, &world, &saved, save, generation, cancelled);
            }
        }
    }

    // The rollout can halt even before provisioning (for example if an
    // artifact cannot be fetched). In that case the final save is still
    // current and can be restored directly.
    let current: Checkpoint =
        toml::from_str(&read(&control.join("CURRENT"))?).map_err(|_| Error::Mismatch)?;
    if &current != expected && Some(&current) != cleaned.as_ref() {
        return Err(Error::Mismatch);
    }
    let expected = &current;
    let checkpoints = control.join("checkpoints");
    directory(&checkpoints)?;
    let source = checkpoints.join(&expected.digest);
    verify_unless(&source, expected, cancelled)?;
    if matches!(change, WorldChange::Restore(_) | WorldChange::RestoreLatest) {
        return restore(data, &world, &source, expected, generation, cancelled);
    }
    if generation != expected.generation
        || world_digest_unless(&world, true, cancelled)? != expected.digest
    {
        return Err(Error::Changed);
    }
    reclaim(data)?;
    if matches!(change, WorldChange::Preserve(_)) {
        let saved = kept(expected);
        if saved.try_exists()? {
            return verify_unless(&saved, expected, cancelled);
        }
        let stage = staging(data)?;
        let copy = stage.path().join(saved.file_name().ok_or(Error::Mismatch)?);
        fs::create_dir(&copy)?;
        // The engine removes superseded checkpoints under an exclusive
        // directory lock. Pin the source until the copy is complete.
        let pin = File::open(&source)?;
        pin.lock_shared()?;
        copy_tree(&source, &copy, cancelled)?;
        verify_unless(&copy, expected, cancelled)?;
        sync(stage.path())?;
        publish(data, stage, &retained, cancelled)?;
    }
    Ok(())
}

/// Build and verify a complete new world before replacing a single live
/// path. Keep the writer fence high even when the checkpoint is much older.
fn restore(
    data: &Path,
    world: &Path,
    saved: &Path,
    expected: &Checkpoint,
    generation: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result {
    reclaim(data)?;
    let stage = staging(data)?;
    let root = stage.path();
    let lease = File::open(root)?;
    lease.try_lock()?;
    copy_tree(saved, root, cancelled)?;
    verify_unless(root, expected, cancelled)?;
    let control = root.join(".atoll");
    let checkpoints = control.join("checkpoints");
    let checkpoint = checkpoints.join(&expected.digest);
    fs::create_dir_all(&checkpoint)?;
    copy_tree(saved, &checkpoint, cancelled)?;
    verify_unless(&checkpoint, expected, cancelled)?;
    sync(&checkpoints)?;
    let manifest = format!(
        "generation = {}\ndigest = \"{}\"\n",
        expected.generation, expected.digest
    );
    for (name, text) in [
        ("CURRENT", manifest),
        ("generation", generation.to_string()),
    ] {
        let mut file = File::create_new(control.join(name))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    sync(&control)?;
    sync(root)?;
    publish(data, stage, world, cancelled)
}

fn copy_tree(from: &Path, to: &Path, cancelled: &dyn Fn() -> bool) -> Result {
    check(cancelled)?;
    directory(from)?;
    for entry in fs::read_dir(from)? {
        check(cancelled)?;
        let entry = entry?;
        let path = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            fs::create_dir(&path)?;
            copy_tree(&entry.path(), &path, cancelled)?;
        } else if kind.is_file() {
            let mut file = File::create_new(path)?;
            let mut input = File::open(entry.path())?;
            loop {
                check(cancelled)?;
                if io::copy(&mut (&mut input).take(1024 * 1024), &mut file)? == 0 {
                    break;
                }
            }
            file.sync_all()?;
        } else {
            return Err(Error::Mismatch);
        }
    }
    sync(to)
}

fn sync(path: &Path) -> Result {
    Ok(File::open(path)?.sync_all()?)
}

/// A crash can leave a hidden staging copy, never an absent or mixed world.
/// On a filesystem without atomic exchange, leave the original in place.
fn publish(parent: &Path, stage: TempDir, target: &Path, cancelled: &dyn Fn() -> bool) -> Result {
    sync(parent)?;
    check(cancelled)?;
    if !target.try_exists()? {
        fs::rename(stage.path(), target)?;
        return sync(parent);
    }
    directory(target)?;
    exchange(stage.path(), target)?;
    let previous = stage.keep();
    sync(parent)?;
    if let Err(error) = fs::remove_dir_all(previous) {
        tracing::warn!(kind = ?error.kind(), "could not remove the previous world copy");
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn exchange(stage: &Path, target: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(
        CWD,
        stage,
        CWD,
        target,
        RenameFlags::EXCHANGE,
    )?)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn exchange(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::other(
        "this host cannot exchange world directories atomically",
    ))
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use atoll_store::backup::live_world_digest;

    fn prepare(data: &Path, change: &WorldChange) -> Result {
        prepare_unless(data, change, &|| false)
    }

    fn verify(path: &Path, expected: &Checkpoint) -> Result {
        verify_unless(path, expected, &|| false)
    }

    type Outcome<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

    fn saved(data: &Path) -> Outcome<Checkpoint> {
        let world = data.join("world");
        fs::create_dir_all(world.join("players/empty"))?;
        fs::write(world.join("players/items"), "old")?;
        let control = world.join(".atoll");
        let digest = live_world_digest(&world)?;
        let tree = control.join("checkpoints").join(&digest);
        let players = tree.join("players");
        fs::create_dir_all(&players)?;
        copy_tree(&world.join("players"), &players, &|| false)?;
        fs::write(control.join("generation"), "7")?;
        fs::write(
            control.join("CURRENT"),
            format!("generation = 7\ndigest = \"{digest}\"\n"),
        )?;
        Ok(Checkpoint {
            generation: 7,
            digest,
        })
    }

    #[test]
    fn a_verified_exit_does_not_authorize_another_or_changed_world() -> Outcome {
        let data = tempfile::tempdir()?;
        let root = data.path();
        let world = root.join("world");
        let checkpoint = saved(root)?;
        let check = WorldChange::Verify(checkpoint.clone());
        prepare(root, &check)?;
        let lease = File::open(&world)?;
        lease.try_lock()?;
        assert!(matches!(prepare(root, &check), Err(Error::Busy(_))));
        drop(lease);
        fs::write(world.join("players/items"), "changed")?;
        assert!(matches!(prepare(root, &check), Err(Error::Changed)));
        fs::write(world.join("players/items"), "old")?;
        fs::write(world.join(".atoll/generation"), "8")?;
        assert!(matches!(prepare(root, &check), Err(Error::Changed)));
        fs::write(world.join(".atoll/generation"), "7")?;
        fs::remove_dir(
            world
                .join(".atoll/checkpoints")
                .join(&checkpoint.digest)
                .join("players/empty"),
        )?;
        assert!(matches!(prepare(root, &check), Err(Error::Mismatch)));
        assert!(!root.join("rollout-checkpoint").exists());
        Ok(())
    }

    #[test]
    fn a_retry_reclaims_only_abandoned_rollout_copies_under_the_writer_locks() -> Outcome {
        let data = tempfile::tempdir()?;
        let root = data.path();
        let checkpoint = saved(root)?;
        let partial = staging(root)?.keep();
        fs::write(partial.join("unfinished"), "partial")?;
        let other = root.join(".tmp-rollout-v1-unrelated");
        fs::create_dir(&other)?;
        fs::write(other.join("keep"), "outside")?;
        let link = root.join(format!("{STAGE_PREFIX}0123456789abcdef"));
        std::os::unix::fs::symlink(&other, &link)?;
        let pin = WorldChange::Preserve(checkpoint.clone());
        let writer = File::open(root.join("world"))?;
        writer.try_lock()?;
        assert!(matches!(prepare(root, &pin), Err(Error::Busy(_))));
        assert!(partial.exists());
        drop(writer);
        prepare(root, &pin)?;
        assert!(!partial.exists());

        let old = staging(root)?.keep();
        fs::write(old.join("newer-version"), "discarded by rollback")?;
        prepare(root, &WorldChange::Restore(checkpoint))?;
        assert!(!old.exists());
        assert!(link.is_symlink());
        assert_eq!(fs::read(other.join("keep"))?, b"outside");
        Ok(())
    }

    #[test]
    fn repeating_an_interrupted_publication_preserves_the_fence_and_the_old_save() -> Outcome {
        let data = tempfile::tempdir()?;
        let root = data.path();
        let world = root.join("world");
        let checkpoint = saved(root)?;
        let pin = WorldChange::Preserve(checkpoint.clone());
        prepare(root, &pin)?;
        prepare(root, &pin)?;
        fs::write(world.join(".atoll/generation"), "11")?;
        fs::write(world.join("new"), "incompatible")?;
        fs::remove_dir_all(world.join("players"))?;
        let restore = WorldChange::Restore(checkpoint.clone());
        // A crash after the directory exchange but before the monitor starts
        // delivers the very same assignment again.
        prepare(root, &restore)?;
        prepare(root, &restore)?;
        assert_eq!(live_world_digest(&world)?, checkpoint.digest);
        assert!(world.join("players/empty").is_dir());
        assert_eq!(read(&world.join(".atoll/generation"))?, "11");
        let current: Checkpoint = toml::from_str(&read(&world.join(".atoll/CURRENT"))?)?;
        assert_eq!(current, checkpoint);
        verify(
            &world.join(".atoll/checkpoints").join(&current.digest),
            &current,
        )?;
        Ok(())
    }

    #[test]
    fn an_erasure_cleans_the_kept_world_and_the_upgrade_can_still_go_back() -> Outcome {
        use atoll_types::{NetworkId, PlayerId};
        use atoll_world::player_files::{Selector, erase_only, inspect};

        const PLAYER: &str = "00000000-0000-0000-0000-000000000001";
        const PEER: &str = "00000000-0000-0000-0000-000000000002";
        let data = tempfile::tempdir()?;
        let root = data.path();
        let world = root.join("world");
        let players = world.join("players/data");
        fs::create_dir_all(&players)?;
        for id in [PLAYER, PEER] {
            fs::write(players.join(format!("{id}.dat")), "items")?;
        }
        let checkpoint = saved(root)?;
        let network = NetworkId::generate();
        let who =
            |id: &str| -> Outcome<Selector> { Ok(Selector::new(network, id.parse::<PlayerId>()?)) };
        let gone = |id: &str| -> Outcome<bool> {
            Ok(!inspect(root, who(id)?, atoll_types::Timestamp::now(), false)?.0)
        };
        // Between the last save and the upgrade: the rollout has recorded
        // the digest of a save that no longer exists under this name.
        assert!(!gone(PLAYER)?);
        assert!(erase_only(root, &[who(PLAYER)?])?);
        assert!(gone(PLAYER)?);
        prepare(root, &WorldChange::Verify(checkpoint.clone()))?;
        prepare(root, &WorldChange::Preserve(checkpoint.clone()))?;
        prepare(root, &WorldChange::Preserve(checkpoint.clone()))?;

        // After the upgrade: only the kept copy still names this player.
        fs::write(world.join(".atoll/generation"), "11")?;
        fs::write(world.join("new"), "incompatible")?;
        fs::remove_dir_all(world.join("players"))?;
        fs::remove_dir_all(world.join(".atoll/checkpoints"))?;
        fs::remove_file(world.join(".atoll/CURRENT"))?;
        assert!(!gone(PEER)?);
        assert!(erase_only(root, &[who(PEER)?])?);
        assert!(gone(PEER)?);
        let restore = WorldChange::Restore(checkpoint);
        prepare(root, &restore)?;
        prepare(root, &restore)?;
        assert!(gone(PLAYER)? && gone(PEER)?);
        assert!(world.join("players/data").is_dir() && !world.join("new").exists());
        assert_eq!(fs::read_to_string(world.join("players/items"))?, "old");
        let current: Checkpoint = toml::from_str(&read(&world.join(".atoll/CURRENT"))?)?;
        assert_eq!(current.generation, 7);
        assert_eq!(live_world_digest(&world)?, current.digest);

        // A damaged copy cannot be restored, and an erasure deletes it.
        let kept = root.join(RETAINED).join(format!("7-{}", current.digest));
        fs::write(kept.join("players/items"), "damaged")?;
        assert!(erase_only(root, &[who(PLAYER)?])?);
        assert!(!kept.exists());
        fs::write(
            world.join(".atoll/CURRENT"),
            format!(
                "generation = 12\ndigest = \"{}\"\n",
                BlobId::digest(b"next")
            ),
        )?;
        let refused = prepare(root, &restore).unwrap_err();
        assert_eq!(refused.reason(), "world_checkpoint_invalid");
        Ok(())
    }

    #[test]
    fn an_upgrade_withdrawn_before_launch_can_use_the_original_checkpoint() -> Outcome {
        let data = tempfile::tempdir()?;
        let root = data.path();
        let checkpoint = saved(root)?;
        let world = root.join("world");
        let restore = WorldChange::Restore(checkpoint.clone());
        fs::write(world.join("players/items"), "interrupted")?;
        prepare(root, &restore)?;
        assert_eq!(live_world_digest(&world)?, checkpoint.digest);
        Ok(())
    }
}
