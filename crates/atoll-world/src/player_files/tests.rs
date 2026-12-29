use super::*;
use flate2::{Compression, write::GzEncoder};
use std::time::Duration;

const ONE: &str = "00000000-0000-0000-0000-000000000001";
const TWO: &str = "00000000-0000-0000-0000-000000000002";

fn selector() -> Selector {
    Selector::new(NetworkId::generate(), ONE.parse().unwrap())
}

fn furniture_file(root: &Path) -> Result<()> {
    replace_json(
        &root.join(FURNITURE),
        &json!({
            "format":"atoll:furniture-world/v1",
            "pieces":[
                {"owner":ONE,"cell":[4,5,6],"stage":{"kind":"ready"}},
                {"owner":TWO,"cell":[7,8,9],"stage":{"kind":"removing","player":ONE}},
                {"owner":ONE,"cell":[0,1,2],"stage":{"kind":"removing","player":TWO}},
                {"owner":TWO,"cell":[1,2,3],"stage":{"kind":"ready"}}
            ],
            "freed":[[1,2,3]]
        }),
    )
}

#[test]
fn live_writer_defers_erasure_and_the_last_save_loses_only_the_owner() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let instance = dir.path();
    let root = instance.join("world");
    fs::create_dir(&root)?;
    let lease = File::create(instance.join(".atoll.lock"))?;
    lease.lock()?;
    let who = selector();
    let now = Timestamp::now();
    furniture_file(&root)?;
    let (found, rows) = inspect(instance, who, now, true)?;
    assert!(found);
    assert_eq!(rows.len(), 3);
    assert!(!json!(rows).to_string().contains(TWO));
    assert!(!clean(instance, &[who], now)?);
    drop(lease);
    #[cfg(unix)]
    {
        let writer = File::open(&root)?;
        writer.lock()?;
        assert!(!clean(instance, &[who], now)?);
    }
    let file = root.join(FURNITURE);
    assert!(fs::read_to_string(&file)?.contains(ONE));
    assert!(clean(instance, &[who], now)?);
    let saved = json_file(&file)?;
    assert_eq!(saved["pieces"][0]["owner"], NOBODY);
    assert_eq!(saved["pieces"][1]["owner"], TWO);
    assert_eq!(saved["pieces"][1]["stage"], json!({"kind":"ready"}));
    assert_eq!(saved["pieces"][2]["stage"]["player"], TWO);
    assert_eq!(saved["pieces"][3]["owner"], TWO);
    assert_eq!(saved["freed"], json!([[1, 2, 3]]));
    assert!(!saved.to_string().contains(ONE));
    assert!(clean(instance, &[who], now)?);
    assert_eq!(json_file(&file)?, saved);
    Ok(())
}

#[test]
fn archive_projects_numeric_progress_and_omits_temporary_files_and_other_players() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let instance = temp.path();
    let root = instance.join("world/players");
    for folder in ["data", "stats", "advancements"] {
        fs::create_dir_all(root.join(folder))?;
    }
    let save = root.join(format!("data/{ONE}.dat"));
    let mut encoder = GzEncoder::new(File::create(&save)?, Compression::fast());
    // Named compound with a score, the engine's numeric statistic keys,
    // malformed extensions and unrelated free text.
    encoder.write_all(b"\x0a\0\0\x03\0\x05Score\0\0\0\x09\x08\0\x04Book\0\x06secret")?;
    encoder.write_all(b"\x0a\0\x0aStatistics\x03\0\x048:23\0\0\0\x20")?;
    encoder.write_all(b"\x03\0\x07private\0\0\0\x03\x03\0\x039:1\0\0\0\x04\0\0")?;
    encoder.finish()?;
    fs::write(save.with_extension("dat.new"), b"secret")?;
    fs::write(root.join(format!("data/{TWO}.dat")), b"other")?;
    replace_json(
        &root.join(format!("stats/{ONE}.json")),
        &json!({
            "stats":{
                "minecraft:custom":{
                    "minecraft:jump":32,"player":TWO,
                    (format!("minecraft:{TWO}")):99,
                    "minecraft:192.0.2.1":11,
                    "minecraft:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa":99
                },
                "minecraft:private":{"minecraft:jump":20}
            }
        }),
    )?;
    replace_json(
        &root.join(format!("advancements/{ONE}.json")),
        &json!({
            "minecraft:story/mine_stone":{"done":true, "criteria":{"private":TWO}},
            (format!("minecraft:adventure/{TWO}")):{"done":true},
            "minecraft:private/other":{"done":true},
            "comment":TWO
        }),
    )?;
    let who = selector();
    let now = Timestamp::now();
    let (found, rows) = inspect(instance, who, now, true)?;
    assert!(found);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["save"]["score"], 9);
    assert_eq!(
        rows[0]["save"]["statistics"],
        json!([{"category":8,"statistic":23,"value":32}])
    );
    assert_eq!(
        rows[1]["statistics"],
        json!({"minecraft:custom":{"minecraft:jump":32}})
    );
    assert_eq!(
        rows[2]["advancements"]["minecraft:story/mine_stone"]["criteria"],
        1
    );
    let text = json!(rows).to_string();
    for marker in ["secret", TWO, "other", "private"] {
        assert!(!text.contains(marker));
    }
    assert!(clean(instance, &[who], now)?);
    assert!(!inspect(instance, who, now, false)?.0);
    assert!(!save.exists() && !save.with_extension("dat.new").exists());
    assert!(root.join(format!("data/{TWO}.dat")).exists());
    Ok(())
}

