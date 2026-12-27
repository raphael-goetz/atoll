//! Follow an imported spawn from a builder's live project into an arena.

use std::fs;

use atoll_mapgen::{RenderConfig, render, wire::Detail};
use atoll_pumpkin::{Distro, Engine, EngineConfig, MatchTemplate, SaveOutcome, StorageConfig};
use atoll_store::BlobId;
use atoll_world::{
    Compare, Cuboid, Decision, MapMetadata, MapSelector, MapSource, Marker, Platform, Prepared,
    ReleaseRuntime, ReviewTarget, Roster, ValidationProfile,
    chunk::{ChunkData, ChunkKind},
};

use super::*;

#[path = "../../../../atoll-world/tests/support/arena_data.rs"]
mod fixture;

const DIM: &str = "minecraft:overworld";
const FLOOR: [i32; 3] = [2, 63, 2];
const CHEST: [i32; 3] = [7, 64, 2];

/// A region file with one uncompressed chunk at 0, 0.
fn region(nbt: &[u8]) -> Vec<u8> {
    let mut region = vec![0; 8192];
    region[..4].copy_from_slice(&[0, 0, 2, 1]);
    region.extend((nbt.len() as u32 + 1).to_be_bytes());
    region.push(3);
    region.extend(nbt);
    assert!(region.len() <= 12288);
    region.resize(12288, 0);
    region
}

/// An Anvil world with one chunk. A `void` one brings the settings of a world
/// without a landscape, the other brings none and must end up the same.
fn import(store: &Store, maps: &MapStore, void: bool) -> Result<Prepared> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    // Use the same level metadata as a small generated map, with one
    // uncompressed Anvil chunk from the release fixtures.
    let mut metadata = MapMetadata::default();
    fixture::starts(&mut metadata);
    metadata.markers.insert(
        "entrance".into(),
        Marker {
            position: metadata.spawns["s1"].position.clone(),
            label: "Entrance".into(),
            public: false,
        },
    );
    let platform = maps.stage_platform(&Platform {
        blocks: vec![Cuboid {
            min: FLOOR,
            max: FLOOR,
            block: "minecraft:stone",
        }],
        spawn: [2, 64, 2],
        metadata: metadata.clone(),
    })?;
    let files = maps.manifest(platform.id())?.files;
    fs::write(
        root.join("level.dat"),
        store.blobs().get(files["level.dat"])?,
    )?;
    if void {
        let settings = "data/minecraft/world_gen_settings.dat";
        fs::create_dir_all(root.join("data/minecraft"))?;
        fs::write(root.join(settings), store.blobs().get(files[settings])?)?;
    }
    let mut terrain = fixture::terrain(false);
    // A glowstone ceiling with baked light in the air section beneath it.
    let list = b"sections\x0a\0\0\0\x02";
    let count = terrain
        .windows(list.len())
        .position(|v| v == list)
        .ok_or("no sections")?
        + list.len()
        - 1;
    terrain[count] = 3;
    terrain.truncate(terrain.len() - 2);
    terrain.extend(b"\x07\0\x0aBlockLight\0\0\x08\0");
    for level in 0_u8..16 {
        terrain.extend([level.saturating_sub(1) * 17; 128]);
    }
    terrain.extend(b"\0\x01\0\x01Y\x05\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01");
    terrain.extend(b"\x08\0\x04Name\0\x13minecraft:glowstone\0\0\0\0");
    let tags = b"\x03\0\x0bDataVersion\0\0\x14\x15\x03\0\x04xPos\0\0\0\0\x03\0\x04zPos\0\0\0\0\x03\0\x04yPos\xff\xff\xff\xfc\x01\0\x09isLightOn\x01";
    terrain.splice(3..3, tags.iter().copied());
    let regions = root.join("dimensions/minecraft/overworld/region");
    fs::create_dir_all(&regions)?;
    fs::write(regions.join("r.0.0.mca"), region(&terrain))?;
    let base = maps.stage_directory(root)?;
    Ok(maps.stage_metadata(base.id(), &metadata)?)
}

