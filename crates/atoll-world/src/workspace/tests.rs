//! Synthetic step 22 saves. No engine linkage or user data.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Barrier,
    thread,
};

use atoll_store::{
    BlobId, Storage, Store,
    edits::{self, EditKind, EditRow, EditState},
};
use atoll_types::{OperationId, Timestamp};
use xxhash_rust::xxh64::xxh64;

use crate::{
    Generator, MapRecord, MapStore, MetadataEdit, Prepared, Workspace, WorldError,
    chunk::{Chunk, ChunkKind},
    tree,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const LEVEL: &[u8] = b"\x0a\0\0\x0a\0\x04Data\x03\0\x0bDataVersion\0\0\x14\x15\0\0";
const REGION: &str = "region/r.0.0.mca";
const POI: &str = "poi/r.0.0.mca";
const OTHER: &str = "region/r.1.0.mca";
const SCOPE: &str = "local";

fn create(maps: &MapStore, proof: &Prepared) -> Result<MapRecord> {
    Ok(maps
        .store
        .write(|tx| Ok(maps.create(tx, SCOPE, "Test", None, proof)?))?)
}

fn region(chunks: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 8192];
    for (i, value) in chunks.iter().enumerate() {
        bytes[4 * i..4 * i + 4].copy_from_slice(&[0, 0, (i + 2) as u8, 1]);
        let mut nbt = b"\x0a\0\0\x08\0\x06Status\0\x0fminecraft:empty\x01\0\x01v".to_vec();
        nbt.extend([*value, 0]);
        bytes.extend((nbt.len() as u32 + 1).to_be_bytes());
        bytes.push(3);
        bytes.extend(nbt);
        bytes.resize((i + 3) * 4096, 0);
    }
    bytes
}

fn write_save(root: &Path, workspace: &Workspace, input: &Path) -> Result<BlobId> {
    let control = root.join(".atoll");
    let digest = tree::digest(input)?;
    fs::create_dir_all(control.join("checkpoints"))?;
    fs::rename(input, control.join("checkpoints").join(&digest))?;
    let generation = workspace.generation();
    fs::write(control.join("generation"), generation.to_string())?;
    fs::write(
        control.join("CURRENT"),
        format!("generation = {generation}\ndigest = \"{digest}\"\n"),
    )?;
    Ok(digest.parse()?)
}

fn save_dir(root: &Path, digest: BlobId) -> PathBuf {
    root.join(".atoll/checkpoints").join(digest.to_string())
}

#[test]
fn overlay_replaces_regions_and_reuses_slots_and_unmodified_indexes() -> Result {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let maps = MapStore::new(Store::open(root.join("catalog"))?);
    let source = root.join("source");
    fs::create_dir_all(source.join("region"))?;
    fs::create_dir_all(source.join("poi"))?;
    fs::write(source.join("level.dat"), LEVEL)?;
    fs::write(source.join(REGION), region(&[1, 2]))?;
    fs::write(source.join(OTHER), region(&[3]))?;
    fs::write(source.join(POI), region(&[4]))?;
    let first = maps.stage_directory(&source)?;
    let map = create(&maps, &first)?;
    let workspace = maps.open_workspace(SCOPE, map.id, "main")?;
    let before = maps.manifest(workspace.base())?;
    let base = root.join("base");
    maps.export(first.id(), &base)?;
    let input = root.join("staging");
    fs::create_dir_all(input.join("region"))?;
    fs::create_dir_all(input.join("poi"))?;
    fs::write(input.join(".atoll-base"), tree::digest(&base)?)?;
    fs::write(input.join("level.dat"), LEVEL)?;
    fs::write(input.join(REGION), region(&[1, 9]))?;
    fs::write(input.join(POI), [])?;
    let overlay = root.join("overlay");
    let digest = write_save(&overlay, &workspace, &input)?;
    let new = maps.checkpoint(&workspace, first.id(), &overlay, digest)?;
    let after = maps.manifest(new)?;
    assert_eq!(after.parents, [first.id()]);
    assert_eq!(before.metadata, after.metadata);
    assert_eq!(before.regions[OTHER], after.regions[OTHER]);
    assert!(before.regions.contains_key(POI) && !after.regions.contains_key(POI));
    let old_slots = maps.index(before.regions[REGION])?.slots;
    let new_slots = maps.index(after.regions[REGION])?.slots;
    assert_eq!(old_slots[&0], new_slots[&0]);
    assert_ne!(old_slots[&1], new_slots[&1]);
    assert_eq!(maps.get(SCOPE, map.id)?.revision("main")?, new);
    assert!(matches!(
        maps.checkpoint(&workspace, first.id(), &overlay, digest),
        Err(WorldError::Conflict)
    ));

    // Changing even a non-region file in the frozen tree invalidates the receipt.
    fs::write(save_dir(&overlay, digest).join("level.dat"), b"broken")?;
    assert!(matches!(
        maps.checkpoint(&workspace, new, &overlay, digest),
        Err(WorldError::Invalid { .. })
    ));
    assert_eq!(maps.get(SCOPE, map.id)?.revision("main")?, new);
    Ok(())
}

