//! Keep a handle to every directory used for a write or unlink. A preceding
//! symlink_metadata check alone would leave a race before the next operation.

use std::{
    ffi::{OsStr, OsString},
    fs::{File, TryLockError},
    io::{self, ErrorKind, Read, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path},
    time::{Duration, Instant},
};

use rustix::fs::{Access, AtFlags, Dir, Mode, OFlags, mkdirat, openat, renameat, unlinkat};

use super::{BackupError, encode_hex};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lease {
    Shared,
    Exclusive,
    Probe,
}

impl Lease {
    // A concurrent fork can keep the last copy of a locked file open until
    // exec. Give it a moment to close, except when reporting current status.
    pub(super) fn acquire(self, dir: &File, busy: BackupError) -> Result<(), BackupError> {
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            let result = match self {
                Self::Shared | Self::Probe => dir.try_lock_shared(),
                Self::Exclusive => dir.try_lock(),
            };
            match result {
                Ok(()) => return Ok(()),
                Err(TryLockError::Error(error)) => return Err(error.into()),
                Err(TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if self == Self::Probe || remaining.is_zero() {
                        return Err(busy);
                    }
                    std::thread::sleep(remaining.min(Duration::from_millis(10)));
                }
            }
        }
    }
}

pub(in crate::backup) fn open_dir(path: &Path, create: bool) -> io::Result<File> {
    let mut parent = File::open(if path.is_absolute() { "/" } else { "." })?;
    for component in path.components() {
        match component {
            Component::CurDir | Component::RootDir => {}
            Component::Normal(name) => parent = child(&parent, name, create)?,
            _ => return Err(io::Error::from(ErrorKind::InvalidInput)),
        }
    }
    Ok(parent)
}

/// Whether this process may create entries below `path`, or first `path`
/// itself. Only asks the system for its rights and creates nothing.
pub(super) fn check_writable(path: &Path) -> io::Result<()> {
    let mut folder = File::open(if path.is_absolute() { "/" } else { "." })?;
    for component in path.components() {
        match component {
            Component::CurDir | Component::RootDir => {}
            Component::Normal(name) => match child(&folder, name, false) {
                Ok(next) => folder = next,
                Err(error) if error.kind() == ErrorKind::NotFound => break,
                Err(error) => return Err(error),
            },
            _ => return Err(io::Error::from(ErrorKind::InvalidInput)),
        }
    }
    // The effective user counts, as for the writes that follow.
    let access = Access::WRITE_OK | Access::EXEC_OK;
    Ok(rustix::fs::accessat(
        &folder,
        ".",
        access,
        AtFlags::EACCESS,
    )?)
}

pub(super) fn child(parent: &File, name: impl AsRef<OsStr>, create: bool) -> io::Result<File> {
    let name = name.as_ref();
    let open = || {
        openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(io::Error::from)
    };
    match open() {
        Err(e) if create && e.kind() == ErrorKind::NotFound => {
            match mkdirat(parent, name, Mode::RWXU) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            parent.sync_all()?;
            open()
        }
        result => result,
    }
}

pub(in crate::backup) fn open_file(parent: &File, name: &OsStr) -> io::Result<File> {
    let file = File::from(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::from(ErrorKind::InvalidData));
    }
    Ok(file)
}

pub(in crate::backup) fn read(parent: &File, name: &str) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_file(parent, name.as_ref())?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn same(a: &File, b: &File) -> io::Result<bool> {
    let a = a.metadata()?;
    let b = b.metadata()?;
    Ok(a.dev() == b.dev() && a.ino() == b.ino())
}

pub(in crate::backup) fn names(parent: &File) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(parent)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if !matches!(name, b"." | b"..") {
            names.push(OsStr::from_bytes(name).to_owned());
        }
    }
    Ok(names)
}

pub(in crate::backup) fn remove(parent: &File, name: &str) -> io::Result<()> {
    Ok(unlinkat(parent, name, AtFlags::empty())?)
}

pub(super) fn publish_dir(parent: &File, stage: &str, name: &str) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    rustix::fs::renameat_with(
        parent,
        stage,
        parent,
        name,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    renameat(parent, stage, parent, name)?;
    parent.sync_all()
}

/// The temporary file and its final name always belong to this same directory.
pub(in crate::backup) fn publish(
    parent: &File,
    name: &str,
    bytes: &[u8],
) -> Result<(), BackupError> {
    publish_at(parent, name, bytes, &format!(".tmp-{}", random_id()?), true).map(drop)
}

pub(super) fn publish_new(parent: &File, name: &str, bytes: &[u8]) -> Result<File, BackupError> {
    publish_at(
        parent,
        name,
        bytes,
        &format!(".tmp-{}", random_id()?),
        false,
    )
}

pub(super) fn publish_at(
    parent: &File,
    name: &str,
    bytes: &[u8],
    tmp: &str,
    replace: bool,
) -> Result<File, BackupError> {
    let mut file = File::from(
        openat(
            parent,
            tmp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(io::Error::from)?,
    );
    let result = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        if replace {
            renameat(parent, tmp, parent, name)?;
        } else {
            // A foreign regular file or link can appear after an absence check.
            rustix::fs::linkat(parent, tmp, parent, name, AtFlags::empty())?;
            remove(parent, tmp)?;
        }
        #[cfg(test)]
        if name != super::CONFIG
            && name != "erasures.json"
            && name.ends_with(".json")
            && FAIL_MANIFEST_SYNC.replace(false)
        {
            return Err(io::Error::other("simulated directory sync failure"));
        }
        parent.sync_all()
    })();
    if result.is_err() {
        let _ = remove(parent, tmp);
    }
    result?;
    Ok(file)
}

pub(super) fn random_id() -> Result<String, BackupError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| BackupError::Random)?;
    Ok(encode_hex(&bytes))
}

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_MANIFEST_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
