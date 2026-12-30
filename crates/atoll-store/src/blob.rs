//! Immutable objects stored under `blobs/<first two hex digits>/<remaining digits>`.
//!
//! Publish bytes before committing their ID in a table. A crash can leave a
//! staging file or an unreferenced object, both reclaimable by [`BlobStore::gc`].
//! Use one owner per trusted data directory and clone its handle for workers.

use std::{
    collections::HashSet,
    fmt,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, RwLock, Weak},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use thiserror::Error;

const PARTIAL: &str = ".partial-";

/// Per-object limit of a freshly opened [`BlobStore`]. It suits user-supplied
/// content such as packs, assets and configuration.
pub const DEFAULT_BLOB_MAX_BYTES: u64 = 256 * 1024 * 1024;

/// The one per-object limit for server runtime artifacts (executables). Debug
/// builds of the server are several hundred MiB, so every store and transfer
/// that handles a runtime uses this limit: the control store, the node cache
/// and the node's verification of its pins.
pub const RUNTIME_ARTIFACT_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// A BLAKE3 digest represented on the wire by exactly 64 lowercase hex digits.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BlobId(blake3::Hash);

impl BlobId {
    /// Compute the address of a byte slice without writing it.
    pub fn digest(bytes: &[u8]) -> Self {
        Self(blake3::hash(bytes))
    }

    /// Compute the address of a stream with bounded memory.
    pub fn digest_reader(mut reader: impl Read) -> io::Result<Self> {
        let mut hash = blake3::Hasher::new();
        io::copy(&mut reader, &mut hash)?;
        Ok(Self(hash.finalize()))
    }
}

impl fmt::Display for BlobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for BlobId {
    type Err = BlobError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err(BlobError::InvalidId);
        }
        blake3::Hash::from_hex(s)
            .map(Self)
            .map_err(|_| BlobError::InvalidId)
    }
}

impl TryFrom<String> for BlobId {
    type Error = BlobError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<BlobId> for String {
    fn from(id: BlobId) -> Self {
        id.to_string()
    }
}

/// Failures during blob staging, lookup and collection.
#[derive(Debug, Error)]
pub enum BlobError {
    /// A digest did not use the canonical wire format.
    #[error("invalid BLAKE3 blob ID")]
    InvalidId,
    /// The configured per-object size limit was exceeded.
    #[error("blob exceeds the {limit} byte limit")]
    TooLarge {
        /// Maximum permitted size, in bytes.
        limit: u64,
    },
    /// The stored bytes do not match their expected digest.
    #[error("blob failed digest verification")]
    Corrupt,
    /// A filesystem or input stream operation failed, including missing files.
    #[error("blob I/O failed")]
    Io(#[from] io::Error),
}

#[derive(Debug)]
struct Hold {
    root: PathBuf,
    ids: Vec<BlobId>,
}

type Barrier = Arc<RwLock<Vec<Weak<Hold>>>>;

/// Keeps staged blobs reachable until the publication commits or aborts.
#[must_use]
pub struct BlobHold {
    _hold: Arc<Hold>,
}

/// Local, size-bounded blob storage. Clones share a barrier that keeps
/// collection from touching active staging files or racing publication.
#[derive(Clone, Debug)]
pub struct BlobStore {
    root: PathBuf,
    max_bytes: u64,
    verify_on_read: bool,
    collection: Barrier,
    exports: Barrier,
}

impl BlobStore {
    /// Isolate short-lived private exports from the normal artifact namespace.
    /// Export handles share their own staging barrier, independent of uploads.
    pub fn private_exports(&self) -> Result<Self, BlobError> {
        let root = self.root.join("private-exports");
        fs::create_dir_all(&root)?;
        check_directory(&root)?;
        sync_directory(&self.root)?;
        Ok(Self {
            root,
            collection: self.exports.clone(),
            ..self.clone()
        })
    }

    /// Isolate unconsumed upload bytes from the shared artifact namespace. The
    /// upload namespace has its own collection roots (pending uploads only) and
    /// shares the staging barrier, so sweeping it never touches other objects.
    pub fn uploads(&self) -> Result<Self, BlobError> {
        let root = self.root.join("uploads");
        fs::create_dir_all(&root)?;
        check_directory(&root)?;
        sync_directory(&self.root)?;
        Ok(Self {
            root,
            ..self.clone()
        })
    }

