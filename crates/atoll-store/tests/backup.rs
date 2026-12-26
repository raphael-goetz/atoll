//! Encrypted backups, retention, verification, restore and store upgrades.

use std::{fs, path::Path};

use atoll_store::{
    Error, ReadTransaction, Reversibility, Storage, Store, StoreMigration, Table, WriteTransaction,
    WriteTx,
    backup::{BackupError, BackupOptions, RecoveryKey, Repository, Retention, checkpoint_digest},
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ROWS: Table<str, Value> = Table::new("fixture.rows", 1);

fn options(created_at: u64) -> BackupOptions {
    BackupOptions {
        dedup_key: zeroize::Zeroizing::new([7; 32]),
        max_bytes: None,
        created_at: Some(created_at),
    }
}

/// Publish a checkpoint as a server does: staged, renamed to its digest, then
/// named by an atomic manifest replacement.
fn publish(
    world: &Path,
    level: &[u8],
    region: &[u8],
) -> Result<String, Box<dyn std::error::Error>> {
    let checkpoints = world.join(".atoll/checkpoints");
    let staging = checkpoints.join(".tmp-fixture");
    fs::create_dir_all(staging.join("region"))?;
    fs::create_dir_all(staging.join("empty"))?;
    fs::write(staging.join("level.dat"), level)?;
    fs::write(staging.join("region/r.0.0.mca"), region)?;
    let digest = checkpoint_digest(&staging)?;
    fs::rename(&staging, checkpoints.join(&digest))?;
    let manifest = world.join(".atoll/.tmp-CURRENT");
    fs::write(
        &manifest,
        format!("generation = 1\ndigest = \"{digest}\"\n"),
    )?;
    fs::rename(manifest, world.join(".atoll/CURRENT"))?;
    Ok(digest)
}

fn installation(data: &Path) -> Result<Store, Box<dyn std::error::Error>> {
    let store = Store::open(data)?;
    let blob = store.blobs().put(b"pack bytes")?;
    store.write(|tx| {
        tx.put(ROWS, "account", &json!({"handle": "owner"}), Some(0))?;
        tx.put(ROWS, "pack", &json!({"blob": blob.to_string()}), Some(0))?;
        tx.append("audit.recorded", json!({"seq": 1}))?;
        Ok(())
    })?;
    fs::write(data.join("webhooks.key"), [1; 32])?;
    let world = data.join("node/dev/instances/ins_survival/world");
    publish(&world, b"saved level", &[3; 9000])?;
    fs::write(world.join(".atoll/generation"), "1")?;
    // Live, unsaved state must not enter the backup.
    fs::write(world.join("level.dat"), b"live level")?;
    let instance = data.join("node/dev/instances/ins_fixture/1");
    fs::create_dir_all(&instance)?;
    fs::write(instance.join("launch.json"), b"{}")?;
    // The node read assignments that the store snapshot does not hold yet.
    fs::write(data.join("node/dev/cursor.json"), "9000")?;
    fs::create_dir_all(data.join("node/dev/cache"))?;
    fs::write(data.join("node/dev/cache/artifact"), b"rebuildable")?;
    // An open build world that is being saved: its checkpoint is not there.
    let build = data.join("build/build-1/instance/world/.atoll");
    fs::create_dir_all(&build)?;
    fs::write(
        build.join("CURRENT"),
        format!("generation = 1\ndigest = \"{}\"\n", "cd".repeat(32)),
    )?;
    Ok(store)
}

#[test]
fn pending_world_cleanup_covers_each_generation_until_the_first_clean_replacement() -> TestResult {
    use atoll_store::backup::{Erasure, Expiry, REPLAY};
    const EXPIRY: Table<str, Erasure> = Table::new("privacy.backup_expiry", 1);
    const QUEUE: Table<str, Value> = Table::new("privacy.world_erasure", 1);
    let data = tempfile::tempdir()?;
    let repo_dir = tempfile::tempdir()?;
    let store = installation(data.path())?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(repo_dir.path(), &key.recipient())?;
    let instance = data.path().join("node/dev/instances/ins_fixture");
    let receipt = instance.join("data/.atoll-privacy");
    fs::create_dir_all(&receipt)?;
    let before = store.backup(&repo, &options(900))?;
    let mut entry = Erasure {
        subject: None,
        repository: None,
        generations: None,
        erased_at: "2026-01-01T00:00:00Z".parse()?,
        expire_at: "2026-01-31T00:00:00Z".parse()?,
        replay: Some(json!({"selector":"world-fixture"})),
    };
    let publication = store.prepare_erasure(
        repo.clone(),
        key.recipient(),
        &store.erasure_key()?,
        "job",
        &mut entry,
    )?;
    let revision = store.write(|tx| {
        tx.put(QUEUE, "job", &json!({"staged":false}), Some(0))?;
        tx.put(EXPIRY, "job", &entry, Some(0))
    })?;
    publication.finish()?;
    drop(publication);
    let mut covered = vec![before.id];
    for staged in [false, true] {
        store.write(|tx| {
            tx.put(QUEUE, "job", &json!({"staged":staged}), None)
                .map(drop)
        })?;
        if staged {
            fs::write(receipt.join("request.json"), b"selector")?;
        }
        covered.push(store.backup(&repo, &options(1_000))?.id);
    }
    let expiry = Some(Expiry { revision });
    assert!(matches!(
        repo.prune(&Retention::default(), expiry),
        Err(BackupError::NoReplacement)
    ));
    for id in &covered {
        let target = tempfile::tempdir()?;
        let report = repo.restore(Some(id), &key, target.path())?;
        assert_eq!(report.erasures_staged, 1);
        let receipt = Store::open(target.path())?
            .read(|tx| tx.get(REPLAY, "job"))?
            .unwrap();
        assert_eq!(receipt.value.expire_at, entry.expire_at);
    }
    fs::write(receipt.join("request.json"), b"null")?;
    fs::create_dir_all(data.path().join("privacy-nodes/offline"))?;
    fs::write(
        data.path().join("privacy-nodes/offline/identity.json"),
        b"private",
    )?;
    fs::create_dir_all(instance.join("1/console"))?;
    fs::create_dir_all(instance.join("data/clicks"))?;
    fs::create_dir_all(instance.join("data/results"))?;
    fs::write(instance.join("data/results/round.partial"), b"unpublished")?;
    fs::create_dir_all(instance.join("data/refused"))?;
    fs::write(instance.join("data/refused/bad.json"), b"{")?;
    fs::write(instance.join("1/console/1.cmd"), "say test")?;
    fs::write(instance.join("1/console/last"), "1")?;
    fs::write(instance.join("data/live.json"), "{}")?;
    fs::write(instance.join("data/furniture-v1-0.json"), "{}")?;
    fs::write(instance.join("data/item-deliveries-v1.json"), "{}")?;
    fs::write(instance.join("data/clicks/1.json"), "{}")?;
    store.write(|tx| tx.delete(QUEUE, "job", None).map(drop))?;
    let good = store.backup(&repo, &options(2_000))?;
    let target = tempfile::tempdir()?;
    assert_eq!(
        repo.restore(Some(&good.id), &key, target.path())?
            .erasures_staged,
        0
    );
    let pruned = repo.prune(&Retention::default(), expiry)?;
    assert_eq!(pruned.removed, covered);
    assert_eq!(pruned.kept, [good.id]);
    assert!(!target.path().join("privacy-nodes").exists());
    let instance = target.path().join("node/dev/instances/ins_fixture");
    assert!(instance.join("1/launch.json").is_file());
    assert!(!instance.join("1/console").exists());
    for private in [
        "1/console/1.cmd",
        "data/live.json",
        "data/results/round.partial",
        "data/refused",
        "data/furniture-v1-0.json",
        "data/item-deliveries-v1.json",
        "data/clicks",
        "data/.atoll-privacy",
    ] {
        assert!(!instance.join(private).exists());
    }
    Ok(())
}

#[test]
fn restore_rebuilds_records_blobs_keys_and_world_checkpoints() -> TestResult {
    let data = tempfile::tempdir()?;
    let repo_dir = tempfile::tempdir()?;
    let store = installation(data.path())?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(repo_dir.path(), &key.recipient())?;
    let first = store.backup(&repo, &options(1_000))?;
    // Writers keep working; the second generation shares unchanged objects.
    store.write(|tx| tx.put(ROWS, "late", &json!(2), Some(0)).map(drop))?;
    let second = store.backup(&repo, &options(5_000))?;
    assert!(second.objects >= first.objects);
    let report = repo.verify(&second.id, Some(&key))?;
    assert!(report.problems.is_empty(), "{:?}", report.problems);

    let target = tempfile::tempdir()?;
    let restored_dir = target.path().join("control");
    let report = repo.restore(Some(&first.id), &key, &restored_dir)?;
    assert_eq!(report.worlds, 1);
    let restored = Store::open(&restored_dir)?;
    let original = store.read(|tx| tx.scan(ROWS))?;
    let rows = restored.read(|tx| tx.scan(ROWS))?;
    // The first generation predates the late row; revisions survive.
    let before: Vec<_> = original
        .into_iter()
        .filter(|(key, _)| key != "late")
        .collect();
    assert_eq!(rows, before);
    assert_eq!(fs::read(restored_dir.join("webhooks.key"))?, [1; 32]);
    let world = restored_dir.join("node/dev/instances/ins_survival/world");
    assert_eq!(fs::read(world.join("level.dat"))?, b"saved level");
    assert_eq!(fs::read(world.join("region/r.0.0.mca"))?, vec![3; 9000]);
    assert!(world.join("empty").is_dir());
    assert!(!restored_dir.join("node/dev/cache").exists());
    // The restored node starts from the store and settles its records once.
    assert!(!restored_dir.join("node/dev/cursor.json").exists());
    assert_eq!(
        fs::read_to_string(restored_dir.join("node/dev/restored"))?,
        first.id
    );
    // The same holds for a backup taken before that node ran.
    let next = restored.backup(&repo, &options(9_000))?;
    let last = target.path().join("last");
    repo.restore(Some(&next.id), &key, &last)?;
    assert_eq!(fs::read_to_string(last.join("node/dev/restored"))?, next.id);
    assert!(!restored_dir.join("build").exists());
    assert!(
        restored_dir
            .join("node/dev/instances/ins_fixture/1/launch.json")
            .is_file()
    );
    let blob = rows[1].1.value["blob"]
        .as_str()
        .unwrap_or_default()
        .parse()?;
    assert_eq!(restored.blobs().get(blob)?, b"pack bytes");
    assert_eq!(restored.read(|tx| tx.outbox_tail())?, 1);

    // A non-empty target is refused.
    assert!(matches!(
        repo.restore(None, &key, &restored_dir),
        Err(BackupError::TargetNotEmpty)
    ));
    // Another key cannot open the backup, and leaves nothing behind.
    let other = target.path().join("other");
    let error = repo.restore(None, &RecoveryKey::generate()?, &other);
    assert!(
        matches!(error, Err(BackupError::WrongRecoveryKey)),
        "{error:?}"
    );
    assert!(
        error
            .err()
            .is_some_and(|e| e.to_string().contains("recovery key"))
    );
    assert!(!other.exists());
    Ok(())
}

/// The server publishes checkpoint B after the backup listed checkpoint A,
/// and in the second case also prunes A while A is being read.
#[test]
fn a_checkpoint_published_during_a_backup_never_mixes_two_worlds() -> TestResult {
    const WORLD: &str = "node/dev/instances/ins_survival/world";
    for (moment, prune) in [("/.atoll/CURRENT", false), ("/level.dat", true)] {
        let data = tempfile::tempdir()?;
        let repo_dir = tempfile::tempdir()?;
        let store = installation(data.path())?;
        let world = data.path().join(WORLD);
        let first = checkpoint_name(&world)?;
        let key = RecoveryKey::generate()?;
        let repo = Repository::init(repo_dir.path(), &key.recipient())?;
        let mut published = None;
        let generation = store.backup_observed(&repo, &options(1_000), &mut |path| {
            if published.is_none() && path.starts_with(WORLD) && path.ends_with(moment) {
                published = publish(&world, b"level B", &[4; 7000]).ok();
                if prune {
                    let _ = fs::remove_dir_all(world.join(".atoll/checkpoints").join(&first));
                }
            }
        })?;
        let second = published.ok_or("the moment never came")?;
        assert_ne!(first, second);
        for key in [None, Some(&key)] {
            let report = repo.verify(&generation.id, key)?;
            assert_eq!(report.problems, Vec::<String>::new());
            assert_eq!(report.worlds, Some(1));
        }
        let target = tempfile::tempdir()?;
        let report = repo.restore(None, &key, target.path())?;
        assert_eq!(report.worlds, 1);
        let restored = target.path().join(WORLD);
        // Whole checkpoint A while it exists, whole checkpoint B otherwise.
        let (name, level, region) = if prune {
            (second, b"level B".as_slice(), vec![4; 7000])
        } else {
            (first, b"saved level".as_slice(), vec![3; 9000])
        };
        assert_eq!(checkpoint_name(&restored)?, name);
        assert_eq!(fs::read(restored.join("level.dat"))?, level);
        assert_eq!(fs::read(restored.join("region/r.0.0.mca"))?, region);
        let kept: Vec<_> = fs::read_dir(restored.join(".atoll/checkpoints"))?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<Result<_, _>>()?;
        assert_eq!(kept, [name.as_str()]);
    }
    Ok(())
}

fn checkpoint_name(world: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let manifest = fs::read_to_string(world.join(".atoll/CURRENT"))?;
    let digest = manifest
        .split('"')
        .nth(1)
        .ok_or("the manifest names no checkpoint")?;
    Ok(digest.into())
}

/// A source whose checkpoint lacks a file is refused: no generation appears
/// and the ones before it stay intact.
#[test]
fn an_incomplete_checkpoint_is_never_written_as_a_generation() -> TestResult {
    let data = tempfile::tempdir()?;
    let repo_dir = tempfile::tempdir()?;
    let store = installation(data.path())?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(repo_dir.path(), &key.recipient())?;
    let good = store.backup(&repo, &options(1_000))?;
    let world = data.path().join("node/dev/instances/ins_survival/world");
    let checkpoint = world
        .join(".atoll/checkpoints")
        .join(checkpoint_name(&world)?);
    fs::remove_file(checkpoint.join("region/r.0.0.mca"))?;
    assert!(matches!(
        store.backup(&repo, &options(2_000)),
        Err(BackupError::DamagedSource(_))
    ));
    assert_eq!(repo.generations()?, std::slice::from_ref(&good));
    assert!(repo.verify(&good.id, Some(&key))?.problems.is_empty());
    Ok(())
}

#[test]
fn damaged_and_missing_objects_are_reported_by_name() -> TestResult {
    let data = tempfile::tempdir()?;
    let repo_dir = tempfile::tempdir()?;
    let store = installation(data.path())?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(repo_dir.path(), &key.recipient())?;
    let generation = store.backup(&repo, &options(1_000))?;
    let mut objects = Vec::new();
    for dir in fs::read_dir(repo_dir.path().join("objects"))? {
        for file in fs::read_dir(dir?.path())? {
            let file = file?;
            if file.file_name().len() == 62 {
                objects.push(file.path());
            }
        }
    }
    objects.sort();
    let truncated = &objects[0];
    let bytes = fs::read(truncated)?;
    fs::write(truncated, &bytes[..bytes.len() / 2])?;
    fs::remove_file(&objects[1])?;
    let report = repo.verify(&generation.id, None)?;
    assert_eq!(report.problems.len(), 2, "{:?}", report.problems);
    let name = |path: &Path| -> String {
        let dir = path
            .parent()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned());
        format!(
            "{}{}",
            dir.unwrap_or_default(),
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        )
    };
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.contains(&name(truncated)) && p.contains("truncated"))
    );
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.contains(&name(&objects[1])) && p.contains("missing"))
    );
    let target = tempfile::tempdir()?;
    let error = repo.restore(None, &key, &target.path().join("restore"));
    assert!(matches!(error, Err(BackupError::Damaged(_))), "{error:?}");
    assert!(!target.path().join("restore").try_exists()?);
    Ok(())
}

