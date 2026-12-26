//! Encrypted backups, retention, verification, restore and store upgrades.

use std::{fs, path::Path};

use atoll_store::{
    Error, ReadTransaction, Reversibility, Storage, Store, StoreMigration, Table, WriteTransaction,
    WriteTx,
    backup::{BackupError, BackupOptions, RecoveryKey, Repository, Retention},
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
    let digest = "ab".repeat(32);
    let checkpoint = world.join(".atoll/checkpoints").join(&digest);
    fs::create_dir_all(checkpoint.join("region"))?;
    fs::create_dir_all(checkpoint.join("empty"))?;
    fs::write(checkpoint.join("level.dat"), b"saved level")?;
    fs::write(checkpoint.join("region/r.0.0.mca"), vec![3; 9000])?;
    fs::write(
        world.join(".atoll/CURRENT"),
        format!("generation = 1\ndigest = \"{digest}\"\n"),
    )?;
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
fn world_cleanup_blocks_new_generations_until_every_writer_has_acknowledged() -> TestResult {
    const QUEUE: Table<str, Value> = Table::new("privacy.world_erasure", 1);
    let data = tempfile::tempdir()?;
    let repo_dir = tempfile::tempdir()?;
    let store = installation(data.path())?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(repo_dir.path(), &key.recipient())?;
    let instance = data.path().join("node/dev/instances/ins_fixture");
    let receipt = instance.join("data/.atoll-privacy");
    fs::create_dir_all(&receipt)?;
    for staged in [false, true] {
        store.write(|tx| {
            tx.put(QUEUE, "job", &json!({"staged":staged}), None)
                .map(drop)
        })?;
        if staged {
            fs::write(receipt.join("request.json"), b"selector")?;
        }
        assert!(matches!(
            store.backup(&repo, &options(1_000)),
            Err(BackupError::WorldCleanup)
        ));
        assert!(repo.generations()?.is_empty());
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
    fs::write(instance.join("1/console/1.cmd"), "say test")?;
    fs::write(instance.join("1/console/last"), "1")?;
    fs::write(instance.join("data/live.json"), "{}")?;
    fs::write(instance.join("data/furniture-v1-0.json"), "{}")?;
    fs::write(instance.join("data/item-deliveries-v1.json"), "{}")?;
    fs::write(instance.join("data/clicks/1.json"), "{}")?;
    store.write(|tx| tx.delete(QUEUE, "job", None).map(drop))?;
    let good = store.backup(&repo, &options(2_000))?;
    let target = tempfile::tempdir()?;
    repo.restore(Some(&good.id), &key, target.path())?;
    assert!(!target.path().join("privacy-nodes").exists());
    let instance = target.path().join("node/dev/instances/ins_fixture");
    assert!(instance.join("1/launch.json").is_file());
    assert_eq!(fs::read_to_string(instance.join("1/console/last"))?, "1");
    for private in [
        "1/console/1.cmd",
        "data/live.json",
        "data/results/round.partial",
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
            objects.push(file?.path());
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
    assert_eq!(fs::read_dir(target.path().join("restore"))?.count(), 0);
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
