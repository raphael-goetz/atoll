//! Single-host ownership and durable publication of complete world snapshots.

mod pending;
mod stamp;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use stamp::Stamp;
use tempfile::{NamedTempFile, TempDir};

use crate::{EngineError, instance, storage::validate_tree};

/// Result of a completed checkpoint or final drain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SaveOutcome {
    /// World changes were discarded without publishing a checkpoint.
    Discarded,
    /// All required writes and the manifest were committed.
    Saved {
        /// Monotonic ownership generation for this world directory.
        generation: u64,
        /// BLAKE3 tree hash naming the immutable checkpoint directory.
        digest: String,
    },
}

/// A checkpoint taken beside the running game, published or not.
#[derive(Debug)]
pub struct BackgroundSave {
    /// What was published, or why nothing was.
    pub outcome: Result<SaveOutcome, EngineError>,
    /// What it cost the game, as far as it came.
    pub stalls: Stalls,
}

/// How long a checkpoint kept the game waiting. A step it did not reach is zero.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Stalls {
    /// The first tick, which only flushes.
    pub flush: Duration,
    /// The settling tick in all: it flushes again and copies the rest.
    pub settle: Duration,
    /// The copy within the settling tick.
    pub copy: Duration,
    /// Bytes that copy wrote.
    pub copied_bytes: u64,
}

/// Keep the OS lock through the last background write and manifest rename.
/// A new owner must acquire the same lock before advancing the generation.
pub(crate) struct Writer {
    root: PathBuf,
    control: PathBuf,
    generation: u64,
    lease: File,
    /// Number of the newest snapshot. An older one still being verified stops.
    latest: AtomicU64,
    /// Number of the newest snapshot `CURRENT` was written for.
    published: Mutex<u64>,
}

/// A file modified this shortly before it was copied may have changed again
/// within the resolution of its timestamp, so it is copied a second time.
const TIMESTAMP_SLACK: Duration = Duration::from_secs(2);

/// How long to wait between a flush and the pass that copies what it wrote, so
/// that those copies count as final.
pub(crate) const FLUSH_REST: Duration = Duration::from_millis(2500);

/// How much a checkpoint may copy while the game waits. Past this it is given
/// up before it copies anything. An upper bound: on a slow disk
/// [`SETTLE_BUDGET`] ends the copy long before.
pub(crate) const SETTLE_LIMIT: u64 = 256 * 1024 * 1024;

/// How long to search for changes and copy them while holding the save
/// barrier. Check the clock during the scan and between files and blocks.
/// An ongoing filesystem call or the removal of one deleted directory may
/// overrun. The flush before the copy is not part of this.
pub(crate) const SETTLE_BUDGET: Duration = Duration::from_millis(500);

/// Bytes copied between two looks at the clock.
const BLOCK: u64 = 1024 * 1024;

/// A private copy of a live world. [`Writer::draft`] fills it while the world
/// keeps changing, [`Writer::refresh`] repeats that for what changed since,
/// [`Writer::settle`] brings it up to one tick boundary by
/// copying only what changed since, and [`Writer::seal`] makes it durable,
/// verifies it and publishes it. [`Draft::remove`] deletes the copy.
pub(crate) struct Draft {
    staging: Staging,
    files: BTreeMap<PathBuf, Stamp>,
    /// Before settling, the newest snapshot when the draft was started. Then
    /// the number of this snapshot.
    pub(crate) number: u64,
    /// Bytes copied by the current pass, complete or not.
    pub(crate) copied: u64,
}

/// Where a draft lies. Deleting the copy of a large world takes seconds, and a
/// draft can be dropped anywhere: with a refused or unused tick command, on the
/// tick, or on an async worker with a cancelled checkpoint. A drop therefore
/// leaves the deletion to a thread of its own.
struct Staging {
    path: PathBuf,
    directory: Option<TempDir>,
}

