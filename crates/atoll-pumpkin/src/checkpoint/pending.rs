//! A new digest gets its final name before CURRENT can refer to it. Keep the
//! intent durable until the pointer has been synced, so a crash between those
//! two renames never strands an unidentifiable full copy of the world.

use std::{fs, io, path::Path, sync::PoisonError};

use super::{EngineError, Writer, atomic_write, checkpoint_name, named, sync_directory};

const PENDING: &str = "PENDING";

/// A failed publication can leave too little space for the next draft. Do
/// this before measuring free space, also when the writer never restarted.
pub(super) fn before_copy(writer: &Writer) -> Result<(), EngineError> {
    // A final save normally supersedes a background one without waiting for
    // it. Only a pending publication needs the lock before the space check.
    if matches!(writer.control.join(PENDING).symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
    {
        return Ok(());
    }
    let _publication = writer
        .published
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    writer.check()?;
    Ok(recover(&writer.control)?)
}

/// Keep both names until pruning finishes. A reused target was already
/// published and must survive an interruption before the pointer changes.
pub(super) fn begin(
    control: &Path,
    digest: &str,
    previous: Option<&str>,
    reused: bool,
) -> io::Result<()> {
    let kind = if reused { "reuse" } else { "new" };
    atomic_write(
        control,
        PENDING,
        &format!("{kind}\n{digest}\n{}", previous.unwrap_or_default()),
    )
}

pub(super) fn clear(control: &Path) -> io::Result<()> {
    fs::remove_file(control.join(PENDING))?;
    sync_directory(control)
}

/// Called with the world lease and no concurrent publication. An unreadable
/// pointer leaves the copy in place, as does a reader with a shared lease.
pub(super) fn recover(control: &Path) -> io::Result<()> {
    let path = control.join(PENDING);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(metadata) if metadata.is_file() && metadata.len() <= 135 => {}
        Ok(_) => return Err(io::Error::other("invalid pending checkpoint")),
        Err(error) => return Err(error),
    }
    let marker = fs::read_to_string(path)?;
    let (reused, digest, previous) = match marker.split('\n').collect::<Vec<_>>().as_slice() {
        [digest] => (false, *digest, None),
        [kind @ ("new" | "reuse"), digest, previous] => (
            *kind == "reuse",
            *digest,
            (!previous.is_empty()).then_some(*previous),
        ),
        _ => return Err(io::Error::other("invalid pending checkpoint")),
    };
    if !checkpoint_name(digest) || previous.is_some_and(|name| !checkpoint_name(name)) {
        return Err(io::Error::other("invalid pending checkpoint name"));
    }
    let checkpoints = control.join("checkpoints");
    if !checkpoints.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("invalid checkpoint directory"));
    }
    let pointer = control.join("CURRENT");
    match pointer.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && metadata.len() < 256 => {
            let manifest = fs::read_to_string(pointer)?;
            let generation = manifest
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("generation = "))
                .and_then(|number| number.parse::<u64>().ok());
            if generation.is_none_or(|number| number == 0) || manifest.lines().count() != 2 {
                return Err(io::Error::other("invalid checkpoint manifest"));
            }
            let current =
                named(&manifest).ok_or_else(|| io::Error::other("invalid checkpoint manifest"))?;
            if current == digest {
                if let Some(prior) = previous
                    && prior != current
                    && !super::prune(&checkpoints, &[current, prior])?
                {
                    // A reader still holds a copy. Try again before sizing.
                    return Ok(());
                }
                return clear(control);
            }
        }
        Ok(_) => return Err(io::Error::other("invalid checkpoint manifest")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if reused {
        return clear(control);
    }
    let target = checkpoints.join(digest);
    match target.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => {
            #[cfg(unix)]
            let _lease = super::instance::lock_world(&target, false).map_err(io::Error::other)?;
            fs::remove_dir_all(target)?;
        }
        Ok(_) => return Err(io::Error::other("invalid pending checkpoint directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    sync_directory(&checkpoints)?;
    clear(control)
}

#[cfg(all(test, feature = "world-write"))]
mod tests {
    use super::*;
    use crate::checkpoint::digest;

    #[test]
    fn opening_a_world_reclaims_an_unpublished_digest_and_keeps_both_good_copies()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        let control = root.join(".atoll");
        let checkpoints = control.join("checkpoints");
        for value in ["first", "second"] {
            fs::write(root.join("level.dat"), value)?;
            writer.publish()?;
        }
        let current = control.join("CURRENT");
        let previous = fs::read(&current)?;
        fs::write(root.join("level.dat"), "interrupted")?;
        let abandoned = checkpoints.join(digest(root)?.to_hex().as_str());
        // Force publication to fail after the copy gets its final name.
        fs::remove_file(&current)?;
        fs::create_dir(&current)?;
        assert!(writer.publish().is_err());
        assert!(
            abandoned.is_dir(),
            "the copy must have reached its final name"
        );
        drop(writer);
        fs::remove_dir(&current)?;
        fs::write(&current, &previous)?;
        let _owner = Writer::acquire(root, None)?;
        assert_eq!(fs::read(current)?, previous);
        assert!(!abandoned.exists());
        assert_eq!(fs::read_dir(checkpoints)?.count(), 2);
        Ok(())
    }

    #[test]
    fn recovery_never_removes_an_already_published_copy() -> Result<(), Box<dyn std::error::Error>>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        fs::write(root.join("level.dat"), "saved")?;
        writer.publish()?;
        let control = root.join(".atoll");
        let saved = digest(root)?.to_hex().to_string();
        // A crash after CURRENT was synced but before removing the marker.
        begin(&control, &saved, None, false)?;
        drop(writer);
        let _owner = Writer::acquire(root, None)?;
        assert_eq!(
            digest(&control.join("checkpoints").join(saved))?,
            digest(root)?
        );
        assert!(!control.join(PENDING).exists());
        Ok(())
    }

    #[test]
    fn the_next_draft_retries_pruning_before_it_needs_space()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        let control = root.join(".atoll");
        let copies = control.join("checkpoints");
        let mut names = Vec::new();
        for value in ["first", "second"] {
            fs::write(root.join("level.dat"), value)?;
            writer.publish()?;
            names.push(digest(root)?.to_hex().to_string());
        }
        // Lose the process immediately after publishing the third pointer.
        fs::write(root.join("level.dat"), "third")?;
        let third = digest(root)?.to_hex().to_string();
        let target = copies.join(&third);
        fs::create_dir(&target)?;
        fs::write(target.join("level.dat"), "third")?;
        begin(&control, &third, Some(&names[1]), false)?;
        atomic_write(
            &control,
            "CURRENT",
            &format!("generation = 1\ndigest = \"{third}\"\n"),
        )?;
        let abandoned = copies.join(".tmp-draft");
        fs::create_dir(&abandoned)?;
        drop(writer);
        let reader = fs::File::open(copies.join(&names[0]))?;
        reader.lock_shared()?;
        let writer = Writer::acquire(root, None)?;
        assert!(!abandoned.exists());
        assert!(control.join(PENDING).exists());
        drop(reader);
        before_copy(&writer)?;
        assert!(!copies.join(&names[0]).exists());
        assert!(copies.join(&names[1]).exists() && target.exists());
        assert!(!control.join(PENDING).exists());
        Ok(())
    }

    #[test]
    fn a_retry_reclaims_its_copy_only_after_it_can_read_the_pointer()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let writer = Writer::acquire(root, None)?;
        writer.publish()?;
        let control = root.join(".atoll");
        let current = control.join("CURRENT");
        let previous = fs::read(&current)?;
        let abandoned = blake3::hash(b"new").to_hex().to_string();
        let path = control.join("checkpoints").join(&abandoned);
        begin(&control, &abandoned, None, false)?;
        fs::create_dir(&path)?;
        fs::write(&current, "unreadable")?;
        assert!(writer.draft().is_err());
        assert!(path.exists());
        fs::write(
            &current,
            format!("unreadable\ndigest = \"{}\"\n", digest(root)?.to_hex()),
        )?;
        assert!(writer.draft().is_err());
        assert!(path.exists());
        fs::write(&current, previous)?;
        #[cfg(unix)]
        {
            let reader = fs::File::open(&path)?;
            reader.lock_shared()?;
            assert!(writer.draft().is_err());
            assert!(path.exists());
        }
        writer.draft()?.remove();
        assert!(!path.exists());
        Ok(())
    }
}
