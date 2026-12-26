//! Release input checks and graph retention through the public store API.
#![cfg(test)]

use std::{collections::BTreeSet, fs, time::Duration};

use atoll_store::{BlobId, Storage, Store};
use atoll_types::ContentId;
use atoll_world::{
    DATA_VERSION, Dependencies, GAME_VERSION, Generator, MapStore, Placement, Position, Retention,
    Spawn, Target, WorldError, chunk::ChunkError,
};
use serde_json::json;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn target(dependencies: Dependencies) -> Target {
    Target {
        game_version: GAME_VERSION.into(),
        data_version: DATA_VERSION,
        dependencies,
        placements: Default::default(),
        required: Default::default(),
    }
}

#[test]
fn rejects_incompatible_versions_dependencies_and_unavailable_objects() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let base = maps.stage_new(Generator::Flat)?;
    let mut dependencies = Dependencies {
        pack: Some(store.blobs().put(b"pack")?),
        registry: Some(
            store
                .blobs()
                .put(br#"{"schema_version":1,"content":{"assets":{}}}"#)?,
        ),
        capabilities: BTreeSet::from(["terrain.read".into()]),
    };
    let revision = maps.stage_dependencies(base.id(), dependencies.clone())?;
    let mut runtime = target(dependencies.clone());
    let check = |runtime: &Target, expected: &str| {
        assert!(matches!(
            maps.validate_target(revision.id(), runtime),
            Err(WorldError::Invalid { path, .. }) if path == expected
        ));
    };
    maps.validate_target(revision.id(), &runtime)?;
    runtime.game_version = "unsupported".into();
    check(&runtime, "game_version");
    runtime.game_version = GAME_VERSION.into();
    runtime.data_version -= 1;
    check(&runtime, "data_version");
    runtime.data_version = DATA_VERSION;
    runtime.dependencies.pack = None;
    check(&runtime, "dependencies.pack");
    runtime.dependencies.pack = dependencies.pack;
    runtime.dependencies.registry = Some(store.blobs().put(b"another registry")?);
    check(&runtime, "dependencies.registry");
    runtime.dependencies.registry = dependencies.registry;
    runtime.dependencies.capabilities.clear();
    check(&runtime, "dependencies.capabilities/terrain.read");

    dependencies.pack = Some(BlobId::digest(b"not in storage"));
    assert!(matches!(
        maps.stage_dependencies(base.id(), dependencies),
        Err(WorldError::Object { path, .. }) if path == "dependencies.pack"
    ));
    Ok(())
}

#[test]
fn placements_require_the_pinned_registry_asset_item_and_runtime_binding() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let base = maps.stage_new(Generator::Void)?;
    let asset = ContentId::generate();
    let item = ContentId::generate();
    let revision = store.blobs().put(b"model")?;
    let represented = store.blobs().put(b"item model")?;
    let registry = json!({
        "schema_version": 1,
        "content": {
            "entries": [
                {"id":asset, "schema_version":1, "definition":{"kind":"rig", "data":{
                    "model":{"path":"test:model.bbmodel","hash":revision}
                }}},
                {"id":item, "schema_version":1, "definition":{"kind":"item", "data":{
                    "model":{"path":"test:item.json","hash":represented}
                }}}
            ],
            "assets":{"test:model.bbmodel":revision,"test:item.json":represented}
        }
    });
    let deps = Dependencies {
        registry: Some(store.blobs().put(&serde_json::to_vec(&registry)?)?),
        ..Default::default()
    };
    let bound = maps.stage_dependencies(base.id(), deps.clone())?;
    let mut metadata = maps.metadata(bound.id())?;
    metadata.placements.insert(
        "statue".into(),
        Placement {
            position: Position {
                dimension: "minecraft:overworld".into(),
                xyz: [-1.0, 64.0, 0.5],
            },
            asset,
            revision,
            item,
            transform: [[0., 0., -1., 0.5], [0., 1., 0., 0.], [1., 0., 0., 0.]],
        },
    );
    let candidate = maps.stage_metadata(bound.id(), &metadata)?;
    assert_eq!(maps.metadata(candidate.id())?, metadata);

    let mut runtime = target(deps);
    assert!(matches!(
        maps.validate_target(candidate.id(), &runtime),
        Err(WorldError::Invalid { path, .. }) if path == "placements/statue"
    ));
    runtime.placements.insert(asset, (revision, item));
    // Matching IDs alone cannot make a rig appear in an arena that only
    // restores placed furniture.
    assert!(matches!(
        maps.validate_target(candidate.id(), &runtime),
        Err(WorldError::Invalid { path, .. }) if path.starts_with("placements/statue")
    ));
    runtime
        .placements
        .insert(asset, (revision, ContentId::generate()));
    assert!(matches!(
        maps.validate_target(candidate.id(), &runtime),
        Err(WorldError::Invalid { path, .. }) if path == "placements/statue"
    ));

    let placement = metadata.placements.get_mut("statue").unwrap();
    placement.revision = BlobId::digest(b"missing model");
    assert!(matches!(
        maps.stage_metadata(bound.id(), &metadata),
        Err(WorldError::Object { path, .. }) if path == "placements/statue/revision"
    ));
    Ok(())
}