impl Staging {
    fn new(checkpoints: &Path) -> io::Result<Self> {
        let directory = TempDir::new_in(checkpoints)?;
        Ok(Self {
            path: directory.path().to_owned(),
            directory: Some(directory),
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let Some(directory) = self.directory.take() else {
            return;
        };
        let removal = std::thread::Builder::new()
            .name("checkpoint-cleanup".into())
            .spawn(move || delete(directory));
        // Without a thread the closure was dropped here, and the copy with it.
        if let Err(error) = removal {
            tracing::warn!(%error, "could not start the removal of a checkpoint copy");
        }
    }
}

/// The threads that deleted a staging copy, for tests.
#[cfg(test)]
pub(crate) static DELETED: std::sync::Mutex<Vec<(PathBuf, std::thread::ThreadId)>> =
    std::sync::Mutex::new(Vec::new());

fn delete(directory: TempDir) {
    #[cfg(test)]
    DELETED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((directory.path().to_owned(), std::thread::current().id()));
    drop(directory);
}

/// How one pass over the world behaves.
#[derive(Clone, Copy)]
struct Pass<'a> {
    /// The world keeps changing meanwhile, so files may vanish or change.
    live: bool,
    /// Asked after every file and block whether to give up.
    stop: &'a dyn Fn() -> bool,
}

fn superseded() -> io::Error {
    io::Error::other("superseded by a newer checkpoint")
}

impl Draft {
    /// Delete the copy on this thread, which may take seconds.
    pub(crate) fn remove(mut self) {
        if let Some(directory) = self.staging.directory.take() {
            delete(directory);
        }
    }

    /// Bytes a settling pass would copy now.
    fn outstanding(
        &self,
        root: &Path,
        relative: &Path,
        pass: Pass<'_>,
        bytes: &mut u64,
    ) -> io::Result<()> {
        for entry in fs::read_dir(root.join(relative))? {
            if (pass.stop)() {
                return Err(superseded());
            }
            let entry = entry?;
            let name = entry.file_name();
            if relative.as_os_str().is_empty() && name == ".atoll" {
                continue;
            }
            let child = relative.join(name);
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.is_dir() {
                self.outstanding(root, &child, pass, bytes)?;
            } else if metadata.is_file() {
                let current = match self.files.get(&child) {
                    Some(stamp) => stamp.current(
                        &metadata,
                        &entry.path(),
                        &self.staging.path().join(&child),
                        pass,
                    )?,
                    None => false,
                };
                if !current {
                    *bytes = bytes.saturating_add(metadata.len());
                }
            } else {
                return Err(io::Error::other("unexpected link or special file in world"));
            }
        }
        Ok(())
    }

    /// Copy everything that differs from the last pass. What a live pass gets
    /// wrong, the settling pass repairs. A pass that stops leaves the draft
    /// incomplete, and only good for removal.
    fn sync(&mut self, root: &Path, relative: &Path, pass: Pass<'_>) -> io::Result<()> {
        let mut names = BTreeSet::new();
        let entries = match fs::read_dir(root.join(relative)) {
            Err(error) if pass.live && error.kind() == io::ErrorKind::NotFound => {
                return Ok(());
            }
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if relative.as_os_str().is_empty() && name == ".atoll" {
                continue;
            }
            let child = relative.join(&name);
            let target = self.staging.path().join(&child);
            let metadata = match fs::symlink_metadata(entry.path()) {
                Err(error) if pass.live && error.kind() == io::ErrorKind::NotFound => continue,
                metadata => metadata?,
            };
            if metadata.is_dir() {
                if target.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
                    fs::remove_file(&target)?;
                    self.files.remove(&child);
                }
                fs::create_dir_all(&target)?;
                self.sync(root, &child, pass)?;
            } else if metadata.is_file() {
                self.copy(&entry.path(), &child, &target, &metadata, pass)?;
            } else {
                return Err(io::Error::other("unexpected link or special file in world"));
            }
            names.insert(name);
            if (pass.stop)() {
                return Err(superseded());
            }
        }
        // Remove what the world deleted since the last pass.
        for entry in fs::read_dir(self.staging.path().join(relative))? {
            let entry = entry?;
            if names.contains(&entry.file_name()) {
                continue;
            }
            let child = relative.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
                self.files.retain(|path, _| !path.starts_with(&child));
            } else {
                fs::remove_file(entry.path())?;
                self.files.remove(&child);
            }
            if (pass.stop)() {
                return Err(superseded());
            }
        }
        Ok(())
    }

    fn copy(
        &mut self,
        source: &Path,
        child: &Path,
        target: &Path,
        metadata: &fs::Metadata,
        pass: Pass<'_>,
    ) -> io::Result<()> {
        if let Some(stamp) = self.files.get(child)
            && stamp.current(metadata, source, target, pass)?
        {
            return Ok(());
        }
        if target.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            fs::remove_dir_all(target)?;
            self.files.retain(|path, _| !path.starts_with(child));
        }
        let input = match File::open(source) {
            Err(error) if pass.live && error.kind() == io::ErrorKind::NotFound => {
                self.files.remove(child);
                return Ok(());
            }
            input => input?,
        };
        let stamp = Stamp::new(&input)?;
        if !stamp.matches(metadata)? {
            self.files.remove(child);
            return if pass.live {
                Ok(())
            } else {
                Err(io::Error::other("world file changed before copying"))
            };
        }
        let start = self.copied;
        // Truncates an earlier copy.
        let mut output = File::create(target)?;
        loop {
            let block = io::copy(&mut Read::take(&input, BLOCK), &mut output)?;
            self.copied += block;
            if block < BLOCK {
                break;
            }
            if (pass.stop)() {
                return Err(superseded());
            }
        }
        if self.copied - start != metadata.len()
            || !stamp.matches(&input.metadata()?)?
            || (!pass.live && !stamp.matches(&fs::symlink_metadata(source)?)?)
        {
            // A live pass can race a writer. Never reuse that partial copy.
            self.files.remove(child);
            if pass.live {
                return Ok(());
            }
            return Err(io::Error::other("world changed while it was copied"));
        }
        self.files.insert(child.to_owned(), stamp);
        Ok(())
    }
}