#[test]
fn writer_and_metadata_races_have_one_winner_and_stale_owner_is_fenced() -> Result {
    let temp = tempfile::tempdir()?;
    let maps = MapStore::new(Store::open(temp.path())?);
    let first = maps.stage_new(Generator::Flat)?;
    let map = create(&maps, &first)?;
    let barrier = Barrier::new(2);
    let claim = || {
        barrier.wait();
        maps.open_workspace(SCOPE, map.id, "main")
    };
    let (a, b) = thread::scope(|s| {
        let handle = s.spawn(claim);
        (claim(), handle.join().unwrap())
    });
    let owner = match (a, b) {
        (Ok(owner), Err(WorldError::Conflict)) | (Err(WorldError::Conflict), Ok(owner)) => owner,
        _ => return Err("writer race was not exclusive".into()),
    };
    maps.close_workspace(&owner)?;
    let next = maps.open_workspace(SCOPE, map.id, "main")?;
    assert!(next.generation() > owner.generation());
    assert!(matches!(
        maps.close_workspace(&owner),
        Err(WorldError::Conflict)
    ));
    // The race for the metadata starts when no session holds the branch.
    assert!(matches!(
        maps.update_metadata(
            SCOPE,
            map.id,
            "main",
            first.id(),
            &maps.metadata(first.id())?
        ),
        Err(WorldError::InUse { .. })
    ));
    maps.close_workspace(&next)?;
    let change = |max| {
        let mut metadata = maps.metadata(first.id())?;
        metadata.players.max = max;
        barrier.wait();
        maps.update_metadata(SCOPE, map.id, "main", first.id(), &metadata)
    };
    let (a, b) = thread::scope(|s| {
        let handle = s.spawn(|| change(2));
        (change(3), handle.join().unwrap())
    });
    assert!(matches!(
        (a, b),
        (Ok(winner), Err(WorldError::StaleRevision { expected, current }))
            | (Err(WorldError::StaleRevision { expected, current }), Ok(winner))
            if expected == first.id() && current == winner
    ));
    assert_eq!(maps.metadata(first.id())?.players.max, 1);
    Ok(())
}

fn native(payload: &[u8]) -> Result<Vec<u8>> {
    let mut frame = (payload.len() as u32).to_be_bytes().to_vec();
    frame.extend(xxh64(payload, 0).to_be_bytes());
    frame.extend(zrip::compress(payload, 1)?);
    let mut bytes = vec![0; 256 * 33];
    bytes[..8].copy_from_slice(b"PUMP\0\0\0\x01");
    bytes[256..260].copy_from_slice(&33u32.to_be_bytes());
    bytes[260..264].copy_from_slice(&(frame.len() as u32).to_be_bytes());
    bytes.extend(frame);
    bytes.resize(256 * 34, 0);
    Ok(bytes)
}