fn preview(store: &Store, maps: &MapStore, map: MapId, before: BlobId, revision: BlobId) -> Result {
    let chunk = maps
        .chunk(revision, DIM, ChunkKind::Terrain, 0, 0)?
        .into_data()?;
    let light = chunk.sections[&4]
        .block_light
        .as_ref()
        .ok_or("lost light")?;
    assert_eq!(light[15 * 128 + 68], 0xee);
    assert!(chunk.records().any(|record| {
        record
            .windows(b"minecraft:diamond".len())
            .any(|s| s == b"minecraft:diamond")
    }));
    let mut input = Compare {
        target: ReviewTarget {
            map,
            branch: "main".into(),
            revision,
        },
        base: None,
        cursor: None,
    };
    loop {
        let page = maps.compare("local", "reviewer", input.clone())?;
        assert_eq!(page.base, Some(before));
        if let Some(diff) = page
            .chunks
            .iter()
            .find(|d| d.chunk == [0, 0] && d.channel == ChunkKind::Terrain)
        {
            assert_eq!(diff.modified.positions, [FLOOR]);
            assert!(diff.added.positions.contains(&CHEST));
            assert!(diff.entities);
            break;
        }
        input.cursor = Some(page.next.ok_or("missing spawn chunk delta")?);
    }
    let report = render(
        store,
        revision,
        &RenderConfig {
            levels: 1,
            ..Default::default()
        },
    )?;
    let tile = report
        .tiles
        .iter()
        .find(|t| t.tile.dimension == DIM && (t.tile.level, t.tile.x, t.tile.z) == (0, 0, 0))
        .ok_or("missing spawn tile")?;
    assert_eq!(tile.coverage.unsupported, 0);
    let detail = Detail::decode(&store.blobs().get(tile.blob)?)?;
    assert!(
        detail
            .passes
            .iter()
            .flatten()
            .any(|face| face.vertices.iter().any(|v| v.position == [7., 65., 2.]))
    );
    Ok(())
}