/// Bytes of a live world without its checkpoints.
fn size(root: &Path) -> io::Result<u64> {
    let mut bytes = 0;
    let mut pending = vec![root.to_owned()];
    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            if directory == root && entry.file_name() == ".atoll" {
                continue;
            }
            match fs::symlink_metadata(entry.path()) {
                Ok(metadata) if metadata.is_dir() => pending.push(entry.path()),
                Ok(metadata) => bytes += metadata.len(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(bytes)
}

/// Free bytes on the disk that holds `root`, if the system names it.
fn available(root: &Path) -> Option<u64> {
    let root = fs::canonicalize(root).ok()?;
    let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
    disks
        .iter()
        .filter(|disk| root.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().components().count())
        .map(|disk| disk.available_space())
}

/// Leave a tenth of the world's size for what the server writes meanwhile.
fn check_space(world: u64, available: Option<u64>) -> Result<(), EngineError> {
    let needed = world + world / 10;
    match available {
        Some(available) if available < needed => {
            Err(EngineError::CheckpointSpace { needed, available })
        }
        _ => Ok(()),
    }
}

/// Flush a private copy to disk before anything names it.
fn sync_tree(root: &Path, stop: &impl Fn() -> bool) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        if stop() {
            return Err(superseded());
        }
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path(), stop)?;
        } else {
            File::open(entry.path())?.sync_all()?;
        }
    }
    sync_directory(root)
}