#[test]
fn native_frames_are_preserved_only_from_verified_saves() -> Result {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let maps = MapStore::new(Store::open(root.join("db"))?);
    let first = maps.stage_new(Generator::Void)?;
    let map = create(&maps, &first)?;
    let workspace = maps.open_workspace(SCOPE, map.id, "main")?;
    let input = root.join("input");
    let region = "dimensions/minecraft/overworld/region/r.0.0.pump";
    fs::create_dir_all(input.join("dimensions/minecraft/overworld/region"))?;
    fs::write(input.join("level.dat"), LEVEL)?;
    let mut payload = b"PCHK\x04\0\0\x14\x15".to_vec();
    payload.resize(64, 0);
    let bytes = native(&payload)?;
    fs::write(input.join(region), &bytes)?;
    assert!(maps.stage_directory(&input).is_err());
    let writable = root.join("writable");
    let digest = write_save(&writable, &workspace, &input)?;
    // An edit of this session belongs to the history from now on.
    let branch = (SCOPE.to_owned(), map.id.to_string(), "main".to_owned());
    let number = maps.store.write(|tx| {
        let row = EditRow {
            id: OperationId::generate(),
            actor: "builder".into(),
            at: Timestamp::now(),
            generation: workspace.generation(),
            published: false,
            switched: None,
            kind: EditKind::Edit,
            state: EditState::Done,
            plan: serde_json::Value::Null,
            total: 0,
            batches: Vec::new(),
            skipped: None,
            bytes: 0,
        };
        edits::start(tx, &branch, first.id(), &row)
    })?;
    let id = maps.checkpoint_writable(&workspace, first.id(), &writable, digest, None)?;
    let row = maps.store.read(|tx| edits::get(tx, &branch, number))?;
    assert!(row.ok_or("the edit is gone")?.published);
    assert!(matches!(
        maps.chunk(id, "minecraft:overworld", ChunkKind::Terrain, 0, 0)?,
        Chunk::Unsupported(_)
    ));
    maps.export(id, &root.join("release"))?;
    assert_eq!(fs::read(root.join("release").join(region))?, bytes);
    let mut metadata = maps.metadata(id)?;
    metadata.spawns.insert(
        "start".into(),
        crate::Spawn {
            position: crate::Position {
                dimension: "minecraft:overworld".into(),
                xyz: [3.5, 64.0, 3.5],
            },
            yaw: 0.0,
            pitch: 0.0,
            purpose: "player".into(),
            team: None,
        },
    );
    metadata.regions.insert(
        "spawn".into(),
        crate::ProtectedRegion {
            dimension: "minecraft:overworld".into(),
            shape: crate::RegionShape::Cuboid {
                bounds: crate::MapBounds {
                    min: [0, 60, 0],
                    max: [8, 70, 8],
                },
            },
            priority: 1,
            rules: Default::default(),
        },
    );
    let pinned = maps.stage_metadata(id, &metadata)?.id();
    let objects = maps.arena_tree(pinned)?;
    assert!(!objects.contains_key(&id), "no editor history");
    let mut objects: Vec<_> = objects.into_values().collect();
    let restored = root.join("restored");
    let (starts, verified) = MapStore::restore_arena_metadata(pinned, objects.clone(), &restored)?;
    assert_eq!(starts, [[3, 64, 3]]);
    assert_eq!(verified.regions, metadata.regions);
    assert_eq!(fs::read(restored.join(region))?, bytes);
    let bad = root.join("invalid");
    assert!(MapStore::restore_arena(id, objects.clone(), &bad).is_err());
    objects[0].push(42);
    assert!(MapStore::restore_arena(pinned, objects, &bad).is_err());
    assert!(!bad.exists());
    let entities = "dimensions/minecraft/overworld/entities";
    fs::create_dir_all(input.join(entities))?;
    fs::write(input.join("level.dat"), LEVEL)?;
    fs::write(
        input.join(entities).join("r.0.0.pump"),
        native(&[10, 0, 0, 0])?,
    )?;
    let digest = write_save(&writable, &workspace, &input)?;
    assert!(matches!(
        maps.checkpoint_writable(&workspace, id, &writable, digest, None),
        Err(WorldError::Nbt { .. })
    ));
    assert_eq!(maps.get(SCOPE, map.id)?.revision("main")?, id);
    fs::write(writable.join(".atoll/generation"), "99")?;
    assert!(matches!(
        maps.checkpoint_writable(&workspace, id, &writable, digest, None),
        Err(WorldError::Conflict)
    ));
    Ok(())
}

#[test]
fn an_empty_location_table_cannot_replace_saved_terrain() -> Result {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let maps = MapStore::new(Store::open(root.join("db"))?);
    let (first, _) = crate::validation::arena(&maps);
    let map = create(&maps, &first)?;
    let workspace = maps.open_workspace(SCOPE, map.id, "main")?;
    let input = root.join("input");
    maps.export(first.id(), &input)?;
    fs::write(input.join(REGION), region(&[]))?;
    let world = root.join("world");
    let digest = write_save(&world, &workspace, &input)?;
    assert!(matches!(
        maps.checkpoint_writable(&workspace, first.id(), &world, digest, None),
        Err(WorldError::Invalid { path, .. }) if path == REGION
    ));
    assert_eq!(maps.get(SCOPE, map.id)?.revision("main")?, first.id());
    Ok(())
}