    /// Open an object for bounded streaming after verifying its digest. The
    /// returned file is positioned at the start and never follows symlinks.
    pub fn open_verified(&self, id: BlobId) -> Result<File, BlobError> {
        let _guard = self.collection.read().map_err(lock_error)?;
        let mut file = self.open_file(id)?;
        self.verify_file(&file, id)?;
        file.rewind()?;
        Ok(file)
    }

    /// Whether a verified-looking object file exists at this address.
    pub fn contains(&self, id: BlobId) -> bool {
        self.open_file(id).is_ok()
    }

    /// Create or open the blob directory. Reads verify integrity by default.
    /// The initial per-object limit is [`DEFAULT_BLOB_MAX_BYTES`].
    pub fn open(data: impl AsRef<Path>) -> Result<Self, BlobError> {
        let root = data.as_ref().join("blobs");
        fs::create_dir_all(&root)?;
        check_directory(&root)?;
        sync_directory(data.as_ref())?;
        Ok(Self {
            root,
            max_bytes: DEFAULT_BLOB_MAX_BYTES,
            verify_on_read: true,
            collection: Arc::default(),
            exports: Arc::default(),
        })
    }

    /// Accept objects up to [`RUNTIME_ARTIFACT_MAX_BYTES`], the limit for
    /// server runtime artifacts.
    pub fn for_runtime_artifacts(self) -> Self {
        self.with_max_bytes(RUNTIME_ARTIFACT_MAX_BYTES)
    }

    /// The maximum number of bytes accepted on both reads and writes.
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Set the maximum number of bytes accepted on both reads and writes.
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Choose whether reads recompute BLAKE3. Publication always verifies.
    pub fn with_verify_on_read(mut self, enabled: bool) -> Self {
        self.verify_on_read = enabled;
        self
    }

    /// Publish bytes durably, reusing an existing verified object if possible.
    pub fn put(&self, bytes: &[u8]) -> Result<BlobId, BlobError> {
        self.put_and_pin(bytes, |id| id)
    }

    /// Keep a new object alive until its reference commits. Enter the store
    /// writer only in `commit`. Do not reenter this blob store in that callback.
    pub fn put_and_pin<T>(
        &self,
        bytes: &[u8],
        commit: impl FnOnce(BlobId) -> T,
    ) -> Result<T, BlobError> {
        self.check_size(bytes.len() as u64)?;
        let id = BlobId::digest(bytes);
        let _guard = self.collection.read().map_err(lock_error)?;
        if !self.reuse(id)? {
            let mut staged = self.stage()?;
            staged.write_all(bytes)?;
            self.publish(staged, id)?;
        }
        Ok(commit(id))
    }

    /// Stage a stream with bounded memory. On error the temporary file is
    /// discarded. No more than one byte past the limit is consumed.
    pub fn put_reader(&self, reader: impl Read) -> Result<BlobId, BlobError> {
        let _guard = self.collection.read().map_err(lock_error)?;
        let mut staged = self.stage()?;
        let mut reader = reader.take(self.max_bytes.saturating_add(1));
        let mut hash = blake3::Hasher::new();
        let mut buf = [0; 16 * 1024];
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            self.check_size(hash.count() + n as u64)?;
            hash.update(&buf[..n]);
            staged.write_all(&buf[..n])?;
        }
        let id = BlobId(hash.finalize());
        if !self.reuse(id)? {
            self.publish(staged, id)?;
        }
        Ok(id)
    }

    /// Read a complete object. Missing files produce an I/O error of kind
    /// [`io::ErrorKind::NotFound`]. Integrity failures return no partial bytes.
    pub fn get(&self, id: BlobId) -> Result<Vec<u8>, BlobError> {
        let _guard = self.collection.read().map_err(lock_error)?;
        let file = self.open_file(id)?;
        let mut bytes = Vec::new();
        self.copy_bounded(&file, &mut bytes)?;
        if self.verify_on_read && BlobId::digest(&bytes) != id {
            return Err(BlobError::Corrupt);
        }
        Ok(bytes)
    }