impl Writer {
    pub(crate) fn acquire(root: &Path, requested: Option<u64>) -> Result<Self, EngineError> {
        if !cfg!(feature = "world-write") {
            return Err(EngineError::InvalidConfig(
                "world writer is not compiled in",
            ));
        }
        fs::create_dir_all(root)?;
        #[cfg(unix)]
        let lease = instance::lock_world(root, false)?;
        let control = root.join(".atoll");
        if control.is_symlink() {
            return Err(EngineError::InvalidConfig("linked world control directory"));
        }
        fs::create_dir_all(&control)?;
        #[cfg(not(unix))]
        let lease = instance::lock(&control)?;
        let file = control.join("generation");
        validate_tree(&file, false)?;
        let previous = match fs::read_to_string(&file) {
            Ok(value) => parse_generation(&value)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        let generation = requested
            .or_else(|| previous.checked_add(1))
            .filter(|value| *value > previous)
            .ok_or(EngineError::StaleWriter)?;
        // The last full copy may have taken all remaining space, even the
        // block needed to publish our generation. The world lease is held.
        if let Err(error) = pending::recover(&control) {
            tracing::warn!(%error, "could not reclaim an unfinished world checkpoint");
        }
        atomic_write(&control, "generation", &generation.to_string())?;
        sync_directory(root)?;
        // Only a server that died can have left these. It costs space, not
        // safety, so it never keeps the world from opening.
        if let Err(error) = remove_staging(&control.join("checkpoints")) {
            tracing::warn!(%error, "could not remove unfinished world checkpoints");
        }
        Ok(Self {
            root: root.to_owned(),
            control,
            generation,
            lease,
            latest: AtomicU64::new(0),
            published: Mutex::new(0),
        })
    }

    pub(crate) fn check(&self) -> Result<(), EngineError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let held = self.lease.metadata()?;
            let live = fs::metadata(&self.root)?;
            if (held.dev(), held.ino()) != (live.dev(), live.ino()) {
                return Err(EngineError::StaleWriter);
            }
        }
        let generation = fs::read_to_string(self.control.join("generation"))?;
        if parse_generation(&generation)? != self.generation {
            return Err(EngineError::StaleWriter);
        }
        Ok(())
    }

    /// The checkpoint directory, created on first use.
    fn checkpoints(&self) -> Result<PathBuf, EngineError> {
        if !cfg!(feature = "world-write") {
            return Err(EngineError::InvalidConfig(
                "world writer is not compiled in",
            ));
        }
        self.check()?;
        let checkpoints = self.control.join("checkpoints");
        if checkpoints.is_symlink() {
            return Err(EngineError::InvalidConfig("linked checkpoint directory"));
        }
        fs::create_dir_all(&checkpoints)?;
        Ok(checkpoints)
    }

    /// Whether a newer snapshot than this one was started. A final checkpoint
    /// waits for nothing older, so work on that ends early.
    pub(crate) fn is_superseded(&self, number: u64) -> bool {
        self.latest.load(SeqCst) != number
    }

    fn number(&self) -> u64 {
        self.latest.fetch_add(1, SeqCst) + 1
    }

    /// Copy the world as it is now, ahead of the tick boundary. Refused when
    /// the disk has no room for the copy beside the running world.
    pub(crate) fn draft(&self) -> Result<Draft, EngineError> {
        pending::before_copy(self)?;
        check_space(size(&self.root)?, available(&self.root))?;
        let mut draft = Draft {
            staging: Staging::new(&self.checkpoints()?)?,
            files: BTreeMap::new(),
            number: self.latest.load(SeqCst),
            copied: 0,
        };
        match self.refresh(&mut draft) {
            Ok(()) => Ok(draft),
            Err(error) => {
                draft.remove();
                Err(error)
            }
        }
    }

    /// Copy again what changed since the last pass, while the world is live.
    pub(crate) fn refresh(&self, draft: &mut Draft) -> Result<(), EngineError> {
        let started = draft.number;
        let stop = || self.is_superseded(started);
        let pass = Pass {
            live: true,
            stop: &stop,
        };
        Ok(draft.sync(&self.root, Path::new(""), pass)?)
    }

    /// Bring a draft up to the current state and return the bytes copied for
    /// it. The caller holds every writer back, as for [`Self::publish`]. With
    /// more than `limit` bytes to copy nothing is copied, and past `budget` the
    /// copy stops. The draft is useless after either.
    pub(crate) fn settle(
        &self,
        draft: &mut Draft,
        limit: u64,
        budget: Duration,
    ) -> Result<u64, EngineError> {
        let started = Instant::now();
        draft.copied = 0;
        self.check()?;
        let stop = || started.elapsed() >= budget;
        let pass = Pass {
            live: false,
            stop: &stop,
        };
        let mut bytes = 0;
        let scan = draft.outstanding(&self.root, Path::new(""), pass, &mut bytes);
        if stop() {
            return Err(EngineError::CheckpointTooSlow {
                copied: 0,
                bytes,
                budget,
            });
        }
        scan?;
        if bytes > limit {
            return Err(EngineError::CheckpointTooLarge { bytes, limit });
        }
        draft.number = self.number();
        let copied = draft.sync(&self.root, Path::new(""), pass);
        if stop() {
            return Err(EngineError::CheckpointTooSlow {
                copied: draft.copied,
                bytes,
                budget,
            });
        }
        copied?;
        Ok(draft.copied)
    }

    /// Make a settled draft durable, name it by its content and publish it.
    /// The world may keep changing meanwhile.
    pub(crate) fn seal(&self, draft: Draft) -> Result<SaveOutcome, EngineError> {
        let outcome = self.seal_copy(&draft);
        draft.remove();
        outcome
    }

    fn seal_copy(&self, draft: &Draft) -> Result<SaveOutcome, EngineError> {
        let number = draft.number;
        let stop = || self.is_superseded(number);
        sync_tree(draft.staging.path(), &stop)?;
        let content = digest_unless(draft.staging.path(), &stop)?;
        self.commit(draft.staging.path(), content, number)
    }

    pub(crate) fn publish(&self) -> Result<SaveOutcome, EngineError> {
        pending::before_copy(self)?;
        let staging = TempDir::new_in(self.checkpoints()?)?;
        let number = self.number();
        let before = digest(&self.root)?;
        copy_tree(&self.root, staging.path(), false)?;
        if digest(staging.path())? != before || digest(&self.root)? != before {
            return Err(EngineError::Checkpoint(
                "world changed during verification".into(),
            ));
        }
        self.commit(staging.path(), before, number)
    }

    fn commit(
        &self,
        staging: &Path,
        content: blake3::Hash,
        number: u64,
    ) -> Result<SaveOutcome, EngineError> {
        let mut published = self
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *published > number {
            return Err(superseded().into());
        }
        let checkpoints = self.checkpoints()?;
        // A previous attempt in this process may have failed after renaming.
        pending::recover(&self.control)?;
        let hash = content.to_hex().to_string();
        let target = checkpoints.join(&hash);
        if target.is_symlink() {
            return Err(EngineError::InvalidConfig("linked checkpoint"));
        }
        let reused = target.try_exists()?;
        if reused {
            if digest(&target)? != content {
                return Err(EngineError::Checkpoint(
                    "stored checkpoint is corrupt".into(),
                ));
            }
        } else {
            pending::begin(&self.control, &hash)?;
            fs::rename(staging, &target)?;
        }
        sync_directory(&checkpoints)?;
        self.check()?;
        let previous = fs::read_to_string(self.control.join("CURRENT")).ok();
        let generation = self.generation;
        let manifest = format!("generation = {generation}\ndigest = \"{hash}\"\n");
        atomic_write(&self.control, "CURRENT", &manifest)?;
        *published = number;
        if !reused && let Err(error) = pending::clear(&self.control) {
            tracing::warn!(%error, "could not clear the pending world checkpoint");
        }
        if let Some(previous) = previous.as_deref().and_then(named)
            && previous != hash
        {
            // Every checkpoint is a full copy. The new one is durable, so a
            // failure here only costs space until the next publication.
            if let Err(error) = prune(&checkpoints, &[&hash, previous]) {
                tracing::warn!(%error, "could not remove superseded world checkpoints");
            }
        }
        Ok(SaveOutcome::Saved {
            generation,
            digest: hash,
        })
    }
}

