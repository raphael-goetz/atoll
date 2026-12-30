use std::{io::Write, os::unix::fs::symlink, thread, time::Duration};

use super::super::{private_directory, private_file};
use super::*;
use crate::backup::{RecoveryKey, Repository, Retention};

type TestResult = Result<(), Box<dyn std::error::Error>>;

// Model a fork just before the owner closes its file. The child keeps the
// same open file description until exec closes the inherited handle.
fn during_exec<T>(
    owner: File,
    operation: impl FnOnce() -> Result<T, BackupError>,
) -> Result<T, BackupError> {
    let inherited = owner.try_clone()?;
    drop(owner);
    thread::scope(|scope| {
        scope.spawn(move || {
            thread::sleep(Duration::from_millis(100));
            drop(inherited);
        });
        operation()
    })
}

#[test]
fn repository_work_waits_for_inherited_handles_and_excludes_a_live_writer() -> TestResult {
    let root = tempfile::tempdir()?;
    let repo = Repository::init(root.path(), &RecoveryKey::generate()?.recipient())?;
    let writer = repo.lock()?;
    assert!(matches!(repo.catalogue(), Err(BackupError::Busy)));
    assert!(matches!(repo.lock(), Err(BackupError::Busy)));
    let reader = during_exec(writer, || repo.read_lock())?;
    during_exec(reader, || repo.prune(&Retention::default(), None))?;
    Ok(())
}

#[test]
fn restore_waits_for_an_inherited_target_handle() -> TestResult {
    let root = tempfile::tempdir()?;
    let target = root.path().join("restore");
    fs::create_dir(&target)?;
    let owner = File::open(&target)?;
    exclusive(&owner)?;
    during_exec(owner, || install(&target, |_| Ok(())))?;
    Ok(())
}

#[test]
fn recovery_readers_share_the_repository_and_exclude_pruning() -> TestResult {
    let root = tempfile::tempdir()?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(root.path(), &key.recipient())?;
    let first = repo.read_lock()?;
    let other = Repository::open(root.path())?;
    let second = other.read_lock()?;
    let policy = Retention::default();
    assert!(matches!(other.prune(&policy, None), Err(BackupError::Busy)));
    drop(first);
    assert!(matches!(repo.prune(&policy, None), Err(BackupError::Busy)));
    drop(second);
    other.prune(&policy, None)?;
    Ok(())
}

#[test]
fn retry_recovers_only_the_abandoned_private_stage() -> TestResult {
    let root = tempfile::tempdir()?;
    let parent = File::open(root.path())?;
    let target = root.path().join("restore");
    let prefix = prefix(OsStr::new("restore"));
    let create = || Stage::create(&parent, root.path(), &prefix);
    let other = root.path().join(format!("{prefix}{}", "a".repeat(32)));
    private_directory(&other)?;
    let note = other.join("notes");
    fs::write(&note, b"unrelated")?;
    let abandoned = create()?;
    let old = root.path().join(&abandoned.name);
    fs::write(abandoned.data().join("secret"), b"unpublished")?;
    symlink(&other, abandoned.data().join("outside"))?;
    // A killed process leaves exactly these files and loses its lease.
    drop(abandoned);

    let running = create()?;
    let active = running.data().join("secret");
    fs::write(&active, b"still running")?;
    let alias = root.path().join(format!("{prefix}{}", "b".repeat(32)));
    symlink(&other, &alias)?;
    install(&target, |draft| {
        assert!(!old.try_exists()?);
        assert_eq!(fs::read(&active)?, b"still running");
        assert_eq!(fs::read(&note)?, b"unrelated");
        assert!(alias.is_symlink());
        assert!(!target.try_exists()?);
        assert_eq!(draft.metadata()?.mode() & 0o777, 0o700);
        let mut file = private_file(&draft.join("secret"))?;
        assert_eq!(file.metadata()?.mode() & 0o777, 0o600);
        file.write_all(b"published")?;
        Ok(())
    })?;
    assert_eq!(fs::read(target.join("secret"))?, b"published");
    running.clean(&parent, false)?;
    Ok(())
}

#[test]
fn an_empty_target_stays_untouched_until_the_rename() -> TestResult {
    let root = tempfile::tempdir()?;
    let target = root.path().join("restore");
    fs::create_dir(&target)?;
    let original = File::open(&target)?;
    let result = install(&target, |draft| {
        fs::write(draft.join("partial"), b"private")?;
        assert!(fs::read_dir(&target)?.next().is_none());
        assert!(matches!(
            install(&target, |_| Ok(())),
            Err(BackupError::TargetBusy)
        ));
        // An unrelated user of the folder ignores the lease.
        fs::write(target.join("notes"), b"keep")?;
        Ok(())
    });
    assert!(matches!(result, Err(BackupError::TargetNotEmpty)));
    assert!(directory::same(&original, &File::open(&target)?)?);
    assert_eq!(fs::read(target.join("notes"))?, b"keep");
    assert!(!target.join("partial").try_exists()?);
    assert_eq!(fs::read_dir(root.path())?.count(), 1);
    Ok(())
}

#[test]
fn one_of_two_restores_wins_and_the_other_cannot_erase_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let target = root.path().join("restore");
    let result = install(&target, |first| {
        fs::write(first.join("result"), b"first")?;
        install(&target, |second| {
            fs::write(second.join("result"), b"second")?;
            Ok(())
        })?;
        assert_eq!(fs::read(first.join("result"))?, b"first");
        Ok(())
    });
    assert!(matches!(result, Err(BackupError::TargetNotEmpty)));
    assert_eq!(fs::read(target.join("result"))?, b"second");
    assert_eq!(fs::read_dir(root.path())?.count(), 1);
    Ok(())
}

#[test]
fn a_target_link_added_during_recovery_stays_untouched() -> TestResult {
    let root = tempfile::tempdir()?;
    let target = root.path().join("restore");
    let other = root.path().join("other");
    fs::create_dir(&other)?;
    let result = install(&target, |draft| {
        fs::write(draft.join("secret"), b"private")?;
        symlink(&other, &target)?;
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(fs::read_link(&target)?, other);
    assert!(fs::read_dir(&other)?.next().is_none());
    assert_eq!(fs::read_dir(root.path())?.count(), 2);
    Ok(())
}

#[test]
fn retry_reclaims_plaintext_even_when_the_next_stage_cannot_be_allocated() -> TestResult {
    let root = tempfile::tempdir()?;
    let parent = File::open(root.path())?;
    let target = root.path().join("restore");
    let abandoned = Stage::create(&parent, root.path(), &prefix(OsStr::new("restore")))?;
    let old = root.path().join(&abandoned.name);
    fs::write(abandoned.data().join("secret"), b"unpublished")?;
    drop(abandoned);

    NO_SPACE.set(true);
    let result = install(&target, |_| Ok(()));
    assert!(matches!(result, Err(BackupError::Io(e)) if e.kind() == ErrorKind::StorageFull));
    assert!(!old.try_exists()?);
    assert!(!target.try_exists()?);
    Ok(())
}