    /// Stream an existing object through BLAKE3 before committing a reference.
    /// Enforces the size limit and digest even when read verification is disabled.
    /// This does not renew the object's collection grace period.
    pub fn verify(&self, id: BlobId) -> Result<(), BlobError> {
        let _guard = self.collection.read().map_err(lock_error)?;
        self.verify_referenced(id)
    }

    /// Verify a committed collection root already protected by a live table
    /// reference. Never wait for the collection barrier under the store writer.
    pub fn verify_referenced(&self, id: BlobId) -> Result<(), BlobError> {
        self.verify_file(&self.open_file(id)?, id)
    }

    /// Run `f` while collection is held off, so every object that exists when
    /// `f` starts still exists when it ends. Publication and reads continue,
    /// unless a collection is already waiting for the barrier.
    pub fn pinned<T>(&self, f: impl FnOnce() -> T) -> Result<T, BlobError> {
        let _guard = self.collection.read().map_err(lock_error)?;
        Ok(f())
    }

    /// Keep a known set of digests alive for a local consumer, including
    /// objects it publishes during the callback. Unlike [Self::pinned], the
    /// callback can reenter this store and other objects can be collected.
    /// The hold ends on return, unwinding or process exit.
    pub fn with_held<T>(
        &self,
        ids: impl IntoIterator<Item = BlobId>,
        consume: impl FnOnce() -> T,
    ) -> Result<T, BlobError> {
        let _hold = self.hold(ids)?;
        Ok(consume())
    }

    /// Keep a prepared publication alive across the gap between a blocking
    /// worker and its commit. Dropping the guard releases every pin together.
    pub fn hold(&self, ids: impl IntoIterator<Item = BlobId>) -> Result<BlobHold, BlobError> {
        let hold = Arc::new(Hold {
            root: self.root.clone(),
            ids: ids.into_iter().collect(),
        });
        {
            let mut active = self.collection.write().map_err(lock_error)?;
            active.retain(|entry| entry.strong_count() > 0);
            active.push(Arc::downgrade(&hold));
        }
        Ok(BlobHold { _hold: hold })
    }

    /// Delete unreachable objects whose last publication is at least
    /// `grace_period` old. Return the number of published objects removed.
    /// Expired staging files are removed separately and do not count.
    ///
    /// Include in-flight builds, retained releases, snapshots and active
    /// readers in `reachable`. Coordinate the snapshot with reference changes
    /// and allow a grace period covering publication through reference commit.
    pub fn gc(
        &self,
        reachable: &HashSet<BlobId>,
        grace_period: Duration,
    ) -> Result<usize, BlobError> {
        let active = self.collection.write().map_err(lock_error)?;
        self.sweep(reachable, grace_period, &active)
    }

    /// Take a fresh read snapshot only after pending publications finish.
    /// Use with `put_and_pin` for stores whose references need no grace period.
    pub fn collect_snapshot(
        &self,
        roots: impl FnOnce() -> crate::Result<HashSet<BlobId>>,
    ) -> crate::Result<usize> {
        let active = self.collection.write().map_err(lock_error)?;
        Ok(self.sweep(&roots()?, Duration::ZERO, &active)?)
    }