/// The checkpoint a manifest names.
fn named(manifest: &str) -> Option<&str> {
    let digest = manifest
        .lines()
        .find_map(|line| line.strip_prefix("digest = \"")?.strip_suffix('"'))?;
    checkpoint_name(digest).then_some(digest)
}

fn checkpoint_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Remove what is not a finished checkpoint. The caller holds the lease and has
/// published its generation, so nobody is still writing any of it.
fn remove_staging(checkpoints: &Path) -> io::Result<()> {
    match fs::symlink_metadata(checkpoints) {
        Ok(metadata) if metadata.is_dir() => {}
        // A linked directory is refused when the first checkpoint is taken.
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    for entry in fs::read_dir(checkpoints)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(checkpoint_name) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    sync_directory(checkpoints)
}

/// Remove every published checkpoint except those in `keep`. Staging copies
/// have other names and belong to whoever is still writing them.
fn prune(checkpoints: &Path, keep: &[&str]) -> io::Result<()> {
    for entry in fs::read_dir(checkpoints)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(name) = name.to_str()
            && checkpoint_name(name)
            && !keep.contains(&name)
            && entry.file_type()?.is_dir()
        {
            // A backup that reads this checkpoint holds a shared lock on it
            // (`hold` in `crates/atoll-store/src/backup/source.rs`). It goes
            // with a later publication then.
            #[cfg(unix)]
            let _lease = match instance::lock_world(&entry.path(), false) {
                Ok(lease) => lease,
                Err(EngineError::AlreadyRunning) => continue,
                Err(EngineError::Io(error)) => return Err(error),
                Err(error) => return Err(io::Error::other(error)),
            };
            fs::remove_dir_all(entry.path())?;
        }
    }
    sync_directory(checkpoints)
}

fn parse_generation(value: &str) -> Result<u64, EngineError> {
    value.parse().map_err(|_| EngineError::StaleWriter)
}