#[test]
fn cache_cutoff_is_exclusive_and_erasure_revokes_operator_and_allowlist_entries() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let instance = temp.path();
    let data = instance.join("data");
    fs::create_dir(&data)?;
    let who = selector();
    let now = Timestamp::now();
    let later = now.checked_add(Duration::from_secs(60)).unwrap();
    let cache = data.join("usercache.json");
    replace_json(
        &cache,
        &json!([{"uuid":ONE,"expiresOn":now},{"uuid":TWO,"expiresOn":later}]),
    )?;
    for name in ["ops.json", "whitelist.json"] {
        replace_json(&data.join(name), &json!([{"uuid":ONE},{"uuid":TWO}]))?;
    }
    assert_eq!(inspect(instance, who, now, true)?.1.len(), 2);
    assert!(clean(instance, &[], now)?);
    assert_eq!(json_file(&cache)?, json!([{"uuid":TWO, "expiresOn":later}]));
    replace_json(
        &cache,
        &json!([{"uuid":ONE,"expiresOn":now},{"uuid":TWO,"expiresOn":now}]),
    )?;
    assert!(erase_only(instance, &[who])?);
    assert_eq!(json_file(&cache)?, json!([{"uuid":TWO, "expiresOn":now}]));
    assert!(clean(instance, &[who], later)?);
    assert_eq!(json_file(&cache)?, json!([]));
    for name in ["ops.json", "whitelist.json"] {
        assert_eq!(json_file(&data.join(name))?, json!([{"uuid":TWO}]));
    }
    Ok(())
}

#[test]
fn immutable_checkpoints_are_readdressed_and_retries_preserve_the_new_receipt() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let instance = temp.path();
    let root = instance.join("world");
    let control = root.join(".atoll");
    let saved = control.join("checkpoints");
    fs::create_dir_all(&saved)?;
    let snapshot = tempfile::tempdir_in(&saved)?;
    furniture_file(snapshot.path())?;
    fs::write(snapshot.path().join("level.dat"), b"terrain")?;
    let id = tree::digest(snapshot.path())?;
    fs::rename(snapshot.path(), saved.join(&id))?;
    let current = control.join("CURRENT");
    fs::write(&current, format!("generation = 4\ndigest = \"{id}\"\n"))?;
    let who = selector();
    let now = Timestamp::now();
    assert!(inspect(instance, who, now, false)?.0);
    assert!(inspect(instance, who, now, true)?.1.is_empty());
    assert!(clean(instance, &[who], now)?);
    let next = fs::read_to_string(&current)?;
    assert!(!saved.join(id).exists());
    let receipt: toml::Value = toml::from_str(&next).unwrap();
    let digest = receipt["digest"].as_str().unwrap();
    let copy = saved.join(digest);
    assert_eq!(tree::digest(&copy)?, digest);
    assert_eq!(fs::read(copy.join("level.dat"))?, b"terrain");
    assert!(!fs::read_to_string(copy.join(FURNITURE))?.contains(ONE));
    assert!(clean(instance, &[who], now)?);
    assert_eq!(fs::read_to_string(current)?, next);
    Ok(())
}