#[test]
fn retention_and_storage_limits_never_damage_surviving_generations() -> TestResult {
    let data = tempfile::tempdir()?;
    let repo_dir = tempfile::tempdir()?;
    let store = installation(data.path())?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(repo_dir.path(), &key.recipient())?;
    // Hourly backups for three days, each with one new record.
    for hour in 0..72u64 {
        store.write(|tx| {
            tx.put(ROWS, &format!("hour-{hour}"), &json!(hour), Some(0))
                .map(drop)
        })?;
        store.backup(&repo, &options(1_700_000_000 + hour * 3600))?;
    }
    let policy = Retention {
        hourly: 6,
        daily: 2,
        weekly: 1,
        max_bytes: None,
    };
    let report = repo.prune(&policy, None)?;
    assert!(report.objects_removed > 0);
    assert_eq!(report.kept.len(), repo.generations()?.len());
    assert!(report.kept.len() <= 9 && report.kept.len() >= 6);
    for id in &report.kept {
        let verified = repo.verify(id, Some(&key))?;
        assert!(
            verified.problems.is_empty(),
            "{id}: {:?}",
            verified.problems
        );
    }
    // The storage limit fails a new backup cleanly.
    let usage = repo.usage()?;
    store.write(|tx| {
        tx.put(ROWS, "big", &json!("x".repeat(50_000)), Some(0))
            .map(drop)
    })?;
    let limited = BackupOptions {
        max_bytes: Some(usage + 10),
        ..options(1_800_000_000)
    };
    assert!(matches!(
        store.backup(&repo, &limited),
        Err(BackupError::LimitReached { .. })
    ));
    assert_eq!(repo.usage()?, usage);
    // A failing disk (a read-only object directory) fails cleanly too.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let objects = repo_dir.path().join("objects");
        fs::set_permissions(&objects, fs::Permissions::from_mode(0o500))?;
        for dir in fs::read_dir(&objects)? {
            fs::set_permissions(dir?.path(), fs::Permissions::from_mode(0o500))?;
        }
        let failed = store.backup(&repo, &options(1_800_000_100));
        for dir in fs::read_dir(&objects)? {
            fs::set_permissions(dir?.path(), fs::Permissions::from_mode(0o700))?;
        }
        fs::set_permissions(&objects, fs::Permissions::from_mode(0o700))?;
        assert!(matches!(failed, Err(BackupError::Io(_))), "{failed:?}");
    }
    assert_eq!(repo.generations()?.len(), report.kept.len());
    for id in &report.kept {
        assert!(repo.verify(id, Some(&key))?.problems.is_empty());
    }
    Ok(())
}

