//! Open listed files through directory handles without following links.

use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use super::{BackupError, mode};
use crate::backup::repo::directory;

/// One item to back up, relative to the data directory.
pub(crate) struct Item {
    pub relative: String,
    pub path: PathBuf,
    pub directory: bool,
    pub mode: Option<u32>,
    /// A captured CURRENT must not be read again after the server changes it.
    pub content: Option<String>,
    identity: Option<Identity>,
}

/// Check immutable key and control files across listing, opening and reading.
/// A node's status, logs and cursor, in contrast, change while it runs.
#[derive(PartialEq)]
struct Identity {
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

impl Identity {
    fn of(meta: &fs::Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

impl Item {
    pub(super) fn listed(relative: String, path: PathBuf) -> Result<Self, BackupError> {
        let metadata = fs::symlink_metadata(&path)?;
        if !(metadata.is_dir() || metadata.is_file() && metadata.nlink() == 1) {
            return Err(BackupError::DamagedSource(
                "a source entry is a link or a special file".into(),
            ));
        }
        let private = relative.ends_with(".key")
            || relative.ends_with(".secret")
            || relative.ends_with("/identity.json")
            || relative.ends_with("/.atoll/CURRENT")
            || relative.ends_with("/.atoll/generation");
        if private && !metadata.is_file() {
            return Err(BackupError::DamagedSource(
                "expected a private file without links".into(),
            ));
        }
        Ok(Self {
            relative,
            path,
            directory: metadata.is_dir(),
            mode: mode(&metadata),
            content: None,
            identity: private.then(|| Identity::of(&metadata)),
        })
    }

    fn check_identity(&self, file: &File) -> Result<(), BackupError> {
        let metadata = file.metadata()?;
        if metadata.nlink() > 1 {
            return Err(BackupError::DamagedSource("linked source file".into()));
        }
        if let Some(expected) = &self.identity
            && Identity::of(&metadata) != *expected
        {
            return Err(BackupError::DamagedSource(
                "a key or control file changed during backup".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn open(&self) -> Result<File, BackupError> {
        let Some((parent, name)) = self.path.parent().zip(self.path.file_name()) else {
            return Err(io::Error::from(ErrorKind::InvalidInput).into());
        };
        let file = directory::open_file(&directory::open_dir(parent, false)?, name)?;
        self.check_identity(&file)?;
        Ok(file)
    }

    pub(crate) fn check(&self, file: &File) -> Result<(), BackupError> {
        if self.identity.is_some() {
            self.check_identity(file)?;
            // An ancestor may have been replaced while reading the old file.
            self.open()?;
        }
        Ok(())
    }

    pub(super) fn control_text(&self) -> Result<(String, Option<u64>), BackupError> {
        let file = self.open()?;
        // Use the receipt we actually read. The writer may already have
        // replaced its name by the time the generation is sealed.
        let modified = file
            .metadata()?
            .modified()
            .ok()
            .filter(|time| *time <= SystemTime::now())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|age| age.as_secs());
        let mut text = String::new();
        (&file).take(257).read_to_string(&mut text)?;
        if text.len() > 256 {
            return Err(BackupError::DamagedSource(
                "invalid world checkpoint control file".into(),
            ));
        }
        self.check(&file)?;
        Ok((text, modified))
    }
}

pub(super) fn sorted_names(dir: &Path) -> Result<(fs::Metadata, Vec<String>), BackupError> {
    let handle = directory::open_dir(dir, false)?;
    let mut names = directory::names(&handle)?;
    names.sort_unstable();
    let names = names
        .into_iter()
        .map(|name| {
            name.into_string()
                .map_err(|_| BackupError::DamagedSource("non-UTF-8 source name".into()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((handle.metadata()?, names))
}