fn atomic_write(root: &Path, name: &str, value: &str) -> io::Result<()> {
    let mut temp = NamedTempFile::new_in(root)?;
    temp.write_all(value.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(root.join(name)).map_err(|error| error.error)?;
    sync_directory(root)
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(crate) fn digest(root: &Path) -> io::Result<blake3::Hash> {
    digest_unless(root, &|| false)
}

/// [`digest`] that ends with an error between two files once `stop` is true.
pub(crate) fn digest_unless(root: &Path, stop: &dyn Fn() -> bool) -> io::Result<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    walk(root, Path::new(""), None, false, &mut hash, stop)?;
    Ok(hash.finalize())
}

pub(crate) fn copy_tree(root: &Path, to: &Path, metadata_only: bool) -> io::Result<()> {
    walk(
        root,
        Path::new(""),
        Some(to),
        metadata_only,
        &mut blake3::Hasher::new(),
        &|| false,
    )
}

// Include entry kinds, length-prefixed relative names, empty directories, and
// fixed-width file digests. Never copy ownership or checkpoint history.
fn walk(
    root: &Path,
    relative: &Path,
    to: Option<&Path>,
    metadata_only: bool,
    hash: &mut blake3::Hasher,
    stop: &dyn Fn() -> bool,
) -> io::Result<()> {
    let mut entries = fs::read_dir(root.join(relative))?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_unstable_by_key(fs::DirEntry::file_name);
    for entry in entries {
        if stop() {
            return Err(superseded());
        }
        let name = entry.file_name();
        if relative.as_os_str().is_empty() && name == ".atoll" {
            continue;
        }
        let child = relative.join(&name);
        let kind = entry.file_type()?;
        let dest = to.map(|dir| dir.join(&child));
        if to.is_none() {
            let bytes = child.as_os_str().as_encoded_bytes();
            hash.update(&[u8::from(kind.is_dir())]);
            hash.update(&(bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
        if kind.is_dir() {
            if let Some(path) = &dest {
                fs::create_dir(path)?;
            }
            let dimension = relative.as_os_str().is_empty()
                || relative == Path::new("DIM-1")
                || relative == Path::new("DIM1")
                || (relative.starts_with("dimensions") && relative.components().count() == 3);
            if metadata_only
                && ((dimension && (name == "region" || name == "entities" || name == "poi"))
                    || child == Path::new("players/data"))
            {
                continue;
            }
            walk(root, &child, to, metadata_only, hash, stop)?;
        } else if kind.is_file() {
            let mut input = File::open(entry.path())?;
            if let Some(path) = dest {
                let mut output = File::create_new(path)?;
                io::copy(&mut input, &mut output)?;
                output.sync_all()?;
            } else {
                let mut contents = blake3::Hasher::new();
                contents.update_reader(input)?;
                hash.update(contents.finalize().as_bytes());
            }
        } else {
            return Err(io::Error::other("unexpected link or special file in world"));
        }
    }
    if let Some(target) = to {
        sync_directory(&target.join(relative))?;
    }
    Ok(())
}

#[cfg(all(test, feature = "world-write"))]
mod tests {
    use std::time::SystemTime;

    use super::*;

    /// No test may fail because its disk is busy.
    const AMPLE: Duration = Duration::from_secs(60);

    #[test]
    fn resumed_writer_cannot_publish_after_ownership_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let stale = Writer::acquire(root, Some(40))?;
        fs::write(root.join("level.dat"), b"first")?;
        stale.publish()?;
        // Simulate a process losing its lease but retaining a stale host handle.
        stale.lease.unlock()?;
        let active = Writer::acquire(root, Some(41))?;
        fs::write(root.join("level.dat"), b"second")?;
        active.publish()?;
        let manifest = fs::read(root.join(".atoll/CURRENT"))?;
        assert!(matches!(stale.publish(), Err(EngineError::StaleWriter)));
        assert_eq!(fs::read(root.join(".atoll/CURRENT"))?, manifest);
        Ok(())
    }

    #[test]
    fn publication_refuses_a_corrupt_snapshot_with_a_matching_name()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        fs::write(root.join("level.dat"), b"first")?;
        writer.publish()?;
        let current = fs::read(root.join(".atoll/CURRENT"))?;
        fs::write(root.join("level.dat"), b"second")?;
        let invalid = root
            .join(".atoll/checkpoints")
            .join(digest(root)?.to_hex().as_str());
        fs::create_dir(invalid)?;
        assert!(matches!(writer.publish(), Err(EngineError::Checkpoint(_))));
        assert_eq!(fs::read(root.join(".atoll/CURRENT"))?, current);
        Ok(())
    }

    #[test]
    fn a_draft_catches_up_with_every_kind_of_change_before_it_is_sealed()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        fs::create_dir_all(root.join("region"))?;
        fs::create_dir_all(root.join("gone/inner"))?;
        fs::write(root.join("gone/inner/file"), b"old")?;
        fs::write(root.join("region/changed"), b"first")?;
        fs::write(root.join("region/removed"), b"old")?;
        fs::write(root.join("swapped"), b"a file")?;
        let mut draft = writer.draft()?;
        // Same length and possibly the same timestamp as the copied version.
        fs::write(root.join("region/changed"), b"later")?;
        fs::write(root.join("region/added"), b"new")?;
        fs::remove_file(root.join("region/removed"))?;
        fs::remove_dir_all(root.join("gone"))?;
        fs::remove_file(root.join("swapped"))?;
        fs::create_dir(root.join("swapped"))?;
        writer.settle(&mut draft, SETTLE_LIMIT, AMPLE)?;
        let expected = digest(root)?;
        // Later changes belong to the next checkpoint.
        fs::write(root.join("region/changed"), b"after")?;
        let SaveOutcome::Saved { digest: hash, .. } = writer.seal(draft)? else {
            return Err("the checkpoint was discarded".into());
        };
        assert_eq!(hash, expected.to_hex().as_str());
        let sealed = root.join(".atoll/checkpoints").join(&hash);
        assert_eq!(digest(&sealed)?, expected);
        assert_eq!(fs::read(sealed.join("region/changed"))?, b"later");
        Ok(())
    }

    #[test]
    fn settling_rechecks_a_region_with_preserved_length_and_time()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        let region = root.join("region");
        let past = SystemTime::now() - Duration::from_secs(60);
        for replace in [true, false] {
            let write = |path: &Path, contents: &[u8]| -> io::Result<()> {
                let mut file = File::create(path)?;
                file.write_all(contents)?;
                file.set_modified(past)
            };
            write(&region, b"before")?;
            let mut draft = writer.draft()?;
            if replace {
                write(&root.join("replacement"), b"after!")?;
                fs::rename(root.join("replacement"), &region)?;
            } else {
                write(&region, b"after!")?;
            }
            fs::write(root.join("player"), b"after!")?;
            writer.settle(&mut draft, SETTLE_LIMIT, AMPLE)?;
            let SaveOutcome::Saved { digest: hash, .. } = writer.seal(draft)? else {
                return Err("the checkpoint was discarded".into());
            };
            let sealed = root.join(".atoll/checkpoints").join(hash);
            assert_eq!(
                fs::read(sealed.join("region"))?,
                fs::read(sealed.join("player"))?
            );
        }
        Ok(())
    }

    #[test]
    fn settling_copies_only_what_changed_and_gives_up_past_its_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        fs::write(root.join("quiet"), [1; 5000])?;
        fs::write(root.join("busy"), [2; 300])?;
        // Old enough that a copy made now is final.
        let past = SystemTime::now() - Duration::from_secs(60);
        for name in ["quiet", "busy"] {
            File::options()
                .write(true)
                .open(root.join(name))?
                .set_modified(past)?;
        }
        let mut draft = writer.draft()?;
        fs::write(root.join("busy"), [3; 400])?;
        assert!(matches!(
            writer.settle(&mut draft, 399, AMPLE),
            Err(EngineError::CheckpointTooLarge {
                bytes: 400,
                limit: 399
            })
        ));
        assert!(!root.join(".atoll/CURRENT").exists());
        // The live pass takes the change off the settling pass.
        File::options()
            .write(true)
            .open(root.join("busy"))?
            .set_modified(past)?;
        writer.refresh(&mut draft)?;
        assert_eq!(writer.settle(&mut draft, 399, AMPLE)?, 0);
        let expected = digest(root)?;
        assert_eq!(
            writer.seal(draft)?,
            SaveOutcome::Saved {
                generation: 1,
                digest: expected.to_hex().to_string()
            }
        );
        // The final checkpoint of a shutdown has no limit.
        assert!(matches!(writer.publish()?, SaveOutcome::Saved { .. }));
        Ok(())
    }

    #[test]
    fn settling_stops_inside_a_file_once_its_time_is_up() -> Result<(), Box<dyn std::error::Error>>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        // Force a second copy even on a disk that took seconds to probe.
        let region = File::create(root.join("region"))?;
        region.set_len(3 * BLOCK)?;
        region.set_modified(SystemTime::now() + Duration::from_secs(3600))?;
        drop(region);
        let mut draft = writer.draft()?;
        assert_eq!(draft.copied, 3 * BLOCK);
        let late = writer.settle(&mut draft, SETTLE_LIMIT, Duration::ZERO);
        assert!(
            matches!(late, Err(EngineError::CheckpointTooSlow { copied: 0, .. })),
            "{late:?}"
        );
        assert_eq!(draft.copied, 0, "the search exhausted the budget");
        // The budget can also run out after the scan, inside a single file.
        let pass = Pass {
            live: false,
            stop: &|| true,
        };
        assert!(draft.sync(root, Path::new(""), pass).is_err());
        assert_eq!(draft.copied, BLOCK);
        draft.remove();
        // With enough time every block arrives.
        let mut draft = writer.draft()?;
        assert_eq!(writer.settle(&mut draft, SETTLE_LIMIT, AMPLE)?, 3 * BLOCK);
        let expected = digest(root)?.to_hex().to_string();
        let SaveOutcome::Saved { digest: hash, .. } = writer.seal(draft)? else {
            return Err("the checkpoint was discarded".into());
        };
        assert_eq!(hash, expected);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_checkpoint_a_backup_reads_stays_until_it_is_released()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        let publish = |content: &str| -> Result<PathBuf, Box<dyn std::error::Error>> {
            fs::write(root.join("level.dat"), content)?;
            let SaveOutcome::Saved { digest, .. } = writer.publish()? else {
                return Err("the checkpoint was discarded".into());
            };
            Ok(root.join(".atoll/checkpoints").join(digest))
        };
        let first = publish("one")?;
        let reader = File::open(&first)?;
        reader.lock_shared()?;
        let second = publish("two")?;
        publish("three")?;
        publish("four")?;
        assert_eq!(fs::read(first.join("level.dat"))?, b"one");
        assert!(!second.exists());
        drop(reader);
        publish("five")?;
        assert!(!first.exists());
        Ok(())
    }

    #[test]
    fn a_checkpoint_needs_room_for_the_whole_world() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir_all(root.join(".atoll/checkpoints"))?;
        fs::create_dir_all(root.join("region"))?;
        fs::write(root.join(".atoll/checkpoints/old"), [0; 5000])?;
        fs::write(root.join("region/r.0.0.pump"), [0; 700])?;
        fs::write(root.join("level.dat"), [0; 300])?;
        assert_eq!(size(root)?, 1000);
        assert!(matches!(
            check_space(1000, Some(1099)),
            Err(EngineError::CheckpointSpace {
                needed: 1100,
                available: 1099
            })
        ));
        check_space(1000, Some(1100))?;
        // An unknown disk is no reason to go without checkpoints.
        check_space(1000, None)?;
        Ok(())
    }

    #[test]
    fn opening_a_world_removes_what_a_dead_server_left_unfinished()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        fs::write(root.join("level.dat"), b"first")?;
        writer.publish()?;
        let current = fs::read(root.join(".atoll/CURRENT"))?;
        let checkpoints = root.join(".atoll/checkpoints");
        // A killed process runs no destructor.
        let mut draft = writer.draft()?;
        let staging = draft.staging.directory.take().ok_or("no copy")?.keep();
        assert!(staging.join("level.dat").is_file());
        fs::write(checkpoints.join("stray"), b"file")?;
        drop(writer);
        let writer = Writer::acquire(root, None)?;
        assert_eq!(fs::read_dir(&checkpoints)?.count(), 1);
        assert_eq!(fs::read(root.join(".atoll/CURRENT"))?, current);
        assert!(matches!(writer.publish()?, SaveOutcome::Saved { .. }));
        Ok(())
    }

    #[test]
    fn a_slow_checkpoint_never_replaces_a_newer_one() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        fs::write(root.join("level.dat"), b"first")?;
        let mut slow = writer.draft()?;
        writer.settle(&mut slow, SETTLE_LIMIT, AMPLE)?;
        fs::write(root.join("level.dat"), b"second")?;
        writer.publish()?;
        let current = fs::read(root.join(".atoll/CURRENT"))?;
        assert!(writer.seal(slow).is_err());
        assert_eq!(fs::read(root.join(".atoll/CURRENT"))?, current);
        // Its hash ends early, so a shutdown does not wait for a large world.
        assert!(digest_unless(root, &|| true).is_err());
        // Neither attempt leaves a staging copy behind.
        assert_eq!(fs::read_dir(root.join(".atoll/checkpoints"))?.count(), 1);
        Ok(())
    }

    #[test]
    fn the_newest_two_checkpoints_stay_and_a_failed_one_removes_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        let mut published = Vec::new();
        for content in ["one", "two", "three", "three", "four"] {
            fs::write(root.join("level.dat"), content)?;
            let mut draft = writer.draft()?;
            writer.settle(&mut draft, SETTLE_LIMIT, AMPLE)?;
            let SaveOutcome::Saved { digest, .. } = writer.seal(draft)? else {
                return Err("the checkpoint was discarded".into());
            };
            published.push(digest);
        }
        let kept = || -> io::Result<Vec<String>> {
            let mut names: Vec<_> = fs::read_dir(root.join(".atoll/checkpoints"))?
                .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
                .collect::<io::Result<_>>()?;
            names.sort_unstable();
            Ok(names)
        };
        let mut newest = published[3..].to_vec();
        newest.sort_unstable();
        assert_eq!(kept()?, newest);
        // Losing ownership fails the next checkpoint before it is named.
        let mut draft = writer.draft()?;
        writer.settle(&mut draft, SETTLE_LIMIT, AMPLE)?;
        let current = fs::read(root.join(".atoll/CURRENT"))?;
        fs::write(root.join(".atoll/generation"), "99")?;
        assert!(matches!(writer.seal(draft), Err(EngineError::StaleWriter)));
        assert_eq!(fs::read(root.join(".atoll/CURRENT"))?, current);
        assert_eq!(kept()?, newest);
        Ok(())
    }
}