#[test]
fn newer_stores_are_refused_and_dumps_round_trip() -> TestResult {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    store.write(|tx| tx.put(ROWS, "a", &json!(1), Some(0)).map(drop))?;
    let mut dump = Vec::new();
    let summary = store.export_snapshot(&mut dump)?;
    assert_eq!((summary.tables, summary.rows), (1, 1));
    let copy = tempfile::tempdir()?;
    let (imported, read) = Store::import_snapshot(copy.path(), dump.as_slice())?;
    assert_eq!(read, summary);
    assert_eq!(
        imported.read(|tx| tx.scan(ROWS))?,
        store.read(|tx| tx.scan(ROWS))?
    );
    let truncated = tempfile::tempdir()?;
    let half = &dump[..dump.len() - 10];
    assert!(Store::import_snapshot(truncated.path(), half).is_err());
    drop((store, imported));

    // Pretend a newer binary wrote the store.
    let db = redb::Database::create(data.path().join("atoll.redb"))?;
    let tx = db.begin_write()?;
    tx.open_table(redb::TableDefinition::<&str, u64>::new("__atoll.meta"))?
        .insert("format", atoll_store::FORMAT + 1)?;
    tx.commit()?;
    drop(db);
    assert!(matches!(
        Store::open(data.path()),
        Err(Error::NewerStore { .. })
    ));
    Ok(())
}