#[test]
fn unfinished_entity_copies_wait_for_drain_and_never_replace_a_complete_save() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let instance = temp.path();
    let root = instance.join("world");
    let control = root.join(".atoll");
    let snapshots = control.join("checkpoints");
    fs::create_dir_all(&control)?;
    let generation = control.join("generation");
    fs::write(&generation, "4")?;
    fs::write(root.join("level.dat"), b"converted")?;
    let unrelated = control.join(".tmpAbc123");
    fs::create_dir(&unrelated)?;
    fs::write(unrelated.join("notes"), b"keep")?;
    let other = control.join(".tmp-manual");
    fs::create_dir_all(other.join("entities"))?;
    let who = selector();
    let now = Timestamp::now();

    // Both kinds of staging can be interrupted before even the first
    // checkpoint exists. There may be no level.dat in the copy yet.
    for scratch in [control.join(".tmpAbc345"), instance.join(".tmpXyz123")] {
        let channel = scratch.join("dimensions/minecraft/overworld/entities");
        fs::create_dir_all(&channel)?;
        fs::write(channel.join("r.0.0.pump"), b"PUMP")?;
        assert!(inspect(instance, who, now, false)?.0);
        assert!(inspect(instance, who, now, true)?.1.is_empty());
        let lease = File::create(instance.join(".atoll.lock"))?;
        lease.lock()?;
        assert!(!clean(instance, &[who], now)?);
        assert!(scratch.exists());
        drop(lease);
        assert!(clean(instance, &[who], now)?);
        assert!(!scratch.exists());
        assert!(!inspect(instance, who, now, false)?.0);
    }

    fs::create_dir(&snapshots)?;
    let snapshot = tempfile::tempdir_in(&snapshots)?;
    fs::write(snapshot.path().join("level.dat"), b"saved")?;
    let digest = tree::digest(snapshot.path())?;
    let published = snapshots.join(&digest);
    fs::rename(snapshot.path(), &published)?;
    let receipt = format!("generation = 4\ndigest = \"{digest}\"\n");
    fs::write(control.join("CURRENT"), &receipt)?;
    for staging in [
        snapshots.join(".tmpAbc345"),
        snapshots.join(format!(".tmp-retired-{}", BlobId::digest(b"old"))),
    ] {
        let channel = staging.join("entities");
        fs::create_dir_all(&channel)?;
        fs::write(channel.join("r.0.0.pump"), b"PUMP")?;
        assert!(inspect(instance, who, now, false)?.0);
        assert!(inspect(instance, who, now, true)?.1.is_empty());
        assert!(clean(instance, &[who], now)?);
        assert!(!staging.exists());
        assert!(!inspect(instance, who, now, false)?.0);
    }
    assert!(clean(instance, &[who], now)?);
    assert_eq!(fs::read_to_string(control.join("CURRENT"))?, receipt);
    assert_eq!(tree::digest(&published)?, digest);
    assert_eq!(fs::read(generation)?, b"4");
    assert_eq!(fs::read(root.join("level.dat"))?, b"converted");
    assert_eq!(fs::read(unrelated.join("notes"))?, b"keep");
    assert!(other.join("entities").exists());
    Ok(())
}

#[test]
fn unknown_checkpoint_directories_are_never_discarded_as_staging() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let unknown = temp
        .path()
        .join("world/.atoll/checkpoints/.tmp-retired-invalid");
    fs::create_dir_all(&unknown)?;
    let file = unknown.join("level.dat");
    fs::write(&file, b"keep")?;
    assert!(clean(temp.path(), &[selector()], Timestamp::now()).is_err());
    assert_eq!(fs::read(file)?, b"keep");
    Ok(())
}