#[test]
fn required_terrain_and_negative_spawn_chunks_must_be_readable() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store);
    let source = dir.path().join("source");
    fs::create_dir_all(source.join("region"))?;
    fs::write(
        source.join("level.dat"),
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\0",
    )?;
    let nbt = b"\x0a\0\0\x08\0\x06Status\0\x0fminecraft:empty\0";
    let mut file = vec![0; 8192];
    file[..4].copy_from_slice(&[0, 0, 2, 1]);
    file.extend((1 + nbt.len() as u32).to_be_bytes());
    file.push(3);
    file.extend(nbt);
    file.resize(12288, 0);
    fs::write(source.join("region/r.0.0.mca"), file)?;
    let revision = maps.stage_directory(&source)?;
    let manifest = maps.manifest(revision.id())?;
    let mut runtime = target(Dependencies::default());
    runtime.game_version = manifest.game_version;
    runtime
        .required
        .insert(("minecraft:overworld".into(), 0, 0));
    maps.validate_target(revision.id(), &runtime)?;

    let mut metadata = maps.metadata(revision.id())?;
    metadata.spawns.insert(
        "start".into(),
        Spawn {
            position: Position {
                dimension: "minecraft:overworld".into(),
                xyz: [-0.5, 65.0, -16.01],
            },
            yaw: 0.,
            pitch: 0.,
            purpose: "start".into(),
            team: None,
        },
    );
    let spawned = maps.stage_metadata(revision.id(), &metadata)?;
    assert!(matches!(
        maps.validate_target(spawned.id(), &runtime),
        Err(WorldError::Nbt { path, source: ChunkError::Absent }) if path == "minecraft:overworld/region[-1,-2]"
    ));

    // Damage the stored payload after intake. The target must never receive
    // valid-looking air in place of a chunk that fails its digest check.
    let index = maps.index(manifest.regions["region/r.0.0.mca"])?;
    let digest = index.slots[&0].blob.to_string();
    fs::write(
        dir.path()
            .join("blobs")
            .join(&digest[..2])
            .join(&digest[2..]),
        b"damaged",
    )?;
    assert!(matches!(
        maps.validate_target(revision.id(), &runtime),
        Err(WorldError::Object { path, .. }) if path == "region/r.0.0.mca[0]"
    ));
    Ok(())
}

#[test]
fn every_retention_kind_and_non_map_root_survive_until_last_reference() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let shared = maps.stage_new(Generator::Void)?;
    let mut roots = vec![];
    for (i, kind) in [
        Retention::Checkpoint,
        Retention::Review,
        Retention::Release,
        Retention::Instance,
    ]
    .into_iter()
    .enumerate()
    {
        let mut metadata = maps.metadata(shared.id())?;
        metadata.players.max = 2 + i as u32;
        let child = maps.stage_metadata(shared.id(), &metadata)?;
        store.write(|tx| Ok(maps.retain(tx, kind, "active", Some(&child))?))?;
        roots.push((kind, child.id()));
    }

    let abandoned = maps.stage_new(Generator::Flat)?;
    let external = store.blobs().put(b"independent object")?;
    let collect = || {
        maps.collect(Duration::ZERO, |_, live| {
            live.insert(external);
            Ok(())
        })
    };
    collect()?;
    assert!(store.blobs().get(abandoned.id()).is_err());
    // An expired staging proof cannot publish an object collected after verification.
    store.write(|tx| {
        assert!(matches!(
            maps.create(tx, "test", "Lost", None, &abandoned),
            Err(WorldError::Conflict)
        ));
        Ok(())
    })?;
    for (kind, id) in roots {
        maps.verify(shared.id())?;
        maps.verify(id)?;
        store.write(|tx| Ok(maps.retain(tx, kind, "active", None)?))?;
        collect()?;
        assert!(store.blobs().get(id).is_err());
        store.blobs().verify(external)?;
    }
    assert!(store.blobs().get(shared.id()).is_err());
    Ok(())
}

#[test]
fn graph_verification_follows_registry_assets_and_parent_only_objects() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let base = maps.stage_new(Generator::Flat)?;
    let texture = store.blobs().put(b"source texture")?;
    let registry = store.blobs().put(&serde_json::to_vec(&json!({
        "schema_version": 1,
        "content": { "assets": { "test:block.png": texture } }
    }))?)?;
    let parent = maps.stage_dependencies(
        base.id(),
        Dependencies {
            registry: Some(registry),
            ..Default::default()
        },
    )?;
    let child = maps.stage_dependencies(parent.id(), Dependencies::default())?;
    store.write(|tx| Ok(maps.retain(tx, Retention::Release, "production", Some(&child))?))?;
    maps.collect(Duration::ZERO, |_, _| Ok(()))?;
    maps.verify(child.id())?;
    let hash = texture.to_string();
    fs::remove_file(dir.path().join("blobs").join(&hash[..2]).join(&hash[2..]))?;
    assert!(
        matches!(maps.verify(child.id()), Err(WorldError::Object { path, .. }) if path == "dependencies.registry/assets/test:block.png")
    );
    Ok(())
}
