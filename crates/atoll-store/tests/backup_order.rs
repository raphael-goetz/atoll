//! Publication order and fallback protection.
use atoll_store::{
    Store,
    backup::{BackupOptions, RecoveryKey, Repository, Retention},
};
use std::fs;
type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn options(time: u64) -> BackupOptions {
    BackupOptions {
        dedup_key: [9; 32].into(),
        max_bytes: None,
        created_at: Some(time),
    }
}

#[test]
fn a_clock_correction_in_one_hour_keeps_the_last_publication() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("data"))?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(dir.path().join("repo"), &key.recipient())?;
    store.backup(&repo, &options(2_400))?;
    let second = store.backup(&repo, &options(1_800))?;
    assert_eq!(repo.latest()?, second);
    let report = repo.prune(&Retention::default(), None)?;
    assert_eq!(report.kept, [second.id]);
    Ok(())
}

#[test]
fn a_generation_missing_one_object_cannot_displace_a_sound_one() -> Result {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    let store = Store::open(&data)?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(dir.path().join("repo"), &key.recipient())?;
    let first = store.backup(&repo, &options(1_000))?;
    fs::write(data.join("new"), b"changed")?;
    let second = store.backup(&repo, &options(1_100))?;
    let manifest =
        |id: &str| -> std::result::Result<serde_json::Value, Box<dyn std::error::Error>> {
            Ok(serde_json::from_slice(&fs::read(
                repo.root().join("generations").join(format!("{id}.json")),
            )?)?)
        };
    let previous = manifest(&first.id)?;
    let latest = manifest(&second.id)?;
    let unique = latest["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| !previous["objects"].as_array().unwrap().contains(o))
        .unwrap();
    let id = unique["id"].as_str().unwrap();
    let path = repo.root().join("objects").join(&id[..2]).join(&id[2..]);
    // The slot winner can look complete in the inventory yet fail a full
    // object check. An approved removal must check again at execution.
    let mut damaged = fs::read(&path)?;
    damaged[0] ^= 1;
    fs::write(&path, damaged)?;
    let approved = [first.id.clone()].into_iter().collect();
    assert!(matches!(
        repo.remove(&approved, &Retention::default()),
        Err(atoll_store::backup::BackupError::NoReplacement)
    ));
    assert_eq!(repo.latest()?, first);
    fs::remove_file(path)?;
    repo.prune(&Retention::default(), None)?;
    assert!(repo.verify(&first.id, Some(&key))?.problems.is_empty());
    Ok(())
}

#[test]
fn a_damaged_encrypted_manifest_cannot_displace_the_last_restorable_copy() -> Result {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    let store = Store::open(&data)?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(dir.path().join("repo"), &key.recipient())?;
    fs::write(data.join("state"), b"first")?;
    let first = store.backup(&repo, &options(1_000))?;
    fs::write(data.join("state"), b"second")?;
    let second = store.backup(&repo, &options(1_100))?;

    // Keep the JSON, every object and its digest intact. Change just one
    // digit of the sealed body, where the per-file recovery material lives.
    let name = format!("{}.json", second.id);
    let path = repo.root().join("generations").join(&name);
    let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    let mut body = manifest["body"].as_str().ok_or("missing body")?.to_owned();
    let replacement = if body.starts_with('0') { "1" } else { "0" };
    body.replace_range(..1, replacement);
    manifest["body"] = body.into();
    fs::write(&path, serde_json::to_vec(&manifest)?)?;
    assert!(repo.verify(&second.id, Some(&key)).is_err());

    let pruned = repo.prune(&Retention::default(), None)?;
    assert!(!pruned.removed.contains(&first.id));
    let target = dir.path().join("recovered");
    let report = repo.restore(None, &key, &target)?;
    assert_eq!(report.generation, first.id);
    assert!(report.unreadable.contains(&name));
    assert_eq!(fs::read(target.join("state"))?, b"first");
    Ok(())
}

#[test]
fn each_retention_slot_keeps_its_newest_intact_generation() -> Result {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    let store = Store::open(&data)?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(dir.path().join("repo"), &key.recipient())?;
    let first = store.backup(&repo, &options(1_000))?;
    let middle = store.backup(&repo, &options(4_000))?;
    fs::write(data.join("new"), b"last")?;
    let last = store.backup(&repo, &options(4_100))?;
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(
        repo.root()
            .join("generations")
            .join(format!("{}.json", last.id)),
    )?)?;
    let id = manifest["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["size"] == 20)
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let path = repo.root().join("objects").join(&id[..2]).join(&id[2..]);
    let mut bytes = fs::read(&path)?;
    bytes[0] ^= 1;
    fs::write(path, bytes)?;
    let policy = Retention {
        hourly: 2,
        daily: 0,
        weekly: 0,
        max_bytes: None,
    };
    let plan = repo.inventory()?.plan(&policy, None);
    assert!(plan.kept.contains(&middle));
    let approved = [middle.id.clone()].into_iter().collect();
    assert!(repo.remove(&approved, &policy)?.removed.is_empty());
    let report = repo.prune(&policy, None)?;
    assert_eq!(report.kept, [first.id, middle.id.clone()]);
    assert!(repo.verify(&middle.id, Some(&key))?.problems.is_empty());
    Ok(())
}
