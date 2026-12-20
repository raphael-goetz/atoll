//! Single-host ownership and durable publication of complete world snapshots.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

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

/// Keep the OS lock through the last background write and manifest rename.
/// A new owner must acquire the same lock before advancing the generation.
pub(crate) struct Writer {
    root: PathBuf,
    control: PathBuf,
    generation: u64,
    lease: File,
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
        atomic_write(&control, "generation", &generation.to_string())?;
        sync_directory(root)?;
        Ok(Self {
            root: root.to_owned(),
            control,
            generation,
            lease,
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

    pub(crate) fn publish(&self) -> Result<SaveOutcome, EngineError> {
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
        let staging = TempDir::new_in(&checkpoints)?;
        let before = digest(&self.root)?;
        copy_tree(&self.root, staging.path(), false)?;
        if digest(staging.path())? != before || digest(&self.root)? != before {
            return Err(EngineError::Checkpoint(
                "world changed during verification".into(),
            ));
        }
        let hash = before.to_hex().to_string();
        let target = checkpoints.join(&hash);
        if target.is_symlink() {
            return Err(EngineError::InvalidConfig("linked checkpoint"));
        }
        if target.try_exists()? {
            if digest(&target)? != before {
                return Err(EngineError::Checkpoint(
                    "stored checkpoint is corrupt".into(),
                ));
            }
        } else {
            fs::rename(staging.path(), &target)?;
        }
        sync_directory(&checkpoints)?;
        self.check()?;
        let generation = self.generation;
        let manifest = format!("generation = {generation}\ndigest = \"{hash}\"\n");
        atomic_write(&self.control, "CURRENT", &manifest)?;
        Ok(SaveOutcome::Saved {
            generation,
            digest: hash,
        })
    }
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
    let mut hash = blake3::Hasher::new();
    walk(root, Path::new(""), None, false, &mut hash)?;
    Ok(hash.finalize())
}

pub(crate) fn copy_tree(root: &Path, to: &Path, metadata_only: bool) -> io::Result<()> {
    walk(
        root,
        Path::new(""),
        Some(to),
        metadata_only,
        &mut blake3::Hasher::new(),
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
) -> io::Result<()> {
    let mut entries = fs::read_dir(root.join(relative))?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_unstable_by_key(fs::DirEntry::file_name);
    for entry in entries {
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
            walk(root, &child, to, metadata_only, hash)?;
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
    use super::*;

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
}
