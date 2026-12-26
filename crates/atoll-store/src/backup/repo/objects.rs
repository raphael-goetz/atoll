//! Collection is confined to repository-owned shards. Older repositories
//! have no shard markers. Claim nonempty shards only with evidence from a
//! readable manifest and the digest of a matching object.

use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsStr,
    fs::File,
    io::{self, ErrorKind, Read},
    os::unix::fs::MetadataExt,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use super::{BackupError, PruneReport, Repository, directory, object_id};

// A repository is reopened at every scheduler tick. Keep object digests
// across handles but never across a change of file identity or contents.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}

impl Stamp {
    fn read(file: &File) -> io::Result<Self> {
        let m = file.metadata()?;
        Ok(Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            changed: (m.ctime(), m.ctime_nsec()),
            modified: (m.mtime(), m.mtime_nsec()),
        })
    }
}

const DAY: Duration = Duration::from_secs(86_400);

type Digest = Arc<Mutex<Option<String>>>;

#[derive(Default)]
struct Checks {
    files: HashMap<Stamp, (Digest, Instant)>,
    swept: Option<Instant>,
}

static CHECKS: LazyLock<Mutex<Checks>> = LazyLock::new(Mutex::default);

// Serialize concurrent checks of one object, without holding the process
// cache lock during disk I/O. Failed reads leave the digest unset for retry.
fn check_for(stamp: Stamp) -> io::Result<Digest> {
    let mut checks = CHECKS
        .lock()
        .map_err(|_| io::Error::other("backup check interrupted"))?;
    let now = Instant::now();
    if checks.swept.is_none_or(|at| now.duration_since(at) >= DAY) {
        checks
            .files
            .retain(|_, (_, at)| now.duration_since(*at) < DAY);
        checks.swept = Some(now);
    }
    let entry = checks
        .files
        .entry(stamp)
        .or_insert_with(|| (Digest::default(), now));
    if now.duration_since(entry.1) >= DAY {
        *entry = (Digest::default(), now);
    }
    Ok(Arc::clone(&entry.0))
}

// Explicit verification and restore still read every requested byte.
// Only maintenance can rely on a recent check of the same open file.
fn intact(file: &File, id: &str, size: Option<u64>) -> io::Result<bool> {
    let stamp = Stamp::read(file)?;
    if stamp.size > super::CHUNK as u64 + 16 || size.is_some_and(|n| n != stamp.size) {
        return Ok(false);
    }
    let check = check_for(stamp)?;
    let mut cached = check
        .lock()
        .map_err(|_| io::Error::other("backup check interrupted"))?;
    if let Some(digest) = cached.as_deref() {
        return Ok(digest == id);
    }
    let bytes = read_chunk(file)?;
    if bytes.len() as u64 != stamp.size || Stamp::read(file)? != stamp {
        return Ok(false);
    }
    let digest = blake3::hash(&bytes).to_hex();
    *cached = Some(digest.to_string());
    Ok(digest.as_str() == id)
}

const SHARD: &str = ".atoll-shard";

pub(super) struct Created {
    id: String,
    device: u64,
    inode: u64,
}