#[cfg(unix)]
#[test]
fn linked_staging_never_authorizes_cleanup_of_another_save() -> Result<()> {
    let outside = tempfile::tempdir()?;
    let file = outside.path().join("level.dat");
    fs::write(&file, b"other")?;
    let who = selector();
    let now = Timestamp::now();
    for parent in ["world/.atoll", "world/.atoll/checkpoints"] {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join(parent);
        fs::create_dir_all(&folder)?;
        let link = folder.join(".tmpAbc345");
        std::os::unix::fs::symlink(outside.path(), &link)?;
        assert!(inspect(temp.path(), who, now, false).is_err());
        assert!(clean(temp.path(), &[who], now).is_err());
        assert!(link.is_symlink());
        assert_eq!(fs::read(&file)?, b"other");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn linked_player_directory_is_never_read_or_erased() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let world = dir.path().join("world");
    fs::create_dir(&world)?;
    let outside = tempfile::tempdir()?;
    fs::create_dir(outside.path().join("data"))?;
    let save = outside.path().join(format!("data/{ONE}.dat"));
    fs::write(&save, b"other")?;
    std::os::unix::fs::symlink(outside.path(), world.join("players"))?;
    let who = selector();
    let now = Timestamp::now();
    assert!(inspect(dir.path(), who, now, false).is_err());
    assert!(clean(dir.path(), &[who], now).is_err());
    assert!(save.exists());
    Ok(())
}

#[test]
fn active_restrictions_keep_only_enforcement_and_expired_entries_leave_both_lists() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let instance = dir.path();
    let data = instance.join("data");
    fs::create_dir(&data)?;
    let network = NetworkId::generate();
    let who = Selector::new(network, ONE.parse().unwrap());
    let now = "2026-01-02T00:00:00Z".parse::<Timestamp>().unwrap();
    let end = now.checked_add(Duration::from_secs(60)).unwrap();
    let bans = data.join("banned-players.json");
    let addresses = data.join("banned-ips.json");
    replace_json(
        &bans,
        &json!([
            {"uuid":ONE,"name":"private","reason":"private","source":TWO,
             "expires":"2026-01-02 01:01:00+01:00"},
            {"uuid":TWO,"name":"retained","expires":"forever"},
            {"uuid":ONE,"name":"expired","expires":"2026-01-02 00:00:00+00:00"}
        ]),
    )?;
    replace_json(
        &addresses,
        &json!([
            {"expires":"2026-01-02 00:00:00+00:00"},
            {"expires":"forever"}
        ]),
    )?;
    assert_eq!(expired_lists(instance, now)?, 2);
    let (found, rows) = inspect(instance, who, now, true)?;
    assert!(found);
    assert_eq!(rows, vec![json!({"membership":"restricted"})]);
    assert!(clean(instance, &[who], now)?);
    let entries = json_file(&bans)?;
    assert_eq!(entries[0]["uuid"], ONE);
    assert_eq!(entries[0]["source"], "");
    assert_eq!(entries[1]["name"], "retained");
    assert!(!entries.to_string().contains("private"));
    assert_eq!(json_file(&addresses)?, json!([{"expires":"forever"}]));
    let active = held_bans(instance, network, now)?;
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].1, Some(end));
    assert!(clean(instance, &[], end)?);
    assert_eq!(
        json_file(&bans)?,
        json!([{"uuid":TWO,"name":"retained","expires":"forever"}])
    );
    assert!(held_bans(instance, network, end)?.is_empty());
    Ok(())
}

#[test]
fn live_reports_stay_private_and_disappear_after_drain_even_if_the_world_is_gone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let instance = dir.path();
    let who = selector();
    let now = Timestamp::now();
    for index in [0, 7, 99] {
        let path = instance.join(format!("furniture-v1-{index}.json"));
        replace_json(&path, &json!({"pieces":[{"owner":ONE},{"owner":TWO}]}))?;
    }
    assert!(has_live_reports(instance)?);
    assert!(inspect(instance, who, now, false)?.0);
    // Expired pages alone are no source of exportable ownership.
    assert!(inspect(instance, who, now, true)?.1.is_empty());
    let writer = File::create(instance.join(".atoll.lock"))?;
    writer.lock()?;
    assert!(!clean(instance, &[who], now)?);
    assert!(has_live_reports(instance)?);
    drop(writer);
    assert!(clean(instance, &[who], now)?);
    assert!(!has_live_reports(instance)?);
    assert!(!inspect(instance, who, now, false)?.0);
    Ok(())
}

#[test]
fn abandoned_disposable_saves_and_private_staging_wait_for_the_writer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let instance = dir.path();
    let scratch = instance.join(".tmpAbc345");
    let world = instance.join("world");
    fs::create_dir(&scratch)?;
    fs::create_dir(&world)?;
    furniture_file(&scratch)?;
    let temp = world.join(".tmpZyx123");
    fs::write(&temp, ONE)?;
    let unrelated = world.join(".tmp-not-an-engine-file");
    fs::write(&unrelated, b"keep")?;
    let who = selector();
    let now = Timestamp::now();
    assert!(inspect(instance, who, now, false)?.0);
    assert!(inspect(instance, who, now, true)?.1.is_empty());
    let writer = File::create(instance.join(".atoll.lock"))?;
    writer.lock()?;
    assert!(!clean(instance, &[who], now)?);
    assert!(scratch.exists() && temp.exists());
    drop(writer);
    assert!(clean(instance, &[who], now)?);
    assert!(!scratch.exists() && !temp.exists());
    assert!(unrelated.exists());
    Ok(())
}

