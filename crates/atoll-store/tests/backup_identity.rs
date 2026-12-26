//! A backup repository owns only its own files.
use std::fs;

use atoll_store::{
    Store,
    backup::{BackupOptions, RecoveryKey, Repository, Retention},
};

type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn options() -> BackupOptions {
    BackupOptions {
        dedup_key: [9; 32].into(),
        max_bytes: None,
        created_at: Some(1_000),
    }
}

#[test]
fn a_new_repository_refuses_unrelated_files() -> Result {
    let dir = tempfile::tempdir()?;
    let notes = dir.path().join("objects/team/notes");
    fs::create_dir_all(dir.path().join("objects/team"))?;
    fs::write(&notes, b"keep")?;
    let key = RecoveryKey::generate()?;
    let result = Repository::init(dir.path(), &key.recipient());
    if let Ok(repo) = &result {
        repo.prune(&Retention::default(), None)?;
    }
    assert!(notes.is_file());
    assert!(result.is_err());
    Ok(())
}

#[test]
fn collection_ignores_foreign_names_even_in_a_valid_shard() -> Result {
    let dir = tempfile::tempdir()?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(dir.path(), &key.recipient())?;
    for shard in ["team", "ab"] {
        let path = dir.path().join("objects").join(shard);
        fs::create_dir_all(&path)?;
        fs::write(path.join("notes"), b"keep")?;
        repo.prune(&Retention::default(), None)?;
        assert_eq!(fs::read(path.join("notes"))?, b"keep");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn links_never_redirect_collection() -> Result {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir()?;
    let repo = Repository::init(dir.path(), &RecoveryKey::generate()?.recipient())?;
    let other = tempfile::tempdir()?;
    let outside = other.path().join("ab");
    fs::create_dir(&outside)?;
    let victim = outside.join("c".repeat(62));
    fs::write(&victim, b"keep")?;
    let objects = dir.path().join("objects");
    fs::remove_dir(&objects)?;
    symlink(other.path(), &objects)?;
    let _ = repo.prune(&Retention::default(), None);
    assert_eq!(fs::read(&victim)?, b"keep");
    Ok(())
}

#[test]
fn an_open_handle_rejects_a_replacement_with_the_same_recipient() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("control"))?;
    let key = RecoveryKey::generate()?;
    let path = dir.path().join("repo");
    let repo = Repository::init(&path, &key.recipient())?;
    fs::rename(&path, dir.path().join("first"))?;
    let other = Repository::init(&path, &key.recipient())?;
    assert!(store.backup(&repo, &options()).is_err());
    assert!(repo.prune(&Retention::default(), None).is_err());
    assert!(other.generations()?.is_empty());
    Ok(())
}

#[test]
fn an_unmarked_shard_cannot_be_claimed_by_a_modern_repository() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("control"))?;
    let key = RecoveryKey::generate()?;
    let path = dir.path().join("repo");
    let repo = Repository::init(&path, &key.recipient())?;
    let first = store.backup(&repo, &options())?;
    let shard = fs::read_dir(path.join("objects"))?.next().unwrap()?.path();
    let object = fs::read_dir(&shard)?
        .flatten()
        .find(|f| f.file_name().len() == 62)
        .unwrap()
        .path();
    let name = object.file_name().unwrap();
    fs::rename(&shard, dir.path().join("saved"))?;
    fs::create_dir(&shard)?;
    let foreign = shard.join(name);
    fs::copy(dir.path().join("saved").join(name), &foreign)?;
    assert!(store.backup(&repo, &options()).is_err());
    assert!(foreign.is_file());
    assert!(
        path.join("generations")
            .join(format!("{}.json", first.id))
            .is_file()
    );
    Ok(())
}

#[test]
fn a_legacy_repository_gains_one_stable_identity_on_first_write() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("control"))?;
    let key = RecoveryKey::generate()?;
    let path = dir.path().join("repo");
    let repo = Repository::init(&path, &key.recipient())?;
    let first = store.backup(&repo, &options())?;
    let marker = path.join("atoll-backup.json");
    for shard in fs::read_dir(path.join("objects"))? {
        let owner = shard?.path().join(".atoll-shard");
        if owner.try_exists()? {
            fs::remove_file(owner)?;
        }
    }
    fs::write(
        &marker,
        serde_json::to_vec(
            &serde_json::json!({"format":1, "recipient":key.recipient().to_string()}),
        )?,
    )?;
    let repo = Repository::open(&path)?;
    assert!(repo.verify(&first.id, Some(&key))?.problems.is_empty());
    let read = || -> std::result::Result<serde_json::Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&fs::read(&marker)?)?)
    };
    assert!(read()?["id"].is_null());
    store.backup(&repo, &options())?;
    let id = read()?["id"].clone();
    assert!(id.as_str().is_some_and(|id| id.len() >= 32));
    store.backup(&repo, &options())?;
    assert_eq!(read()?["id"], id);
    assert!(repo.verify(&first.id, Some(&key))?.problems.is_empty());
    Ok(())
}

#[test]
fn the_first_write_can_reuse_a_shard_emptied_by_legacy_retention() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("control"))?;
    let key = RecoveryKey::generate()?;
    let path = dir.path().join("repo");
    let repo = Repository::init(&path, &key.recipient())?;
    let old = store.backup(&repo, &options())?;
    // The old collector left empty shard directories after expiry.
    fs::remove_file(path.join("generations").join(format!("{}.json", old.id)))?;
    for shard in fs::read_dir(path.join("objects"))? {
        for entry in fs::read_dir(shard?.path())? {
            fs::remove_file(entry?.path())?;
        }
    }
    fs::write(
        path.join("atoll-backup.json"),
        serde_json::to_vec(
            &serde_json::json!({"format":1, "recipient":key.recipient().to_string()}),
        )?,
    )?;
    let upgraded = Repository::open(&path)?;
    let next = store.backup(&upgraded, &options())?;
    assert!(upgraded.id().is_some());
    assert!(upgraded.verify(&next.id, Some(&key))?.problems.is_empty());
    Ok(())
}