// A migration that rewrites rows two at a time. The test can make it fail
// after a number of batches to simulate a crash.
static FAIL_AFTER: std::sync::Mutex<Option<usize>> = std::sync::Mutex::new(None);

fn batch(tx: &mut WriteTx, cursor: Option<Value>) -> atoll_store::Result<Option<Value>> {
    let mut guard = FAIL_AFTER.lock().map_err(|_| Error::Corrupt("lock"))?;
    if let Some(left) = guard.as_mut() {
        if *left == 0 {
            return Err(Error::Corrupt("simulated crash"));
        }
        *left -= 1;
    }
    drop(guard);
    let start = cursor.and_then(|c| c.as_u64()).unwrap_or(0);
    let rows = tx.scan(ROWS)?;
    let mut done = 0;
    for (key, row) in rows.iter().skip(start as usize).take(2) {
        let mut value = row.value.clone();
        value["migrated"] = json!(true);
        tx.put(ROWS, key, &value, Some(row.version))?;
        done += 1;
    }
    let next = start + done;
    Ok((next < rows.len() as u64).then(|| json!(next)))
}

const PLAN: &[StoreMigration] = &[StoreMigration {
    id: "fixture.mark-migrated",
    summary: "Mark every fixture row as migrated",
    reversibility: Reversibility::Rollback,
    batch,
}];