fn mentions(dir: &Path, text: &str) -> Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let found = entry.file_name().to_string_lossy().contains(text)
            || if entry.file_type()?.is_dir() {
                mentions(&entry.path(), text)?
            } else {
                String::from_utf8_lossy(&fs::read(entry.path())?).contains(text)
            };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

#[test]
fn failed_cleanup_preserves_a_verified_rollback_copy_for_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let instance = dir.path();
    let saves = instance.join(KEPT);
    let copy = saves.join("new");
    fs::create_dir_all(&copy)?;
    furniture_file(&copy)?;
    let id = tree::saved_digest(&copy)?;
    let saved = saves.join(format!("7-{id}"));
    fs::rename(copy, &saved)?;

    let index = instance.join("rollout-checkpoint.json");
    fs::write(&index, [])?;
    let who = selector();
    assert!(erase_only(instance, &[who]).is_err());
    assert_eq!(tree::saved_digest(&saved)?, id);
    fs::remove_file(index)?;
    assert!(erase_only(instance, &[who])?);
    let cleaned = cleaned_digest(instance, id.parse().unwrap())?.unwrap();
    assert!(!saved.exists());
    assert!(!mentions(&saves.join(format!("7-{cleaned}")), ONE)?);
    Ok(())
}

#[test]
fn the_copy_kept_by_an_upgrade_is_cleaned_and_found_under_its_old_digest() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let instance = temp.path();
    let saves = instance.join(KEPT);
    let copy = saves.join("new");
    fs::create_dir_all(copy.join("players/data"))?;
    fs::write(copy.join(format!("players/data/{ONE}.dat")), b"items")?;
    fs::write(copy.join("level.dat"), b"terrain")?;
    furniture_file(&copy)?;
    let first = tree::saved_digest(&copy)?;
    let old = saves.join(format!("7-{first}"));
    fs::rename(copy, &old)?;
    let staging = instance.join(format!("{KEPT_STAGING}0123456789abcdef"));
    fs::create_dir(&staging)?;
    fs::write(staging.join("partial"), ONE)?;
    let network = NetworkId::generate();
    let who = Selector::new(network, ONE.parse().unwrap());
    let now = Timestamp::now();
    assert!(has_kept(instance)?);
    assert!(inspect(instance, who, now, false)?.0);
    // The archive holds the live world only.
    assert!(inspect(instance, who, now, true)?.1.is_empty());
    assert!(clean(instance, &[], now)?);
    assert!(old.exists() && staging.exists());

    let digest = |name: &str| -> Result<Option<String>> {
        Ok(cleaned_digest(instance, name.parse().unwrap())?.map(|id| id.to_string()))
    };
    let writer = File::create(instance.join(".atoll.lock"))?;
    writer.lock()?;
    assert!(!clean(instance, &[who], now)?);
    assert!(old.exists());
    drop(writer);
    assert!(clean(instance, &[who], now)?);
    assert!(!mentions(instance, ONE)?);
    assert!(!inspect(instance, who, now, false)?.0);
    let second = digest(&first)?.unwrap();
    let cleaned = saves.join(format!("7-{second}"));
    assert_eq!(tree::saved_digest(&cleaned)?, second);
    assert_eq!(fs::read(cleaned.join("level.dat"))?, b"terrain");

    // The process stopped after it recorded the new name, but before the
    // copy with that name was complete.
    let other = Selector::new(network, TWO.parse().unwrap());
    kept::rename(
        instance,
        second.parse().unwrap(),
        BlobId::digest(b"planned"),
    )?;
    // A different checkpoint is cleaned before we retry the retained copy.
    // The rollout must still be able to follow its first name to the second.
    kept::rename(instance, BlobId::digest(b"other"), BlobId::digest(b"new"))?;
    assert_eq!(digest(&first)?.as_ref(), Some(&second));
    fs::create_dir(saves.join(".tmpAbc345"))?;
    assert!(clean(instance, &[other], now)?);
    assert!(!mentions(instance, TWO)?);
    // The rollout still asks for the digest it recorded.
    let third = digest(&first)?.unwrap();
    assert_eq!(digest(&second)?.as_ref(), Some(&third));
    let cleaned = saves.join(format!("7-{third}"));
    assert_eq!(tree::saved_digest(&cleaned)?, third);
    assert_eq!(fs::read_dir(&saves)?.count(), 1);

    // Nobody can restore a damaged copy. It must not hold up an erasure.
    fs::write(cleaned.join("level.dat"), b"damaged")?;
    assert!(clean(instance, &[who], now)?);
    assert_eq!(fs::read_dir(&saves)?.count(), 0);
    Ok(())
}
