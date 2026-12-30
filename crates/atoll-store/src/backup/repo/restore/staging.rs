//! The empty target stays in place. The only recursive removal is inside a
//! private staging directory held under an exclusive lease.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, ErrorKind},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

use rustix::fs::{AtFlags, FileType, Mode, mkdirat, renameat, statat, unlinkat};

use super::super::{BackupError, directory};

#[cfg(test)]
mod tests;

fn prefix(name: &OsStr) -> String {
    format!(".atoll-restore-{}-", blake3::hash(name.as_encoded_bytes()))
}

fn exclusive(dir: &File) -> Result<(), BackupError> {
    directory::Lease::Exclusive.acquire(dir, BackupError::TargetBusy)
}

fn existing(parent: &File, name: &OsStr) -> Result<Option<File>, BackupError> {
    let dir = match directory::child(parent, name, false) {
        Ok(dir) => dir,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) if error.kind() == ErrorKind::NotADirectory => {
            return Err(BackupError::TargetNotEmpty);
        }
        Err(error) => return Err(error.into()),
    };
    exclusive(&dir)?;
    // A competing restore may have replaced the empty target while we waited.
    if !directory::same(&dir, &directory::child(parent, name, false)?)? {
        return Err(BackupError::TargetBusy);
    }
    if !directory::names(&dir)?.is_empty() {
        return Err(BackupError::TargetNotEmpty);
    }
    Ok(Some(dir))
}