fn seeded() -> Result<(tempfile::TempDir, Store), Box<dyn std::error::Error>> {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    store.write(|tx| {
        for i in 0..7 {
            tx.put(ROWS, &format!("row-{i}"), &json!({"i": i}), Some(0))?;
        }
        Ok(())
    })?;
    Ok((data, store))
}

#[test]
fn interrupted_migration_resumes_and_matches_a_clean_upgrade() -> TestResult {
    let (_clean_dir, clean) = seeded()?;
    *FAIL_AFTER.lock().map_err(|_| "lock")? = None;
    assert_eq!(clean.run_migrations(PLAN)?, ["fixture.mark-migrated"]);
    let expected: Vec<Value> = clean
        .read(|tx| tx.scan(ROWS))?
        .into_iter()
        .map(|(_, row)| row.value)
        .collect();

    let (dir, store) = seeded()?;
    *FAIL_AFTER.lock().map_err(|_| "lock")? = Some(2);
    assert!(store.run_migrations(PLAN).is_err());
    *FAIL_AFTER.lock().map_err(|_| "lock")? = None;
    let state = store.migration_status(PLAN)?;
    assert!(state[0].interrupted && !state[0].done);
    // Reopen as after a crash, then resume.
    drop(store);
    let store = Store::open(dir.path())?;
    assert_eq!(store.run_migrations(PLAN)?, ["fixture.mark-migrated"]);
    let resumed: Vec<Value> = store
        .read(|tx| tx.scan(ROWS))?
        .into_iter()
        .map(|(_, row)| row.value)
        .collect();
    assert_eq!(resumed, expected);
    assert!(store.migration_status(PLAN)?[0].done);
    assert!(store.run_migrations(PLAN)?.is_empty());
    // A binary that does not know this migration refuses the store.
    assert!(matches!(
        store.migration_status(&[]),
        Err(Error::UnknownMigration(_))
    ));
    Ok(())
}