#[test]
fn failed_save_or_interrupted_transaction_cannot_change_a_head() -> Result {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let maps = MapStore::new(Store::open(root.join("db"))?);
    let first = maps.stage_new(Generator::Void)?;
    let map = create(&maps, &first)?;
    let workspace = maps.open_workspace(SCOPE, map.id, "main")?;
    for (i, file) in [
        "level.dat",
        REGION,
        "entities/r.0.0.mca",
        POI,
        "data/test.dat",
    ]
    .iter()
    .enumerate()
    {
        let input = root.join("input");
        fs::create_dir_all(input.join(file).parent().unwrap())?;
        fs::write(input.join("level.dat"), LEVEL)?;
        fs::write(input.join(file), [1, 2, i as u8])?;
        let root = root.join("world");
        let digest = write_save(&root, &workspace, &input)?;
        assert!(
            maps.checkpoint_writable(&workspace, first.id(), &root, digest, None)
                .is_err()
        );
        assert_eq!(maps.get(SCOPE, map.id)?.revision("main")?, first.id());
    }
    let next = maps.stage_metadata(first.id(), &maps.metadata(first.id())?)?;
    let rollback: atoll_store::Result<()> = maps.store.write(|tx| {
        crate::catalog::advance(tx, SCOPE, map.id, "main", first.id(), &next)?;
        Err(atoll_store::Error::Exhausted)
    });
    assert!(rollback.is_err());
    assert_eq!(maps.get(SCOPE, map.id)?.revision("main")?, first.id());
    Ok(())
}

#[test]
fn abandoned_writer_can_be_recovered_after_restart_without_evicting_a_successor() -> Result {
    let dir = tempfile::tempdir()?;
    let (id, stale) = {
        let maps = MapStore::new(Store::open(dir.path())?);
        let id = create(&maps, &maps.stage_new(Generator::Flat)?)?.id;
        (id, maps.open_workspace(SCOPE, id, "main")?)
    };
    let maps = MapStore::new(Store::open(dir.path())?);
    let observed = maps.writer_generation(SCOPE, id, "main")?.unwrap();
    assert_eq!(observed, stale.generation());
    maps.recover_workspace(SCOPE, id, "main", observed)?;
    let owner = maps.open_workspace(SCOPE, id, "main")?;
    assert!(matches!(
        maps.recover_workspace(SCOPE, id, "main", observed),
        Err(WorldError::Conflict)
    ));
    assert!(matches!(
        maps.close_workspace(&stale),
        Err(WorldError::Conflict)
    ));
    maps.close_workspace(&owner)?;
    Ok(())
}

#[test]
fn nobody_moves_the_head_of_a_branch_that_a_session_holds() -> Result {
    let temp = tempfile::tempdir()?;
    let maps = MapStore::new(Store::open(temp.path())?);
    let first = maps.stage_new(Generator::Flat)?;
    let map = create(&maps, &first)?.id;
    let mut metadata = maps.metadata(first.id())?;
    metadata.players.max += 1;
    let edit = MetadataEdit {
        map,
        branch: "main".into(),
        revision: first.id(),
        metadata: metadata.clone(),
    };
    let held = |result: crate::Result<()>| matches!(result, Err(WorldError::InUse { branch }) if branch == "main");
    let observe = || {
        maps.store
            .read(|tx| Ok(edit.observe(&maps, tx, SCOPE, "builder")))
            .unwrap()
            .map(drop)
    };

    // Staged before the session opened, committed after it.
    let staged = edit.prepare(&maps, SCOPE, "builder")?;
    observe()?;
    let session = maps.open_workspace(SCOPE, map, "main")?;
    let grant = maps.workspace_grant(&session, "builder")?;
    assert!(held(observe()));
    assert!(held(
        maps.store
            .write(|tx| Ok(staged.commit(tx)?))
            .map(drop)
            .map_err(Into::into)
    ));
    assert!(held(
        maps.update_metadata(SCOPE, map, "main", first.id(), &metadata)
            .map(drop)
    ));
    let dependencies = maps.manifest(first.id())?.dependencies;
    assert!(held(
        maps.update_dependencies(SCOPE, map, "main", first.id(), dependencies)
            .map(drop)
    ));
    assert_eq!(maps.get(SCOPE, map)?.revision("main")?, first.id());
    maps.store.read(|tx| Ok(grant.check(tx)?))?;
    maps.close_workspace(&session)?;
    observe()?;
    maps.update_metadata(SCOPE, map, "main", first.id(), &metadata)?;
    Ok(())
}

