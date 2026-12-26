//! Collection is confined to repository-owned shards. Older repositories
//! have no shard markers. Claim nonempty shards only with evidence from a
//! readable manifest and the digest of a matching object.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs::File,
    io::{self, ErrorKind, Read},
    os::unix::fs::MetadataExt,
};

use super::{BackupError, PruneReport, Repository, directory, object_id};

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
        let shard = directory::child(&self.objects()?, &id[..2], false)?;
        self.require_owned(&shard)?;
        read_chunk(&directory::open_file(&shard, id[2..].as_ref())?)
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
        directory::publish_new(&shard, &id[2..], data)?;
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

fn read_chunk(file: &File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(super::CHUNK as u64 + 17)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn remove_object(shard: &File, id: &str) -> io::Result<Option<u64>> {
    let name = &id[2..];
    let file = directory::open_file(shard, name.as_ref())?;
    let bytes = read_chunk(&file)?;
    // Even in a shard we created, a foreign file could have a plausible name.
    if bytes.len() > super::CHUNK + 16
        || blake3::hash(&bytes).to_hex().as_str() != id
        || !directory::same(&file, &directory::open_file(shard, name.as_ref())?)?
    {
        return Ok(None);
    }
    directory::remove(shard, name)?;
    shard.sync_all()?;
    Ok(Some(bytes.len() as u64))
}
