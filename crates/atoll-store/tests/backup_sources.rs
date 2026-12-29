//! A successful generation must contain each persistent world and its required files.

use std::{fs, path::Path};

use atoll_store::{
    Storage, Store,
    backup::{BackupError, BackupOptions, RecoveryKey, Repository, checkpoint_digest},
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn fixture(root: &Path) -> TestResult<(Store, Repository, BackupOptions, RecoveryKey)> {
    let store = Store::open(root.join("control"))?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(root.join("repo"), &key.recipient())?;
    let options = BackupOptions {
        dedup_key: zeroize::Zeroizing::new([7; 32]),
        max_bytes: None,
        created_at: Some(1_000),
    };
    Ok((store, repo, options, key))
}

fn publish(control: &Path, generation: u64) -> TestResult {
    let staging = control.join("checkpoints/staging");
    fs::create_dir_all(&staging)?;
    fs::write(staging.join("level.dat"), "complete")?;
    let digest = checkpoint_digest(&staging)?;
    fs::rename(staging, control.join("checkpoints").join(&digest))?;
    fs::write(
        control.join("CURRENT"),
        format!("generation = {generation}\ndigest = \"{digest}\"\n"),
    )?;
    Ok(())
}

#[test]
fn the_first_checkpoint_must_exist_before_a_world_can_be_backed_up() -> TestResult {
    let root = tempfile::tempdir()?;
    let (store, repo, options, _) = fixture(root.path())?;
    let world = store.data_dir().join("node/instances/survival/world");
    fs::create_dir_all(world.join(".atoll"))?;
    fs::write(world.join(".atoll/generation"), "1")?;
    fs::write(world.join("level.dat"), "live")?;
    let error = store.backup(&repo, &options).unwrap_err();
    assert!(matches!(error, BackupError::DamagedSource(_)));
    assert!(error.to_string().contains("checkpoint"), "{error}");
    assert!(repo.generations()?.is_empty());
    Ok(())
}

#[test]
fn losing_the_control_directory_does_not_make_a_node_world_safe_to_copy_live() -> TestResult {
    let root = tempfile::tempdir()?;
    let (store, repo, options, _) = fixture(root.path())?;
    let world = store
        .data_dir()
        .join("node/dev/instances/survival/data/world");
    fs::create_dir_all(&world)?;
    fs::write(world.join("level.dat"), "live")?;
    assert!(store.backup(&repo, &options).is_err());
    assert!(repo.generations()?.is_empty());
    Ok(())
}

#[test]
fn a_first_publication_during_backup_never_copies_the_live_tree() -> TestResult {
    let root = tempfile::tempdir()?;
    let (store, repo, options, key) = fixture(root.path())?;
    let world = "node/instances/survival/world";
    let control = store.data_dir().join(world).join(".atoll");
    fs::create_dir_all(&control)?;
    fs::write(control.join("generation"), "1")?;
    fs::write(store.data_dir().join(world).join("level.dat"), "live")?;
    fs::write(store.data_dir().join("before-world"), "earlier")?;
    store.backup_observed(&repo, &options, &mut |path| {
        if path == "before-world" {
            publish(&control, 1).unwrap();
        }
    })?;
    let target = root.path().join("target");
    let report = repo.restore(None, &key, &target)?;
    assert_eq!(report.worlds, 1);
    assert_eq!(
        fs::read_to_string(target.join(world).join("level.dat"))?,
        "complete"
    );
    Ok(())
}

#[test]
fn a_disposable_attempt_world_neither_blocks_nor_enters_the_backup() -> TestResult {
    let root = tempfile::tempdir()?;
    let (store, repo, options, key) = fixture(root.path())?;
    let attempt = "node/dev/instances/match/1";
    let directory = store.data_dir().join(attempt);
    fs::create_dir_all(directory.join("world/.atoll"))?;
    fs::write(directory.join("world/.atoll/generation"), "1")?;
    fs::write(directory.join("world/level.dat"), "disposable")?;
    fs::write(directory.join("launch.json"), "{}")?;
    store.backup(&repo, &options)?;
    let target = root.path().join("target");
    repo.restore(None, &key, &target)?;
    assert!(target.join(attempt).join("launch.json").is_file());
    assert!(!target.join(attempt).join("world").exists());
    Ok(())
}

#[test]
fn losing_the_pointer_after_listing_cannot_silently_drop_a_world() -> TestResult {
    let root = tempfile::tempdir()?;
    let (store, repo, options, _) = fixture(root.path())?;
    let control = store
        .data_dir()
        .join("node/instances/survival/world/.atoll");
    publish(&control, 1)?;
    fs::write(control.join("generation"), "1")?;
    fs::write(store.data_dir().join("before-world"), "earlier")?;
    let good = store.backup(&repo, &options)?;
    let attempt = store.backup_observed(&repo, &options, &mut |path| {
        if path == "before-world" {
            fs::remove_file(control.join("CURRENT")).unwrap();
        }
    });
    assert!(!control.join("CURRENT").exists());
    assert!(attempt.is_err());
    assert_eq!(repo.generations()?, [good]);
    Ok(())
}

#[test]
fn a_stale_writer_counter_cannot_reopen_an_older_generation() -> TestResult {
    let root = tempfile::tempdir()?;
    let (store, repo, options, _) = fixture(root.path())?;
    let control = store
        .data_dir()
        .join("node/instances/survival/world/.atoll");
    publish(&control, 2)?;
    for generation in [None, Some("1"), Some("damaged")] {
        if let Some(value) = generation {
            fs::write(control.join("generation"), value)?;
        }
        assert!(store.backup(&repo, &options).is_err());
        assert!(repo.generations()?.is_empty());
    }
    // The writer can advance before publishing its own first checkpoint.
    fs::write(control.join("generation"), "3")?;
    store.backup(&repo, &options)?;
    Ok(())
}

#[test]
fn a_local_installation_cannot_lose_its_identity_before_listing() -> TestResult {
    let root = tempfile::tempdir()?;
    let (store, repo, options, _) = fixture(root.path())?;
    let node = store.data_dir().join("node");
    fs::create_dir(&node)?;
    fs::write(node.join("identity.key"), [1; 32])?;
    fs::write(node.join("forwarding.secret"), [2; 64])?;
    let good = store.backup(&repo, &options)?;
    fs::remove_file(node.join("identity.key"))?;
    assert!(matches!(
        store.backup(&repo, &options),
        Err(BackupError::DamagedSource(_))
    ));
    assert_eq!(repo.generations()?, [good]);
    Ok(())
}

#[test]
fn a_listed_key_cannot_disappear_or_be_replaced_before_copying() -> TestResult {
    for replace in [false, true] {
        let root = tempfile::tempdir()?;
        let (store, repo, options, _) = fixture(root.path())?;
        let key = store.data_dir().join("webhooks.key");
        fs::write(&key, [1; 32])?;
        let good = store.backup(&repo, &options)?;
        let attempt = store.backup_observed(&repo, &options, &mut |path| {
            if path == "webhooks.key" {
                fs::rename(&key, root.path().join("old")).unwrap();
                if replace {
                    fs::write(&key, [2; 32]).unwrap();
                }
            }
        });
        assert!(root.path().join("old").exists());
        assert!(attempt.is_err());
        assert_eq!(repo.generations()?, [good]);
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_source_link_is_refused_even_when_an_ancestor_changes_after_listing() -> TestResult {
    use std::os::unix::fs::symlink;

    for before_listing in [true, false] {
        let root = tempfile::tempdir()?;
        let (store, repo, options, _) = fixture(root.path())?;
        let node = store.data_dir().join("node");
        let other = root.path().join("outside");
        fs::create_dir_all(&node)?;
        fs::create_dir_all(&other)?;
        fs::write(node.join("identity.key"), [1; 32])?;
        fs::write(other.join("identity.key"), [2; 32])?;
        if before_listing {
            symlink(
                other.join("identity.key"),
                store.data_dir().join("webhooks.key"),
            )?;
        }
        let attempt = store.backup_observed(&repo, &options, &mut |path| {
            if !before_listing && path == "node/identity.key" {
                fs::rename(&node, root.path().join("old")).unwrap();
                symlink(&other, &node).unwrap();
            }
        });
        assert!(attempt.is_err());
        assert!(repo.generations()?.is_empty());
    }
    Ok(())
}

#[test]
fn temporary_uploads_and_their_handles_stay_out_of_a_backup_before_collection() -> TestResult {
    use atoll_store::{ReadTransaction, Table, WriteTransaction};
    use serde_json::{Value, json};

    const FILES: Table<str, Value> = Table::new("uploads.files", 1);
    let root = tempfile::tempdir()?;
    let (store, repo, options, key) = fixture(root.path())?;
    let uploads = store.blobs().uploads()?;
    let erased = uploads.put(b"unreferenced transfer")?;
    let pending = uploads.put(b"shared bytes")?;
    let published = store.blobs().put(b"shared bytes")?;
    assert_eq!(pending, published);
    store.write(|tx| {
        tx.put(FILES, "erased", &json!({"done":{"blob":erased}}), Some(0))?;
        tx.put(
            FILES,
            "active",
            &json!({"parts":[{"blob":pending}]}),
            Some(0),
        )?;
        tx.delete(FILES, "erased", None)
    })?;
    // Erasure unpins the first upload immediately. The ten-minute grace
    // period still leaves its bytes on disk when the snapshot is taken.
    assert!(uploads.contains(erased));
    let generation = store.backup(&repo, &options)?;
    let target = root.path().join("restored");
    repo.restore(Some(&generation.id), &key, &target)?;
    assert!(!target.join("blobs/uploads").exists());
    let restored = Store::open(&target)?;
    assert!(restored.read(|tx| tx.scan(FILES))?.is_empty());
    assert_eq!(restored.blobs().get(published)?, b"shared bytes");
    assert!(store.read(|tx| tx.get(FILES, "active"))?.is_some());
    assert!(uploads.contains(pending));
    Ok(())
}

#[test]
fn delivered_commands_and_accepted_rounds_can_disappear_during_backup() -> TestResult {
    use atoll_store::{Table, WriteTransaction};
    use serde_json::{Value, json};

    let root = tempfile::tempdir()?;
    let (store, repo, options, key) = fixture(root.path())?;
    let instance = "node/dev/instances/arena";
    let dir = store.data_dir().join(instance);
    let spool = dir.join("1/console");
    let results = dir.join("data/results");
    fs::create_dir_all(&spool)?;
    fs::create_dir_all(&results)?;
    fs::create_dir_all(dir.join("data/clicks"))?;
    fs::write(spool.join("1.cmd"), "list")?;
    fs::write(spool.join("2.cmd"), "list")?;
    fs::write(dir.join("data/clicks/1.json"), "{}")?;
    fs::write(dir.join("1/arena.json"), "{}")?;
    fs::write(dir.join("1/arena-map.json"), "[]")?;
    fs::write(dir.join("data/arena-map.json"), "keep")?;
    let result = |key: &str| results.join(format!("{}.json", blake3::hash(key.as_bytes())));
    let accepted = "arena/1/ring/build/1/1";
    let pending = "arena/1/ring/build/1/2";
    for key in [accepted, pending] {
        fs::write(result(key), serde_json::to_vec(&json!({"key": key}))?)?;
    }
    const ROUNDS: Table<str, Value> = Table::new("control.game_results", 1);
    let record = json!({"instance_id":"arena", "record":{"key":accepted}});
    store.write(|tx| {
        tx.put(ROUNDS, accepted, &record, None)?;
        Ok(())
    })?;
    fs::write(store.data_dir().join("before-node"), "first")?;
    store.backup_observed(&repo, &options, &mut |path| {
        if path == "before-node" {
            fs::remove_file(spool.join("1.cmd")).unwrap();
            fs::remove_file(result(accepted)).unwrap();
        }
    })?;
    let target = root.path().join("restored");
    repo.restore(None, &key, &target)?;
    let restored = target.join(instance);
    assert_eq!(
        fs::read_to_string(restored.join("data/arena-map.json"))?,
        "keep"
    );
    for skipped in [
        "1/console",
        "1/arena.json",
        "1/arena-map.json",
        "data/clicks",
    ] {
        assert!(!restored.join(skipped).exists());
    }
    assert!(
        restored
            .join("data/results")
            .join(result(pending).file_name().unwrap())
            .exists()
    );
    let recovered = Store::open(target)?;
    use atoll_store::ReadTransaction;
    assert_eq!(
        recovered
            .read(|tx| tx.get(ROUNDS, accepted))?
            .unwrap()
            .value,
        record
    );

    // Control accepting the other result after the snapshot is too late.
    let attempt = store.backup_observed(&repo, &options, &mut |path| {
        if path == "before-node" {
            store
                .write(|tx| {
                    tx.put(
                        ROUNDS,
                        pending,
                        &json!({"instance_id":"arena", "record":{"key":pending}}),
                        None,
                    )?;
                    Ok(())
                })
                .unwrap();
            fs::remove_file(result(pending)).unwrap();
        }
    });
    assert!(attempt.is_err());
    assert_eq!(repo.generations()?.len(), 1);
    Ok(())
}

#[test]
fn asset_and_render_roots_require_their_payloads() -> TestResult {
    use atoll_store::{Table, WriteTransaction};
    use serde_json::{Value, json};
    const ASSETS: Table<str, Value> = Table::new("assets.entries", 1);
    const PREVIEWS: Table<(), Value> = Table::new("ops.map_render_roots", 1);
    let root = tempfile::tempdir()?;
    let (store, repo, options, _) = fixture(root.path())?;
    let asset = store.blobs().put(b"schematic")?;
    let texture = store.blobs().put(b"embedded")?;
    let tile = store.blobs().put(b"tile")?;
    let thumb = store.blobs().put(b"thumbnail")?;
    let iso = store.blobs().put(b"isometric")?;
    let report = store.blobs().put(&serde_json::to_vec(&json!({
        "thumbnail":thumb, "isometric":iso, "tiles":[{"blob":tile}]
    }))?)?;
    store.write(|tx| {
        tx.put(
            ASSETS,
            "asset",
            &json!({"hash":asset, "textures":[{"hash":texture}]}),
            None,
        )?;
        tx.put(PREVIEWS, &(), &json!([report]), None)?;
        Ok(())
    })?;
    let generation = store.backup(&repo, &options)?;
    for id in [asset, texture, report, tile, thumb, iso] {
        let hash = id.to_string();
        let path = store
            .data_dir()
            .join("blobs")
            .join(&hash[..2])
            .join(&hash[2..]);
        let aside = root.path().join("missing");
        fs::rename(&path, &aside)?;
        assert!(store.backup(&repo, &options).is_err(), "omitted {hash}");
        fs::rename(&aside, &path)?;
    }
    assert_eq!(repo.generations()?, [generation]);
    Ok(())
}