/// A server removes a superseded checkpoint only under an exclusive lock on
/// its directory. Without the hold that lock is free while the backup reads.
#[cfg(unix)]
#[test]
fn a_backup_holds_the_checkpoint_it_reads() -> TestResult {
    let data = tempfile::tempdir()?;
    let repo_dir = tempfile::tempdir()?;
    let store = installation(data.path())?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(repo_dir.path(), &key.recipient())?;
    let world = data.path().join("node/dev/instances/ins_survival/world");
    let checkpoint = world
        .join(".atoll/checkpoints")
        .join(checkpoint_name(&world)?);
    let mut observed = 0;
    let mut free = 0;
    store.backup_observed(&repo, &options(1_000), &mut |path| {
        if path.contains("/.atoll/checkpoints/") {
            observed += 1;
            free += usize::from(
                fs::File::open(&checkpoint).is_ok_and(|directory| directory.try_lock().is_ok()),
            );
        }
    })?;
    assert!(observed > 0);
    assert_eq!(free, 0);
    // Released afterwards.
    fs::File::open(&checkpoint)?.try_lock()?;
    Ok(())
}

/// One damaged manifest must not hide the intact generations from someone who
/// has lost the host and has only the repository.
#[test]
fn a_damaged_manifest_is_named_and_the_others_stay_usable() -> TestResult {
    let data = tempfile::tempdir()?;
    let repo_dir = tempfile::tempdir()?;
    let store = installation(data.path())?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(repo_dir.path(), &key.recipient())?;
    let intact = store.backup(&repo, &options(1_000))?;
    let damaged = store.backup(&repo, &options(2_000))?;
    let name = format!("{}.json", damaged.id);
    let manifest = repo_dir.path().join("generations").join(&name);
    fs::write(&manifest, b"{ damaged")?;

    assert_eq!(repo.generations()?, std::slice::from_ref(&intact));
    assert_eq!(repo.latest()?, intact);
    assert_eq!(
        repo.verify(&intact.id, Some(&key))?.unreadable,
        std::slice::from_ref(&name)
    );
    let target = tempfile::tempdir()?;
    let report = repo.restore(None, &key, &target.path().join("newest"))?;
    assert_eq!(report.generation, intact.id);
    assert_eq!(report.unreadable, std::slice::from_ref(&name));
    // Asking for the damaged one is refused before anything is written.
    let refused = target.path().join("refused");
    for error in [
        repo.restore(Some(&damaged.id), &key, &refused).map(drop),
        repo.verify(&damaged.id, None).map(drop),
    ] {
        assert!(
            matches!(&error, Err(BackupError::Unreadable { manifest, .. }) if *manifest == name),
            "{error:?}"
        );
    }
    assert!(!refused.exists());
    // Without any readable generation the error names the files.
    fs::remove_file(
        repo_dir
            .path()
            .join("generations")
            .join(format!("{}.json", intact.id)),
    )?;
    let error = repo.restore(None, &key, &refused).map(drop);
    assert!(
        matches!(&error, Err(BackupError::Damaged(problems)) if problems[0].contains(&name)),
        "{error:?}"
    );
    Ok(())
}