// Keep path-based APIs such as the database importer inside the directory
// opened without following links. Use directory handles for publication too.
#[cfg(target_os = "linux")]
fn directory_path(dir: &File, _: &Path) -> PathBuf {
    use std::os::fd::AsRawFd;
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

#[cfg(not(target_os = "linux"))]
fn directory_path(_: &File, path: &Path) -> PathBuf {
    path.to_owned()
}

// Never resolve the caller's path again during recursive cleanup. Even a
// link left in an abandoned stage is removed as a link.
fn discard(parent: &File, name: &OsStr) -> io::Result<()> {
    let dir = directory::child(parent, name, false)?;
    for entry in directory::names(&dir)? {
        let entry = entry.as_os_str();
        let stat = statat(&dir, entry, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            discard(&dir, entry)?;
        } else {
            unlinkat(&dir, entry, AtFlags::empty())?;
        }
    }
    unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

#[cfg(test)]
thread_local! {
    static NO_SPACE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct Stage {
    name: String,
    lease: File,
    path: PathBuf,
    payload: String,
}

impl Stage {
    fn payload_name(name: &str, metadata: &fs::Metadata) -> String {
        // A look-alike name or a renamed directory is not enough to claim
        // someone else's files. The payload name binds it to this inode.
        let marker = format!("atoll.restore.v1:{name}:{}", metadata.ino());
        blake3::hash(marker.as_bytes()).to_hex().to_string()
    }

    fn open(parent: &File, path: &Path, name: String) -> Result<Self, BackupError> {
        let lease = directory::child(parent, &name, false)?;
        exclusive(&lease)?;
        let path = directory_path(&lease, &path.join(&name));
        let payload = Self::payload_name(&name, &lease.metadata()?);
        Ok(Self {
            name,
            lease,
            path,
            payload,
        })
    }

    fn create(parent: &File, path: &Path, prefix: &str) -> Result<Self, BackupError> {
        #[cfg(test)]
        if NO_SPACE.replace(false) {
            return Err(io::Error::from(ErrorKind::StorageFull).into());
        }
        let name = format!("{prefix}{}", directory::random_id()?);
        mkdirat(parent, name.as_str(), Mode::RWXU).map_err(io::Error::from)?;
        let stage = Self::open(parent, path, name)?;
        if let Err(error) = mkdirat(&stage.lease, stage.payload.as_str(), Mode::RWXU) {
            unlinkat(parent, stage.name.as_str(), AtFlags::REMOVEDIR).map_err(io::Error::from)?;
            return Err(io::Error::from(error).into());
        }
        if let Err(error) = stage.lease.sync_all().and_then(|()| parent.sync_all()) {
            stage.clean(parent, false)?;
            return Err(error.into());
        }
        Ok(stage)
    }

    fn data(&self) -> PathBuf {
        self.path.join(&self.payload)
    }

    fn clean(self, parent: &File, published: bool) -> io::Result<()> {
        let current = directory::child(parent, &self.name, false)?;
        if !directory::same(&current, &self.lease)? {
            return Err(io::Error::other("the restore staging directory changed"));
        }
        if !published {
            discard(&self.lease, self.payload.as_ref())?;
        }
        self.lease.sync_all()?;
        unlinkat(parent, self.name.as_str(), AtFlags::REMOVEDIR)?;
        parent.sync_all()
    }

    fn reclaim(parent: &File, path: &Path, prefix: &str) -> Result<(), BackupError> {
        let owner = rustix::process::geteuid().as_raw();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.strip_prefix(prefix).is_some_and(|suffix| {
                suffix.len() == 32 && suffix.bytes().all(|c| c.is_ascii_hexdigit())
            }) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !meta.is_dir() || meta.uid() != owner || meta.permissions().mode() & 0o077 != 0 {
                continue;
            }
            let payload = Self::payload_name(&name, &meta);
            if !fs::symlink_metadata(entry.path().join(&payload)).is_ok_and(|data| data.is_dir()) {
                continue;
            }
            let old = match Self::open(parent, path, name) {
                Ok(old) => old,
                Err(BackupError::TargetBusy) => continue,
                Err(BackupError::Io(error)) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if old.payload == payload
                && fs::symlink_metadata(old.data()).is_ok_and(|data| data.is_dir())
            {
                old.clean(parent, false)?;
            }
        }
        Ok(())
    }
}

fn publish(stage: &Stage, parent: &File, name: &OsStr, absent: bool) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if absent {
        use rustix::fs::{RenameFlags, renameat_with};
        return Ok(renameat_with(
            &stage.lease,
            stage.payload.as_str(),
            parent,
            name,
            RenameFlags::NOREPLACE,
        )?);
    }
    // POSIX refuses to replace a file, link, or nonempty directory even if
    // one appeared after the check.
    Ok(renameat(
        &stage.lease,
        stage.payload.as_str(),
        parent,
        name,
    )?)
}

pub(super) fn install<T>(
    target: &Path,
    build: impl FnOnce(&Path) -> Result<T, BackupError>,
) -> Result<T, BackupError> {
    let absolute = std::path::absolute(target)?;
    let name = absolute.file_name().ok_or(BackupError::TargetNotEmpty)?;
    let path = absolute.parent().ok_or(BackupError::TargetNotEmpty)?;
    let parent = directory::open_dir(path, true)?;
    let original = existing(&parent, name)?;
    let anchored = directory_path(&parent, path);
    let prefix = prefix(name);
    // A previous attempt can consume the last inode on the target disk.
    Stage::reclaim(&parent, &anchored, &prefix)?;
    let stage = Stage::create(&parent, &anchored, &prefix)?;
    let payload = directory::child(&stage.lease, &stage.payload, false)?;
    let check_payload = || -> Result<(), BackupError> {
        let current = directory::child(&stage.lease, &stage.payload, false)?;
        if !directory::same(&current, &payload)? {
            return Err(BackupError::TargetBusy);
        }
        Ok(())
    };
    let mut published = false;
    let result = (|| {
        let report = build(&directory_path(&payload, &stage.data()))?;
        check_payload()?;
        if !directory::same(&parent, &directory::open_dir(path, false)?)? {
            return Err(BackupError::TargetBusy);
        }
        if let Some(original) = &original {
            let current = directory::child(&parent, name, false)?;
            if !directory::same(&current, original)? {
                return Err(BackupError::TargetBusy);
            }
        }
        publish(&stage, &parent, name, original.is_none()).map_err(|error| match error.kind() {
            ErrorKind::AlreadyExists | ErrorKind::DirectoryNotEmpty | ErrorKind::NotADirectory => {
                BackupError::TargetNotEmpty
            }
            _ => error.into(),
        })?;
        published = true;
        parent.sync_all()?;
        Ok(report)
    })();
    if !published {
        check_payload()?;
    }
    let cleanup = stage.clean(&parent, published);
    if published && (result.is_err() || cleanup.is_err()) {
        return Err(io::Error::other(
            "the restored installation is in place, but the final directory sync or cleanup failed",
        )
        .into());
    }
    cleanup?;
    result
}
