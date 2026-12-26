//! Recovery must leave an absent or empty target untouched until publication.

#![cfg(unix)]

use std::{
    fs::{self, File, Permissions},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
};

use atoll_store::{
    DATABASE, Store,
    backup::{BackupError, BackupOptions, RecoveryKey, Repository},
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn options() -> BackupOptions {
    BackupOptions {
        dedup_key: zeroize::Zeroizing::new([2; 32]),
        max_bytes: None,
        created_at: Some(1_000),
    }
}

fn generation(root: &Path) -> Result<(Repository, RecoveryKey)> {
    let data = root.join("original");
    let store = Store::open(&data)?;
    fs::write(data.join("webhooks.key"), [9; 32])?;
    fs::set_permissions(data.join("webhooks.key"), Permissions::from_mode(0o644))?;
    fs::create_dir_all(data.join("node/dev/instances"))?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(root.join("repository"), &key.recipient())?;
    store.backup(&repo, &options())?;
    Ok((repo, key))
}

#[test]
fn restore_refuses_a_link_to_an_empty_directory_or_a_linked_parent() -> Result {
    let root = tempfile::tempdir()?;
    let (repo, key) = generation(root.path())?;
    let other = root.path().join("elsewhere");
    fs::create_dir(&other)?;
    let alias = root.path().join("alias");
    symlink(&other, &alias)?;
    for path in [&alias, &alias.join("new")] {
        assert!(repo.restore(None, &key, path).is_err());
        assert!(fs::read_dir(&other)?.next().is_none());
    }
    Ok(())
}

#[test]
fn restore_replaces_an_empty_directory_with_a_private_installation() -> Result {
    let root = tempfile::tempdir()?;
    let (repo, key) = generation(root.path())?;
    let target = root.path().join("recovered");
    fs::create_dir(&target)?;
    fs::set_permissions(&target, Permissions::from_mode(0o755))?;
    let empty = File::open(&target)?;
    repo.restore(None, &key, &target)?;
    assert_ne!(empty.metadata()?.ino(), target.metadata()?.ino());
    assert_eq!(target.metadata()?.mode() & 0o777, 0o700);
    for path in [DATABASE, "webhooks.key", "node/dev/restored"] {
        assert_eq!(
            target.join(path).metadata()?.mode() & 0o777,
            0o600,
            "{path}"
        );
    }
    assert_eq!(fs::read(target.join("webhooks.key"))?, [9; 32]);
    Ok(())
}

#[test]
fn failed_restore_publishes_nothing_and_preserves_the_original_target() -> Result {
    let root = tempfile::tempdir()?;
    let (repo, key) = generation(root.path())?;
    for shard in fs::read_dir(repo.root().join("objects"))? {
        for object in fs::read_dir(shard?.path())? {
            let object = object?;
            if object.file_name().len() == 62 {
                fs::remove_file(object.path())?;
            }
        }
    }
    let target = root.path().join("recovered");
    assert!(matches!(
        repo.restore(None, &key, &target),
        Err(BackupError::Damaged(_))
    ));
    assert!(!target.try_exists()?);
    fs::create_dir(&target)?;
    let empty = File::open(&target)?;
    assert!(repo.restore(None, &key, &target).is_err());
    assert_eq!(empty.metadata()?.ino(), target.metadata()?.ino());
    assert!(fs::read_dir(&target)?.next().is_none());
    assert_eq!(fs::read_dir(root.path())?.count(), 3);
    Ok(())
}

#[test]
fn restore_respects_exclusive_repository_maintenance() -> Result {
    let root = tempfile::tempdir()?;
    let (repo, key) = generation(root.path())?;
    let target = root.path().join("recovered");
    let store = Store::open(root.path().join("original"))?;
    let mut during = None;
    store.backup_observed(&repo, &options(), &mut |_| {
        during.get_or_insert_with(|| repo.restore(None, &key, &target));
    })?;
    assert!(matches!(during, Some(Err(BackupError::Busy))));
    assert!(!target.try_exists()?);
    repo.restore(None, &key, &target)?;
    Ok(())
}

#[test]
fn restore_keeps_plaintext_out_of_the_repository() -> Result {
    let root = tempfile::tempdir()?;
    let (repo, key) = generation(root.path())?;
    let target = repo.root().join("restored");
    assert!(repo.restore(None, &key, &target).is_err());
    assert!(!target.try_exists()?);
    Ok(())
}