#[test]
fn sealed_erasures_follow_snapshot_membership_and_survive_the_loss_of_the_store() -> TestResult {
    use atoll_store::backup::{Erasure, REPLAY};
    const EXPIRY: Table<str, Erasure> = Table::new("privacy.backup_expiry", 1);

    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let root = tempfile::tempdir()?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(root.path(), &key.recipient())?;
    let old = store.backup(&repo, &options(10_000))?;
    let list = root.path().join("erasures.json");
    let empty = fs::read(&list)?;
    let decision = Erasure {
        subject: None,
        repository: None,
        generations: None,
        erased_at: "2026-01-01T00:00:00Z".parse()?,
        expire_at: "2026-01-31T00:00:00Z".parse()?,
        replay: Some(json!({"selector":"opaque-fixture"})),
    };
    let publish = |fail| -> atoll_store::Result<()> {
        let mut decision = decision.clone();
        let publication = store
            .prepare_erasure(
                repo.clone(),
                key.recipient(),
                &store.erasure_key()?,
                "fixture",
                &mut decision,
            )
            .unwrap();
        // Another writer may commit while a prepared draft holds the repository.
        store.write(|tx| tx.put(Table::new("other", 1), &(), &(), None))?;
        store.write(|tx| {
            tx.put(EXPIRY, "fixture", &decision, Some(0))?;
            if fail {
                return Err(Error::Corrupt("audit failed"));
            }
            Ok(())
        })?;
        publication.finish()
    };
    assert!(publish(true).is_err());
    assert_eq!(fs::read(&list)?, empty);
    publish(false)?;
    assert!(!fs::read_to_string(&list)?.contains("fixture"));
    let copy = tempfile::tempdir()?;
    let first = repo.restore(Some(&old.id), &key, copy.path())?;
    assert_eq!(first.erasures_staged, 1, "no intervening backup required");
    let marker: Value = serde_json::from_slice(&fs::read(root.path().join("atoll-backup.json"))?)?;
    assert_eq!(marker["format"], 2);
    let staged = Store::open(copy.path())?;
    assert!(matches!(
        staged.migration_status(&[]),
        Err(Error::UnknownMigration(_))
    ));
    assert!(staged.migration_status(&[atoll_store::backup::REPLAY_MIGRATION])?[0].done);
    drop(staged);

    // A draft after the last published decision needs the original store to
    // reconcile it. Even an override must keep the known deletion and leave
    // the draft intact for that store.
    let pending = root.path().join("erasures.pending");
    let published = fs::read(&list)?;
    fs::write(&pending, &published)?;
    let target = tempfile::tempdir()?;
    let partial = repo.restore_with_options(Some(&old.id), &key, target.path(), true)?;
    assert_eq!(partial.erasures_staged, 1);
    assert!(partial.erasure_warning.is_some());
    let unverified = Store::open(target.path())?;
    assert!(matches!(
        unverified.sync_erasures(&repo),
        Err(BackupError::UnverifiedRestore)
    ));
    assert_eq!(fs::read(&pending)?, published);
    store.sync_erasures(&repo)?;
    assert!(!pending.exists());

    // Same second, then a clock moved backwards. Neither new snapshot can
    // restore the pre-erasure state.
    let same = store.backup(&repo, &options(10_000))?;
    let later = store.backup(&repo, &options(9_000))?;
    drop(store);
    data.close()?;
    for generation in [old, same, later] {
        let target = tempfile::tempdir()?;
        let report = repo.restore(Some(&generation.id), &key, target.path())?;
        let restored = Store::open(target.path())?;
        let pending = restored.read(|tx| tx.scan(REPLAY))?;
        assert_eq!(pending.len(), report.erasures_staged);
        if generation.id == first.generation {
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].1.value.replay, decision.replay);
            assert!(matches!(
                restored.backup(&repo, &options(20_000)),
                Err(BackupError::ErasureList)
            ));
        } else {
            assert!(pending.is_empty());
            let deadline = restored
                .read(|tx| tx.get(EXPIRY, "fixture"))?
                .unwrap()
                .value;
            assert_eq!(deadline.expire_at, decision.expire_at);
            assert!(
                deadline.replay.is_none(),
                "clean generations do not renew selectors"
            );
        }
    }
    Ok(())
}