/// Take a saved revision through its review and assign it to a match.
fn publish(
    store: &Store,
    maps: &MapStore,
    map: MapId,
    revision: BlobId,
    runtime_digest: BlobId,
) -> Result<InstanceId> {
    let instance = InstanceId::generate();
    store.write(|tx| {
        let key = maps
            .submit(tx, "local", "builder", map, "main", revision)?
            .commit(tx)?
            .key();
        let evidence = maps
            .validate_candidate(tx, "local", "builder", key)?
            .commit(tx)?;
        maps.review(tx, "local", "reviewer", key, Decision::Approve)?
            .commit(tx)?;
        let release = maps
            .publish(tx, "local", "publisher", key, evidence.digest)?
            .commit(tx)?;
        let source = MapSource {
            map,
            selector: MapSelector::Release(release.id),
        };
        let roster = Roster {
            players: 2,
            teams: Default::default(),
            capabilities: Default::default(),
        };
        let runtime = ReleaseRuntime {
            runtime_digest,
            game: None,
            pack: None,
            registry: None,
        };
        let selection = maps.resolve_arena(tx, "local", &[source], &roster, runtime)?;
        MapStore::pin_instance(tx, instance, 1, &selection)?;
        Ok(())
    })?;
    Ok(instance)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_imported_arena_keeps_its_edits_through_review_and_match_start() -> Result {
    let stage = Stage::new().await?;
    let store = stage.fixture.store.clone();
    let maps = MapStore::new(store.clone());
    let base = import(&store, &maps, false)?;
    let runtime_digest = store.blobs().put(b"arena runtime")?;
    let profile = ValidationProfile::vanilla(runtime_digest);
    maps.validate_release(base.id(), &profile)?;
    let map = store.write(|tx| {
        let map = maps.create(tx, "local", "Duel", None, &base)?.id;
        maps.configure(tx, "local", "admin", map, None, &profile)?
            .commit(tx)?;
        Ok(map)
    })?;
    let builder = stage.crowd.join("Creator", writer());
    stage.say(builder, "open Duel", "You are in Duel.").await?;
    stage
        .fill(builder, Selection::new(FLOOR, FLOOR), "gold_block")
        .await?;
    let edit = stage.project(map)?.edit(writer()).await?;
    let chest = furnished()?.get([0; 3]).ok_or("no chest")?.clone();
    let state = chest.state;
    let paste = Operation::Paste {
        clipboard: Arc::new(Clipboard::new([1; 3], [0; 3], vec![Some(chest)], vec![])?),
        origin: CHEST,
        transform: Transform::IDENTITY,
        air: true,
    };
    let planned = plan(&edit, Selection::new(CHEST, CHEST), paste).await?;
    let prepared = edit.prepare(planned, Arc::default()).await?;
    assert_eq!(edit.apply(prepared, Arc::default()).await?.changed, 1);
    drop(edit);
    stage.say(builder, "save", "Saved.").await?;
    let revision = maps.get("local", map)?.branches["main"];
    assert_ne!(revision, base.id());
    stage.say(builder, "leave", "Back to the lobby").await?;
    let instance = publish(&store, &maps, map, revision, runtime_digest)?;
    preview(&store, &maps, map, base.id(), revision)?;
    let objects = maps.arena_objects(instance, 1, revision)?;
    let root = tempfile::tempdir()?;
    let snapshot = root.path().join("snapshot");
    let (spawns, metadata) = MapStore::restore_arena_metadata(revision, objects, &snapshot)?;
    assert!(spawns.contains(&[2, 64, 2]));
    assert_eq!(metadata.markers, maps.metadata(base.id())?.markers);
    stage.close().await?;
    let server = Engine::start(EngineConfig {
        data_dir: root.path().join("arena"),
        port: 0,
        online_mode: false,
        ..Distro::Arena.settings()
    })
    .await?;
    let template = MatchTemplate {
        map: "duel".into(),
        map_id: Some(map.to_string()),
        revision: 1,
        snapshot: Some(snapshot),
    };
    server.verify_match_template(&template, &spawns).await?;
    let slot = server.create_match(template).await?.id;
    server.start_match(slot)?;
    assert_eq!(
        Some(server.match_block(slot, FLOOR).await?),
        state_from_name("minecraft:gold_block")
    );
    assert_eq!(server.match_block(slot, CHEST).await?, state);
    server.shutdown().await?;
    Ok(())
}

#[test]
fn a_published_map_still_starts_with_a_piece_that_a_release_refuses_now() -> Result {
    let fixture = Fixture::new()?;
    let store = &fixture.store;
    let maps = MapStore::new(store.clone());
    let (map, tilted) = furniture::map(&fixture)?;
    let furnished = maps.get("local", map)?.branches["main"];
    let dependencies = maps.manifest(furnished)?.dependencies;
    let mut metadata = MapMetadata::default();
    fixture::starts(&mut metadata);
    let base = maps.stage_platform(&Platform {
        spawn: [2, 64, 2],
        metadata: metadata.clone(),
        blocks: vec![Cuboid {
            min: [0, 63, 0],
            max: [15, 63, 15],
            block: "minecraft:stone",
        }],
    })?;
    let base = maps.stage_dependencies(base.id(), dependencies.clone())?;
    let mut profile = ValidationProfile::vanilla(store.blobs().put(b"runtime")?);
    profile.target.dependencies = dependencies;
    profile
        .target
        .placements
        .insert(tilted.asset, (tilted.revision, tilted.item));
    metadata.placements.insert("sign".into(), tilted);
    let revision = maps.stage_metadata(base.id(), &metadata)?.id();
    let refusal = maps
        .validate_release(revision, &profile)
        .err()
        .ok_or("released a tilted piece")?;
    let text = atoll_types::ApiError::from(refusal).message;
    assert!(
        text.starts_with("Placed model \"sign\": it is tilted"),
        "{text}"
    );
    // The delivery to a match checks a published revision like this.
    maps.validate_published(revision, &profile)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn entities_and_biomes_of_an_import_survive_a_save() -> Result {
    let stage = Stage::new().await?;
    let store = stage.fixture.store.clone();
    let maps = MapStore::new(store.clone());
    let mut metadata = MapMetadata::default();
    fixture::starts(&mut metadata);
    let platform = maps.stage_platform(&Platform {
        blocks: vec![Cuboid {
            min: FLOOR,
            max: FLOOR,
            block: "minecraft:stone",
        }],
        spawn: [2, 64, 2],
        metadata: metadata.clone(),
    })?;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for name in ["level.dat", "data/minecraft/world_gen_settings.dat"] {
        let file = root.join(name);
        fs::create_dir_all(file.parent().ok_or("no folder")?)?;
        let blob = maps.manifest(platform.id())?.files[name];
        fs::write(file, store.blobs().get(blob)?)?;
    }
    let mut terrain =
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\x03\0\x04xPos\0\0\0\0\x03\0\x04zPos\0\0\0\0"
            .to_vec();
    terrain.extend(b"\x03\0\x04yPos\xff\xff\xff\xfc\x08\0\x06Status\0\x0eminecraft:full");
    terrain.extend(b"\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\x03");
    terrain.extend(b"\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01");
    terrain.extend(b"\x08\0\x04Name\0\x0fminecraft:stone\0\0");
    terrain.extend(b"\x0a\0\x06biomes\x09\0\x07palette\x08\0\0\0\x01\0\x10minecraft:desert\0");
    // The section and the root.
    terrain.extend([0, 0]);
    let mut entities =
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\x0b\0\x08Position\0\0\0\x02\0\0\0\0\0\0\0\0"
            .to_vec();
    entities.extend(b"\x09\0\x08Entities\x0a\0\0\0\x01\x08\0\x02id\0\x17minecraft:block_display");
    entities.extend(b"\x09\0\x03Pos\x06\0\0\0\x03");
    for value in [8.5_f64, 65.0, 8.5] {
        entities.extend(value.to_be_bytes());
    }
    entities.extend(b"\x09\0\x08Rotation\x05\0\0\0\x02\0\0\0\0\0\0\0\0");
    entities.extend(b"\x0b\0\x04UUID\0\0\0\x04\0\0\0\x01\0\0\0\x02\0\0\0\x03\0\0\0\x04");
    entities.extend(b"\x0a\0\x0bblock_state\x08\0\x04Name\0\x0fminecraft:stone\0");
    // The entity and the root.
    entities.extend([0, 0]);
    for (channel, nbt) in [("region", terrain), ("entities", entities)] {
        let folder = root.join("dimensions/minecraft/overworld").join(channel);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("r.0.0.mca"), region(&nbt))?;
    }
    let base = maps.stage_directory(root)?;
    let base = maps.stage_metadata(base.id(), &metadata)?;
    let map = store.write(|tx| Ok(maps.create(tx, "local", "Desert", None, &base)?.id))?;

    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Desert", "You are in Desert.")
        .await?;
    stage
        .fill(builder, Selection::new(FLOOR, FLOOR), "gold_block")
        .await?;
    stage.say(builder, "save", "Saved.").await?;
    let revision = maps.get("local", map)?.branches["main"];
    assert_ne!(revision, base.id());
    let terrain = maps
        .chunk(revision, DIM, ChunkKind::Terrain, 0, 0)?
        .into_data()?;
    let biomes = terrain.sections[&3].biomes.as_ref().ok_or("no biomes")?;
    for at in [0, 15] {
        assert_eq!(biomes.get(at, at, at).unwrap(), "minecraft:desert");
    }
    let entities = maps
        .chunk(revision, DIM, ChunkKind::Entities, 0, 0)?
        .into_data()?;
    let name = b"minecraft:block_display";
    let displays = entities
        .records()
        .filter(|record| record.windows(name.len()).any(|part| part == name))
        .count();
    assert_eq!(displays, 1);
    stage.close().await
}

/// Sky and block light per section, with what the arrays leave out.
fn light(chunk: &ChunkData) -> Vec<[Vec<u8>; 2]> {
    let top = chunk
        .sections
        .iter()
        .rfind(|(_, section)| section.sky_light.is_some())
        .map(|(y, _)| *y);
    (-4..20)
        .map(|y| {
            let section = chunk.sections.get(&y);
            let open = if top.is_some_and(|top| y > top) {
                0xff
            } else {
                0
            };
            [
                section
                    .and_then(|section| section.sky_light.clone())
                    .unwrap_or_else(|| vec![open; 2048]),
                section
                    .and_then(|section| section.block_light.clone())
                    .unwrap_or_else(|| vec![0; 2048]),
            ]
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_generated_map_keeps_its_void_and_light_and_shows_only_the_edit() -> Result {
    let stage = Stage::new().await?;
    let store = stage.fixture.store.clone();
    let maps = MapStore::new(store.clone());
    let mut metadata = MapMetadata::default();
    fixture::starts(&mut metadata);
    // A lantern below a roof, and grass, which has a property to leave out.
    let cuboid = |min, max, block| Cuboid { min, max, block };
    let base = maps.stage_platform(&Platform {
        spawn: [2, 64, 2],
        metadata,
        blocks: vec![
            cuboid([0, 63, 0], [15, 63, 15], "minecraft:grass_block"),
            cuboid([5, 68, 5], [14, 68, 14], "minecraft:oak_planks"),
            cuboid([9, 64, 9], [9, 64, 9], "minecraft:lantern"),
        ],
    })?;
    let runtime = store.blobs().put(b"arena runtime")?;
    let profile = ValidationProfile::vanilla(runtime);
    let map = store.write(|tx| {
        let map = maps.create(tx, "local", "Manor", None, &base)?.id;
        maps.configure(tx, "local", "admin", map, None, &profile)?
            .commit(tx)?;
        Ok(map)
    })?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Manor", "You are in Manor.")
        .await?;
    // Look at a place that the map does not store.
    let far = Selection::new([200, 63, 200], [200, 63, 200]);
    let edit = stage.project(map)?.edit(writer()).await?;
    let seen = edit.copy(far, Mask::Any, far.min(), Arc::default()).await?;
    assert_eq!(seen.get([0; 3]).map_or(0, |cell| cell.state), 0);
    drop(edit);
    stage
        .fill(builder, Selection::new(FLOOR, FLOOR), "gold_block")
        .await?;
    stage.say(builder, "save", "Saved.").await?;
    stage.say(builder, "leave", "Back to the lobby").await?;
    let revision = maps.get("local", map)?.branches["main"];
    assert_ne!(revision, base.id());

    let mut input = Compare {
        target: ReviewTarget {
            map,
            branch: "main".into(),
            revision,
        },
        base: None,
        cursor: None,
    };
    let mut changes = Vec::new();
    loop {
        let page = maps.compare("local", "reviewer", input.clone())?;
        changes.extend(page.chunks);
        let Some(next) = page.next else { break };
        input.cursor = Some(next);
    }
    let [change] = &changes[..] else {
        return Err(format!("the review lists other changes too: {changes:?}").into());
    };
    assert_eq!((change.channel, change.chunk), (ChunkKind::Terrain, [0, 0]));
    assert_eq!(change.modified.positions, [FLOOR]);
    assert_eq!((change.added.count, change.removed.count), (0, 0));
    assert!(!change.entities);

    for (x, z) in [(0, 0), (-1, 0), (1, 1), (-4, -4)] {
        let read = |revision| -> Result<ChunkData> {
            Ok(maps
                .chunk(revision, DIM, ChunkKind::Terrain, x, z)?
                .into_data()?)
        };
        assert!(
            light(&read(base.id())?) == light(&read(revision)?),
            "the light of chunk {x}, {z} changed"
        );
    }
    // The release checks and the size limit of a delivery accept it.
    maps.validate_release(revision, &profile)?;
    let release = store.write(|tx| {
        let key = maps
            .submit(tx, "local", "builder", map, "main", revision)?
            .commit(tx)?
            .key();
        let evidence = maps
            .validate_candidate(tx, "local", "builder", key)?
            .commit(tx)?;
        maps.review(tx, "local", "reviewer", key, Decision::Approve)?
            .commit(tx)?;
        Ok(maps
            .publish(tx, "local", "publisher", key, evidence.digest)?
            .commit(tx)?)
    })?;
    let source = MapSource {
        map,
        selector: MapSelector::Release(release.id),
    };
    let roster = Roster {
        players: 2,
        teams: Default::default(),
        capabilities: Default::default(),
    };
    let runtime = ReleaseRuntime {
        runtime_digest: runtime,
        game: None,
        pack: None,
        registry: None,
    };
    let selected =
        store.read(|tx| Ok(maps.resolve_arena(tx, "local", &[source], &roster, runtime)?))?;
    assert_eq!(selected.revision, revision);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_imported_void_map_starts_after_a_long_flight_in_build() -> Result {
    let stage = Stage::new().await?;
    let store = stage.fixture.store.clone();
    let maps = MapStore::new(store.clone());
    let base = import(&store, &maps, true)?;
    let runtime_digest = store.blobs().put(b"arena runtime")?;
    let profile = ValidationProfile::vanilla(runtime_digest);
    let map = store.write(|tx| {
        let map = maps.create(tx, "local", "Island", None, &base)?.id;
        maps.configure(tx, "local", "admin", map, None, &profile)?
            .commit(tx)?;
        Ok(map)
    })?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Island", "You are in Island.")
        .await?;
    // The engine loads and keeps these places as if somebody had flown there.
    let edit = stage.project(map)?.edit(writer()).await?;
    let places = [[400, 64, 0], [800, 64, 0], [800, 64, 800]];
    for place in places {
        let area = Selection::new(place, place);
        let seen = edit.copy(area, Mask::Any, place, Arc::default()).await?;
        assert_eq!(seen.get([0; 3]).map_or(0, |cell| cell.state), 0);
    }
    drop(edit);
    stage
        .fill(builder, Selection::new(FLOOR, FLOOR), "gold_block")
        .await?;
    stage.say(builder, "save", "Saved.").await?;
    stage.say(builder, "leave", "Back to the lobby").await?;
    let revision = maps.get("local", map)?.branches["main"];
    assert_ne!(revision, base.id());
    for [x, _, z] in places {
        assert!(matches!(
            maps.chunk(revision, DIM, ChunkKind::Terrain, x / 16, z / 16)?,
            atoll_world::chunk::Chunk::Absent
        ));
    }
    let instance = publish(&store, &maps, map, revision, runtime_digest)?;
    let objects = maps.arena_objects(instance, 1, revision)?;
    let root = tempfile::tempdir()?;
    let snapshot = root.path().join("snapshot");
    let (spawns, _) = MapStore::restore_arena_metadata(revision, objects, &snapshot)?;
    stage.close().await?;
    let server = Engine::start(EngineConfig {
        data_dir: root.path().join("arena"),
        port: 0,
        online_mode: false,
        ..Distro::Arena.settings()
    })
    .await?;
    let template = MatchTemplate {
        map: "island".into(),
        map_id: Some(map.to_string()),
        revision: 1,
        snapshot: Some(snapshot),
    };
    server.verify_match_template(&template, &spawns).await?;
    let slot = server.create_match(template).await?.id;
    server.start_match(slot)?;
    assert_eq!(
        Some(server.match_block(slot, FLOOR).await?),
        state_from_name("minecraft:gold_block")
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_existing_native_revision_converts_on_a_private_build_copy() -> Result {
    let fixture = Fixture::new()?;
    let store = &fixture.store;
    let maps = MapStore::new(store.clone());
    let mut metadata = MapMetadata::default();
    fixture::starts(&mut metadata);
    let base = maps.stage_platform(&Platform {
        spawn: [2, 64, 2],
        metadata,
        blocks: vec![Cuboid {
            min: [0, 63, 0],
            max: [15, 63, 15],
            block: "minecraft:stone",
        }],
    })?;
    let map = store.write(|tx| Ok(maps.create(tx, "local", "Duel", None, &base)?.id))?;
    let workspace = maps.open_workspace("local", map, "main")?;
    let source = fixture.root.path().join("import");
    maps.export(base.id(), &source)?;
    let instance = fixture.root.path().join("standalone");
    // The standalone server uses the same native writer as older projects.
    let engine = Engine::start(EngineConfig {
        data_dir: instance.clone(),
        port: 0,
        online_mode: false,
        storage: StorageConfig {
            convert: true,
            source: Some(source),
            writer_generation: Some(workspace.generation()),
            ..Default::default()
        },
        ..Distro::Build.settings()
    })
    .await?;
    assert!(matches!(
        crate::recovery_archive(&instance.join("world")),
        Err(Error::Engine(atoll_pumpkin::EngineError::AlreadyRunning))
    ));
    let SaveOutcome::Saved { digest, .. } = engine.drain(Duration::ZERO).await? else {
        return Err("missing native save".into());
    };
    let native = maps.checkpoint_writable(
        &workspace,
        base.id(),
        &instance.join("world"),
        digest.parse()?,
        None,
    )?;
    maps.close_workspace(&workspace)?;
    let name = "dimensions/minecraft/overworld/region/r.0.0.pump";
    let original = maps.manifest(native)?.regions[name];
    assert!(matches!(
        maps.chunk(native, DIM, ChunkKind::Terrain, 0, 0)?,
        atoll_world::chunk::Chunk::Unsupported(atoll_world::chunk::ChunkError::Native)
    ));
    // Older retained folders need the same local conversion as a failed
    // last save. The ordinary upload path must still reject native inputs.
    let world = instance.join("world");
    let before = fs::read(world.join(name))?;
    let archive = crate::recovery_archive(&world)?;
    let recovered = maps.stage_zip(archive.reopen()?)?;
    let chunk = maps
        .chunk(recovered.id(), DIM, ChunkKind::Terrain, 0, 0)?
        .into_data()?;
    let blocks = chunk.sections[&3].blocks.as_ref().ok_or("lost floor")?;
    assert_eq!(blocks.get(2, 15, 2).unwrap().name, "minecraft:stone");
    assert_eq!(fs::read(world.join(name))?, before);
    let project = fixture.host(map, Physics::default());
    let edit = project.edit(writer()).await?;
    let area = Selection::new(FLOOR, FLOOR);
    let copied = edit.copy(area, Mask::Any, FLOOR, Arc::default()).await?;
    assert_eq!(copied.get([0; 3]).unwrap().state, STONE);
    drop(edit);
    let now = Instant::now();
    project.evict_idle(now).await?;
    let converted = project
        .evict_idle(now + GRACE)
        .await?
        .ok_or("no revision")?;
    assert_eq!(maps.manifest(converted)?.parents, [native]);
    maps.validate_release(
        converted,
        &ValidationProfile::vanilla(store.blobs().put(b"runtime")?),
    )?;
    assert_eq!(maps.verify(native)?.id(), native);
    assert_eq!(maps.manifest(native)?.regions[name], original);
    Ok(())
}