fn shard_name(name: &OsStr) -> Option<&str> {
    name.to_str().filter(|s| {
        s.len() == 2
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

fn pinned(folder: &File, name: &str, expected: &File) -> io::Result<File> {
    let dir = directory::child(folder, name, false)?;
    if !directory::same(&dir, expected)? {
        return Err(io::Error::other("a repository directory changed"));
    }
    Ok(dir)
}

impl Repository {
    pub(in crate::backup) fn manifests(&self) -> io::Result<File> {
        pinned(&self.folder, "generations", &self.generations_dir)
    }

    pub(super) fn objects(&self) -> io::Result<File> {
        pinned(&self.folder, "objects", &self.objects_dir)
    }

    pub(super) fn read_object(&self, id: &str) -> io::Result<Vec<u8>> {
        read_chunk(&self.open_object(id)?)
    }

    pub(super) fn intact_object(&self, id: &str, size: u64) -> io::Result<bool> {
        intact(&self.open_object(id)?, id, Some(size))
    }

    #[cfg(test)]
    pub(super) fn forget_checks(&self, manifest: &super::Manifest) -> io::Result<()> {
        for object in &manifest.objects {
            let stamp = Stamp::read(&self.open_object(&object.id)?)?;
            CHECKS.lock().unwrap().files.remove(&stamp);
        }
        Ok(())
    }

    fn open_object(&self, id: &str) -> io::Result<File> {
        let shard = directory::child(&self.objects()?, &id[..2], false)?;
        self.require_owned(&shard)?;
        directory::open_file(&shard, id[2..].as_ref())
    }

    pub(super) fn claim_legacy_shards(&self) -> Result<(), BackupError> {
        let objects = self.objects()?;
        let owner = self.id().ok_or(BackupError::RepositoryMismatch)?;
        let mut claimed = BTreeSet::new();
        let (manifests, _) = self.readable()?;
        for object in manifests.iter().flat_map(|m| &m.objects) {
            let prefix = &object.id[..2];
            if claimed.contains(prefix) {
                continue;
            }
            let shard = match directory::child(&objects, prefix, false) {
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                result => result?,
            };
            if !self.owns(&shard)? {
                let file = match directory::open_file(&shard, object.id[2..].as_ref()) {
                    Err(e) if e.kind() == ErrorKind::NotFound => continue,
                    result => result?,
                };
                if blake3::hash(&read_chunk(&file)?).to_hex().as_str() != object.id {
                    continue;
                }
                directory::publish_new(&shard, SHARD, owner.as_bytes())?;
            }
            claimed.insert(prefix);
        }
        // Older retention removed files but kept empty shards. Register
        // those during migration only, while there is nothing to adopt or
        // delete. A nonempty directory still needs manifest evidence.
        for name in directory::names(&objects)? {
            let Some(prefix) = shard_name(&name) else {
                continue;
            };
            if !claimed.contains(prefix) {
                let shard = directory::child(&objects, prefix, false)?;
                if directory::names(&shard)?.is_empty() {
                    directory::publish_new(&shard, SHARD, owner.as_bytes())?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn require_owned(&self, shard: &File) -> io::Result<()> {
        if self.id().is_some() && !self.owns(shard)? {
            return Err(io::Error::other("unrecognized backup object directory"));
        }
        Ok(())
    }

    pub(super) fn put_object(&self, id: &str, data: &[u8]) -> Result<Created, BackupError> {
        let objects = self.objects()?;
        let prefix = &id[..2];
        let shard = match directory::child(&objects, prefix, false) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                // Publish ownership together with the directory. A crash
                // before the rename leaves no half-created destination.
                let owner = self.id().ok_or(BackupError::RepositoryMismatch)?;
                let stage = format!(".tmp-{}", directory::random_id()?);
                rustix::fs::mkdirat(&objects, &*stage, rustix::fs::Mode::RWXU)
                    .map_err(io::Error::from)?;
                let folder = directory::child(&objects, &stage, false)?;
                directory::publish_new(&folder, SHARD, owner.as_bytes())?;
                directory::publish_dir(&objects, &stage, prefix)?;
                folder
            }
            result => result?,
        };
        self.require_owned(&shard)?;
        let metadata = shard.metadata()?;
        // Use the writer's handle, so a replacement at this path cannot
        // inherit verification of the bytes we just synced.
        let written = directory::publish_new(&shard, &id[2..], data)?;
        if let Ok(stamp) = Stamp::read(&written)
            && stamp.size == data.len() as u64
            && let Ok(check) = check_for(stamp)
            && let Ok(mut cached) = check.lock()
        {
            *cached = Some(id.to_owned());
        }
        Ok(Created {
            id: id.to_owned(),
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    fn owns(&self, shard: &File) -> io::Result<bool> {
        match directory::open_file(shard, SHARD.as_ref()) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(33).read_to_end(&mut bytes)?;
                if Some(bytes.as_slice()) != self.id().map(str::as_bytes) {
                    return Err(io::Error::other(
                        "object shard belongs to a different repository",
                    ));
                }
                Ok(true)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(super) fn rollback_object(&self, created: &Created) -> io::Result<()> {
        let shard = directory::child(&self.objects()?, &created.id[..2], false)?;
        let metadata = shard.metadata()?;
        if metadata.dev() != created.device || metadata.ino() != created.inode {
            return Ok(());
        }
        self.require_owned(&shard)?;
        remove_object(&shard, &created.id)?;
        Ok(())
    }

    /// Bytes held by objects and manifests, excluding unrelated files.
    pub fn usage(&self) -> Result<u64, BackupError> {
        let mut bytes = 0;
        let manifests = self.manifests()?;
        for name in directory::names(&manifests)? {
            if name
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
                .is_some_and(Self::valid_id)
            {
                bytes += directory::open_file(&manifests, &name)?.metadata()?.len();
            }
        }
        self.visit_objects(|shard, id| {
            bytes += directory::open_file(shard, id[2..].as_ref())?
                .metadata()?
                .len();
            Ok(())
        })?;
        Ok(bytes)
    }

    fn visit_objects(
        &self,
        mut visit: impl FnMut(&File, &str) -> io::Result<()>,
    ) -> io::Result<()> {
        let objects = self.objects()?;
        for name in directory::names(&objects)? {
            let Some(prefix) = shard_name(&name) else {
                continue;
            };
            let shard = directory::child(&objects, prefix, false)?;
            for name in directory::names(&shard)? {
                let Some(tail) = name.to_str() else { continue };
                let id = format!("{prefix}{tail}");
                if object_id(&id) {
                    visit(&shard, &id)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn collect_objects(
        &self,
        held: &BTreeSet<String>,
        report: &mut PruneReport,
    ) -> Result<(), BackupError> {
        if report.unreadable.is_empty() {
            self.visit_objects(|shard, id| {
                if held.contains(id) {
                    return Ok(());
                }
                if !self.owns(shard)? {
                    return Ok(());
                }
                if let Some(size) = remove_object(shard, id)? {
                    report.bytes_freed += size;
                    report.objects_removed += 1;
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn read_chunk(file: &File) -> io::Result<Vec<u8>> {
    #[cfg(test)]
    READS.set(READS.get() + 1);
    let mut bytes = Vec::new();
    file.take(super::CHUNK as u64 + 17)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn remove_object(shard: &File, id: &str) -> io::Result<Option<u64>> {
    let name = &id[2..];
    let file = directory::open_file(shard, name.as_ref())?;
    // Even in a shard we created, a foreign file could have a plausible name.
    let stamp = Stamp::read(&file)?;
    if !intact(&file, id, None)?
        || Stamp::read(&file)? != stamp
        || !directory::same(&file, &directory::open_file(shard, name.as_ref())?)?
    {
        return Ok(None);
    }
    directory::remove(shard, name)?;
    shard.sync_all()?;
    if let Ok(mut checks) = CHECKS.lock() {
        checks.files.remove(&stamp);
    }
    Ok(Some(stamp.size))
}