#[test]
fn a_session_whose_last_save_did_not_finish_waits_for_a_decision() -> Result {
    let temp = tempfile::tempdir()?;
    let maps = MapStore::new(Store::open(temp.path())?);
    let map = create(&maps, &maps.stage_new(Generator::Flat)?)?.id;
    let unsaved = || {
        maps.store
            .read(|tx| Ok(maps.unsaved_session(tx, SCOPE, map, "main")?))
    };
    let session = maps.open_workspace(SCOPE, map, "main")?;
    maps.begin_close(&session, "build-a")?;
    let generation = session.generation();
    assert_eq!(
        unsaved()?.map(|row| (row.generation, row.folder)),
        Some((generation, "build-a".into()))
    );
    assert!(matches!(
        maps.recover_workspace(SCOPE, map, "main", generation),
        Err(WorldError::Conflict)
    ));
    let give_up = |generation| {
        maps.store
            .write(|tx| Ok(maps.abandon_session(tx, SCOPE, map, "main", generation)?))
    };
    assert!(give_up(generation + 1).is_err());
    give_up(generation)?;
    assert_eq!(unsaved()?, None);

    // A save that finishes leaves nothing to decide.
    let session = maps.open_workspace(SCOPE, map, "main")?;
    maps.begin_close(&session, "build-b")?;
    maps.close_workspace(&session)?;
    assert_eq!(unsaved()?, None);
    Ok(())
}

#[test]
fn a_new_host_retires_the_writers_of_its_scope_that_no_save_waits_for() -> Result {
    let temp = tempfile::tempdir()?;
    let maps = MapStore::new(Store::open(temp.path())?);
    let first = maps.stage_new(Generator::Flat)?;
    let killed = create(&maps, &first)?.id;
    let session = maps.open_workspace(SCOPE, killed, "main")?;
    assert_eq!(maps.retire_writers("network:other")?, []);
    let metadata = maps.metadata(first.id())?;
    let change = || maps.update_metadata(SCOPE, killed, "main", first.id(), &metadata);
    assert!(matches!(change(), Err(WorldError::InUse { .. })));

    // A save that has begun is not decided by a restart.
    maps.begin_close(&session, "build-a")?;
    assert_eq!(maps.retire_writers(SCOPE)?, []);
    assert!(matches!(change(), Err(WorldError::Unsaved { .. })));
    let error = atoll_types::ApiError::from(change().unwrap_err());
    assert!(error.message.contains("build.abandon"), "{error:?}");

    maps.close_workspace(&session)?;
    let session = maps.open_workspace(SCOPE, killed, "main")?;
    assert_eq!(
        maps.retire_writers(SCOPE)?,
        [(killed, "main".to_owned(), session.generation())]
    );
    change()?;
    Ok(())
}

#[test]
fn only_the_checkpoint_that_the_receipt_names_is_kept() -> Result {
    let temp = tempfile::tempdir()?;
    let control = temp.path().join(".atoll");
    let newest = BlobId::digest(b"newest").to_string();
    for name in [newest.as_str(), "older", ".tmp123"] {
        fs::create_dir_all(control.join("checkpoints").join(name).join("region"))?;
    }
    let left = || -> Result<Vec<_>> {
        Ok(fs::read_dir(control.join("checkpoints"))?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<std::io::Result<_>>()?)
    };
    // Without a receipt nobody knows which one is the newest.
    assert!(crate::drop_old_checkpoints(temp.path()).is_err());
    assert_eq!(left()?.len(), 3);
    fs::write(control.join("generation"), "4")?;
    fs::write(
        control.join("CURRENT"),
        format!("generation = 4\ndigest = \"{newest}\"\n"),
    )?;
    crate::drop_old_checkpoints(temp.path())?;
    assert_eq!(left()?, [newest.as_str()]);
    Ok(())
}

#[test]
fn a_world_is_nearly_full_before_it_cannot_be_saved() -> Result {
    let temp = tempfile::tempdir()?;
    let world = temp.path();
    fs::create_dir_all(world.join("region"))?;
    fs::create_dir_all(world.join(".atoll/checkpoints"))?;
    let sized = |path: &str, bytes| fs::File::create(world.join(path))?.set_len(bytes);
    sized("region/a", 900 << 20)?;
    // Copies of earlier saves do not count.
    sized(".atoll/checkpoints/old", 900 << 20)?;
    assert!(!crate::nearly_full(world)?);
    sized("region/b", 40 << 20)?;
    assert!(crate::nearly_full(world)?);
    Ok(())
}