    fn sweep(
        &self,
        reachable: &HashSet<BlobId>,
        grace_period: Duration,
        active: &[Weak<Hold>],
    ) -> Result<usize, BlobError> {
        // Uploads and normal blobs share a barrier, but have separate roots.
        let mut held = HashSet::new();
        for hold in active.iter().filter_map(Weak::upgrade) {
            if hold.root == self.root {
                held.extend(hold.ids.iter().copied());
            }
        }
        let now = SystemTime::now();
        let expired = |entry: &fs::DirEntry| -> io::Result<bool> {
            let modified = entry.metadata()?.modified()?;
            Ok(now
                .duration_since(modified)
                .is_ok_and(|age| age >= grace_period))
        };
        let mut removed = 0;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let kind = entry.file_type()?;
            if kind.is_file() && name.starts_with(PARTIAL) && expired(&entry)? {
                fs::remove_file(entry.path())?;
            }
            if !kind.is_dir() || name.len() != 2 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            for file in fs::read_dir(entry.path())? {
                let file = file?;
                if !file.file_type()?.is_file() {
                    continue;
                }
                let object = format!("{name}{}", file.file_name().to_string_lossy());
                if let Ok(id) = object.parse::<BlobId>()
                    && !reachable.contains(&id)
                    && !held.contains(&id)
                    && expired(&file)?
                {
                    fs::remove_file(file.path())?;
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    fn check_size(&self, size: u64) -> Result<(), BlobError> {
        if size > self.max_bytes {
            return Err(BlobError::TooLarge {
                limit: self.max_bytes,
            });
        }
        Ok(())
    }

    fn copy_bounded(&self, file: &File, out: &mut impl Write) -> Result<(), BlobError> {
        self.check_size(file.metadata()?.len())?;
        let mut bounded = file.take(self.max_bytes.saturating_add(1));
        self.check_size(io::copy(&mut bounded, out)?)
    }

    fn verify_file(&self, file: &File, id: BlobId) -> Result<(), BlobError> {
        let mut hash = blake3::Hasher::new();
        self.copy_bounded(file, &mut hash)?;
        if hash.finalize() != id.0 {
            return Err(BlobError::Corrupt);
        }
        Ok(())
    }

    fn location(&self, id: BlobId) -> (PathBuf, PathBuf) {
        let hex = id.0.to_hex();
        let dir = self.root.join(&hex[..2]);
        let path = dir.join(&hex[2..]);
        (dir, path)
    }

    fn open_file(&self, id: BlobId) -> io::Result<File> {
        let (dir, path) = self.location(id);
        check_directory(&dir)?;
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(io::Error::other("expected a regular blob file"));
        }
        File::open(path)
    }

    fn stage(&self) -> io::Result<NamedTempFile> {
        tempfile::Builder::new()
            .prefix(PARTIAL)
            .tempfile_in(&self.root)
    }

    fn reuse(&self, id: BlobId) -> Result<bool, BlobError> {
        let file = match self.open_file(id) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            result => result?,
        };
        match self.verify_file(&file, id) {
            // A verified new copy can atomically replace a damaged object.
            Err(BlobError::TooLarge { .. } | BlobError::Corrupt) => return Ok(false),
            result => result?,
        }
        // A newly reused object needs the same grace as a fresh publication.
        file.set_modified(SystemTime::now())?;
        file.sync_all()?;
        // A concurrent publisher may have just renamed this file.
        sync_directory(&self.location(id).0)?;
        sync_directory(&self.root)?;
        Ok(true)
    }

    fn publish(&self, mut staged: NamedTempFile, id: BlobId) -> Result<(), BlobError> {
        staged.rewind()?;
        self.verify_file(staged.as_file(), id)?;
        let (dir, path) = self.location(id);
        fs::create_dir_all(&dir)?;
        check_directory(&dir)?;
        staged.as_file().set_modified(SystemTime::now())?;
        staged.as_file().sync_all()?;
        // Both paths are on the same filesystem. Concurrent publishers of
        // this address can only replace it with the same verified bytes.
        staged.persist(path).map_err(|error| error.error)?;
        sync_directory(&dir)?;
        sync_directory(&self.root)?;
        Ok(())
    }
}

fn lock_error<T>(_: std::sync::PoisonError<T>) -> io::Error {
    io::Error::other("blob collection lock poisoned")
}

fn check_directory(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::Error::other("expected a blob directory"));
    }
    Ok(())
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    // The portable File API cannot open directories on Windows.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn only_canonical_addresses_round_trip() -> TestResult {
        let id = BlobId::digest(b"abc");
        let text = id.to_string();
        assert_eq!(
            text,
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        assert_eq!(text.parse::<BlobId>()?, id);
        let wire = serde_json::to_string(&id)?;
        assert_eq!(wire, format!(r#""{text}""#));
        assert_eq!(serde_json::from_str::<BlobId>(&wire)?, id);
        for invalid in ["../", "", &text[..63], &text.to_uppercase()] {
            assert!(matches!(
                invalid.parse::<BlobId>(),
                Err(BlobError::InvalidId)
            ));
        }
        Ok(())
    }

    #[test]
    fn limits_bound_both_input_consumption_and_unverified_reads() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = BlobStore::open(data.path())?.with_max_bytes(3);
        let mut reader = &b"abcde"[..];
        assert!(matches!(
            store.put_reader(&mut reader),
            Err(BlobError::TooLarge { limit: 3 })
        ));
        assert_eq!(reader, b"e");
        assert!(matches!(
            store.put(b"abcd"),
            Err(BlobError::TooLarge { limit: 3 })
        ));
        assert_eq!(fs::read_dir(&store.root)?.count(), 0);
        let id = store.put_reader(&b"abc"[..])?;
        assert_eq!(store.get(id)?, b"abc");
        let small = store.with_verify_on_read(false).with_max_bytes(0);
        assert!(matches!(
            small.get(id),
            Err(BlobError::TooLarge { limit: 0 })
        ));
        assert_eq!(small.get(small.put(&[])?)?, b"");
        Ok(())
    }

    /// Place a sparse file of `len` zero bytes at the address `id`.
    fn sparse(store: &BlobStore, id: BlobId, len: u64) -> TestResult {
        let (dir, path) = store.location(id);
        fs::create_dir_all(dir)?;
        File::create(path)?.set_len(len)?;
        Ok(())
    }

    #[test]
    fn runtime_artifacts_exceed_the_generic_limit_but_not_their_own() -> TestResult {
        const { assert!(RUNTIME_ARTIFACT_MAX_BYTES > DEFAULT_BLOB_MAX_BYTES) };
        let data = tempfile::tempdir()?;
        let generic = BlobStore::open(data.path())?;
        assert_eq!(generic.max_bytes(), DEFAULT_BLOB_MAX_BYTES);
        let runtime = generic.clone().for_runtime_artifacts();
        assert_eq!(runtime.max_bytes(), RUNTIME_ARTIFACT_MAX_BYTES);

        // Sparse files keep the test cheap: no hundreds of MiB on disk.
        let size = DEFAULT_BLOB_MAX_BYTES + 1;
        let id = BlobId::digest_reader(io::repeat(0).take(size))?;
        sparse(&generic, id, size)?;
        assert!(matches!(
            generic.verify(id),
            Err(BlobError::TooLarge { limit }) if limit == DEFAULT_BLOB_MAX_BYTES
        ));
        runtime.verify(id)?;

        let over = BlobId::digest(b"over the runtime limit");
        sparse(&runtime, over, RUNTIME_ARTIFACT_MAX_BYTES + 1)?;
        assert!(matches!(
            runtime.verify(over),
            Err(BlobError::TooLarge { limit }) if limit == RUNTIME_ARTIFACT_MAX_BYTES
        ));
        assert!(matches!(
            runtime.get(over),
            Err(BlobError::TooLarge { limit }) if limit == RUNTIME_ARTIFACT_MAX_BYTES
        ));
        Ok(())
    }

    #[test]
    fn verification_always_checks_the_full_object_without_renewing_grace() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = BlobStore::open(data.path())?.with_verify_on_read(false);
        let mut bytes = vec![4; 128 * 1024];
        let id = store.put(&bytes)?;
        let file = store.open_file(id)?;
        file.set_modified(SystemTime::UNIX_EPOCH)?;
        store.verify(id)?;
        assert_eq!(file.metadata()?.modified()?, SystemTime::UNIX_EPOCH);
        assert!(matches!(
            store.clone().with_max_bytes(16).verify(id),
            Err(BlobError::TooLarge { limit: 16 })
        ));
        let (_, path) = store.location(id);
        *bytes.last_mut().unwrap() = 5;
        fs::write(&path, &bytes)?;
        assert!(matches!(store.verify(id), Err(BlobError::Corrupt)));
        fs::remove_file(path)?;
        assert!(matches!(
            store.verify(id),
            Err(BlobError::Io(error)) if error.kind() == io::ErrorKind::NotFound
        ));
        Ok(())
    }