#[test]
fn the_latest_list_cannot_silently_clear_a_generation_kept_only_on_a_copy() -> TestResult {
    use atoll_store::backup::{Erasure, Expiry};
    const EXPIRY: Table<str, Erasure> = Table::new("privacy.backup_expiry", 1);

    fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
        fs::create_dir(to)?;
        for child in fs::read_dir(from)? {
            let child = child?;
            let destination = to.join(child.file_name());
            if child.file_type()?.is_dir() {
                copy_tree(&child.path(), &destination)?;
            } else {
                fs::copy(child.path(), destination)?;
            }
        }
        Ok(())
    }

    let root = tempfile::tempdir()?;
    let store = Store::open(root.path().join("data"))?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(root.path().join("repo"), &key.recipient())?;
    let old = store.backup(&repo, &options(3_500))?;
    let copy = root.path().join("copy");
    copy_tree(repo.root(), &copy)?;
    let mut entry = Erasure {
        subject: None,
        repository: None,
        generations: None,
        erased_at: "2026-01-01T00:00:00Z".parse()?,
        expire_at: "2026-01-31T00:00:00Z".parse()?,
        replay: Some(json!({"selector":"opaque"})),
    };
    let publication = store.prepare_erasure(
        repo.clone(),
        key.recipient(),
        &store.erasure_key()?,
        "fixture",
        &mut entry,
    )?;
    let revision = store.write(|tx| tx.put(EXPIRY, "fixture", &entry, Some(0)))?;
    publication.finish()?;
    drop(publication);
    let update = || {
        fs::copy(
            repo.root().join("erasures.json"),
            copy.join("erasures.json"),
        )
    };
    update()?;
    let offline = Repository::open(&copy)?;
    assert_eq!(offline.verify_erasures(&old.id, &key)?, 1);
    // A clock correction puts both generations in the same retention slot.
    let clean = store.backup(&repo, &options(3_400))?;
    let retention = Retention {
        hourly: 1,
        daily: 0,
        weekly: 0,
        max_bytes: None,
    };
    let expiry = Some(Expiry { revision });
    assert_eq!(
        repo.inventory()?.plan(&retention, expiry).kept.as_slice(),
        std::slice::from_ref(&clean)
    );
    assert_eq!(repo.prune(&retention, expiry)?.kept, [clean.id]);
    store.sync_erasures(&repo)?;
    update()?;
    let target = root.path().join("restored");
    assert!(matches!(
        offline.restore(Some(&old.id), &key, &target),
        Err(BackupError::ErasureList)
    ));
    assert!(!target.exists());
    assert!(
        offline
            .restore_with_options(Some(&old.id), &key, &target, true)?
            .erasure_warning
            .is_some()
    );
    Ok(())
}

#[test]
fn missing_corrupt_and_unsettled_erasure_lists_require_an_explicit_override() -> TestResult {
    let source = tempfile::tempdir()?;
    let store = Store::open(source.path())?;
    let root = tempfile::tempdir()?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(root.path(), &key.recipient())?;
    store.backup(&repo, &options(999))?;
    let list = root.path().join("erasures.json");
    let intact = fs::read(&list)?;
    // Same installation key and recovery recipient, unrelated repository.
    let other = tempfile::tempdir()?;
    let second = Repository::init(other.path(), &key.recipient())?;
    store.backup(&second, &options(999))?;
    for issue in ["missing", "corrupt", "swapped", "pending"] {
        match issue {
            "missing" => fs::remove_file(&list)?,
            "corrupt" => fs::write(&list, b"{}")?,
            "swapped" => fs::write(&list, fs::read(other.path().join("erasures.json"))?)?,
            _ => {
                fs::write(&list, &intact)?;
                fs::write(root.path().join("erasures.pending"), &intact)?;
            }
        }
        let target = tempfile::tempdir()?;
        assert!(matches!(
            repo.restore(None, &key, target.path()),
            Err(BackupError::ErasureList)
        ));
        assert!(target.path().read_dir()?.next().is_none());
        assert!(store.backup(&repo, &options(1_000)).is_err());
        let report = repo.restore_with_options(None, &key, target.path(), true)?;
        assert!(report.erasure_warning.is_some());
        let restored = Store::open(target.path())?;
        assert!(matches!(
            restored.backup(&repo, &options(1_001)),
            Err(BackupError::UnverifiedRestore)
        ));
        restored.check_repository(&second)?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn restore_can_read_a_locked_down_copy_and_excludes_an_erasure_writer() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let source = tempfile::tempdir()?;
    let store = Store::open(source.path())?;
    let root = tempfile::tempdir()?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(root.path(), &key.recipient())?;
    store.backup(&repo, &options(10))?;
    let lock = root.path();
    let writer = fs::File::open(lock)?;
    writer.try_lock()?;
    let target = tempfile::tempdir()?;
    assert!(matches!(
        repo.restore(None, &key, target.path()),
        Err(BackupError::Busy)
    ));
    assert!(target.path().read_dir()?.next().is_none());
    drop(writer);
    fs::set_permissions(lock, fs::Permissions::from_mode(0o500))?;
    repo.restore(None, &key, target.path())?;
    fs::set_permissions(lock, fs::Permissions::from_mode(0o700))?;
    assert!(Store::open(target.path())?.check_restore().is_ok());
    Ok(())
}