    #[test]
    fn scoped_holds_protect_only_the_requested_blobs_in_their_namespace() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = BlobStore::open(data.path())?;
        let other = store.clone();
        let uploads = store.uploads()?;
        let id = BlobId::digest(b"replacement");
        store.with_held([id], || -> TestResult {
            assert_eq!(other.put(b"replacement")?, id);
            assert_eq!(uploads.put(b"replacement")?, id);
            let unused = other.put(b"unused")?;
            assert_eq!(uploads.gc(&HashSet::new(), Duration::ZERO)?, 1);
            assert_eq!(other.collect_snapshot(|| Ok(HashSet::new()))?, 1);
            assert!(!other.contains(unused));
            store.with_held([id], || ())?;
            assert_eq!(other.gc(&HashSet::new(), Duration::ZERO)?, 0);
            other.verify(id)?;
            Ok(())
        })??;
        assert_eq!(other.gc(&HashSet::new(), Duration::ZERO)?, 1);
        assert!(!other.contains(id));
        Ok(())
    }

    #[test]
    fn private_collection_and_uploads_have_distinct_barriers() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = BlobStore::open(data.path())?;
        let private = store.private_exports()?;
        let another = store.private_exports()?;
        let upload = store.uploads()?;
        let _streaming = upload.collection.read().unwrap();
        let _collecting = private.collection.try_write().unwrap();
        assert!(another.collection.try_read().is_err());
        assert!(store.collection.try_read().is_ok());
        Ok(())
    }

    #[test]
    fn incomplete_stage_is_never_published_even_when_read_checks_are_disabled() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = BlobStore::open(data.path())?.with_verify_on_read(false);
        let mut staged = store.stage()?;
        staged.write_all(b"part")?;
        let id = BlobId::digest(b"part two");
        assert!(matches!(store.publish(staged, id), Err(BlobError::Corrupt)));
        assert_eq!(fs::read_dir(&store.root)?.count(), 0);
        Ok(())
    }

    #[test]
    fn damaged_objects_are_detected_and_repaired_on_republication() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = BlobStore::open(data.path())?;
        let id = store.put(b"payload")?;
        let (_, path) = store.location(id);
        fs::write(&path, b"incomplete")?;
        assert!(matches!(store.get(id), Err(BlobError::Corrupt)));
        assert_eq!(
            store.clone().with_verify_on_read(false).get(id)?,
            b"incomplete"
        );
        assert_eq!(store.put_reader(&b"payload"[..])?, id);
        assert_eq!(store.get(id)?, b"payload");
        Ok(())
    }

    #[test]
    fn deduplication_renews_grace_without_replacing_the_file() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = BlobStore::open(data.path())?;
        let id = store.put(b"retained")?;
        let original = store.open_file(id)?;
        original.set_modified(SystemTime::UNIX_EPOCH)?;
        assert_eq!(store.put(b"retained")?, id);
        assert!(original.metadata()?.modified()? > SystemTime::UNIX_EPOCH);
        assert_eq!(store.gc(&HashSet::new(), Duration::from_secs(60))?, 0);
        assert_eq!(store.get(id)?, b"retained");
        Ok(())
    }

    #[test]
    fn concurrent_publishers_share_one_verified_object() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = BlobStore::open(data.path())?;
        let bytes = vec![73; 64 * 1024];
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    assert_eq!(
                        store.put_reader(bytes.as_slice()).ok(),
                        Some(BlobId::digest(&bytes))
                    );
                });
            }
        });
        assert_eq!(store.get(BlobId::digest(&bytes))?, bytes);
        assert_eq!(store.gc(&HashSet::new(), Duration::ZERO)?, 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn foreign_files_and_symlinks_are_never_collected_or_followed() -> TestResult {
        use std::os::unix::fs::symlink;

        let data = tempfile::tempdir()?;
        let store = BlobStore::open(data.path())?;
        let id = BlobId::digest(b"other");
        let (dir, path) = store.location(id);
        let external = data.path().join("external");
        fs::create_dir(&external)?;
        symlink(&external, &dir)?;
        let other = external.join(&id.to_string()[2..]);
        fs::write(&other, b"other")?;
        assert!(store.put(b"other").is_err());
        assert!(store.get(id).is_err());
        assert_eq!(store.gc(&HashSet::new(), Duration::ZERO)?, 0);
        fs::remove_file(&dir)?;
        fs::create_dir(&dir)?;
        symlink(&other, &path)?;
        fs::write(dir.join("notes"), b"keep")?;
        assert!(store.get(id).is_err());
        assert!(store.put(b"other").is_err());
        assert_eq!(store.gc(&HashSet::new(), Duration::ZERO)?, 0);
        assert_eq!(fs::read(&other)?, b"other");
        assert_eq!(fs::read(dir.join("notes"))?, b"keep");
        Ok(())
    }
}
