//! Exercise the real map registry, deployment and server probe with a
//! current PUMP region containing legacy, inspectable Java NBT terrain.

use std::{fs, path::Path};

use anyhow::Result;
use atoll_store::{BlobId, Storage, Store};
use atoll_world::{
    ChunkObject, Decision, Dependencies, Generator, MapId, MapReleaseId, MapStore, RegionIndex,
    ValidationProfile, chunk::ChunkKind,
};
use xxhash_rust::xxh64::xxh64;

#[path = "../../../atoll-world/tests/support/arena_data.rs"]
mod fixture;

pub(super) struct Published {
    pub(super) id: MapId,
    pub(super) release: MapReleaseId,
    pub(super) revision: BlobId,
}

/// `bind` may return a content registry for the new map. The registry can name
/// the map, so the map gets its ID first.
pub(super) fn publish(
    store: &Store,
    runtime: BlobId,
    checkpoint: &Path,
    bind: impl FnOnce(MapId) -> Result<Option<BlobId>>,
) -> Result<Published> {
    let mut profile = ValidationProfile::vanilla(runtime);
    let maps = MapStore::new(store.clone());
    let base = maps.stage_new(Generator::Flat)?;
    let mut manifest = maps.manifest(base.id())?;
    manifest.parents = vec![base.id()];
    manifest.generator = None;
    let mut metadata = maps.metadata(base.id())?;
    fixture::starts(&mut metadata);
    manifest.metadata = store.blobs().put(&serde_json::to_vec(&metadata)?)?;
    let mut terrain = fixture::terrain(false);
    let tags = b"\x03\0\x0bDataVersion\0\0\x14\x15\x03\0\x04xPos\0\0\0\0\x03\0\x04zPos\0\0\0\0\x03\0\x04yPos\xff\xff\xff\xfc";
    terrain.splice(3..3, tags.iter().copied());
    let mut frame = (terrain.len() as u32).to_be_bytes().to_vec();
    frame.extend(xxh64(&terrain, 0).to_be_bytes());
    frame.extend(zrip::compress(&terrain, 1)?);
    let index = RegionIndex {
        dimension: "minecraft:overworld".into(),
        kind: ChunkKind::Terrain,
        native: true,
        region: [0, 0],
        slots: [(
            0,
            ChunkObject {
                blob: store.blobs().put(&frame)?,
                compression: 0,
                external: false,
                timestamp: 0,
            },
        )]
        .into(),
    };
    let prefix = "dimensions/minecraft/overworld";
    manifest
        .dimensions
        .insert("minecraft:overworld".into(), prefix.into());
    manifest.regions.insert(
        format!("{prefix}/region/r.0.0.pump"),
        store.blobs().put(&serde_json::to_vec(&index)?)?,
    );
    manifest.files.insert(
        "level.dat".into(),
        store
            .blobs()
            .put(&fs::read(checkpoint.join("level.dat"))?)?,
    );
    let revision = store.blobs().put(&serde_json::to_vec(&manifest)?)?;
    let prepared = maps.verify(revision)?;
    let id = store.write(|tx| Ok(maps.create(tx, "local", "Native", None, &prepared)?.id))?;
    let mut revision = revision;
    if let Some(registry) = bind(id)? {
        let dependencies = Dependencies {
            registry: Some(registry),
            ..Dependencies::default()
        };
        profile.target.dependencies.registry = Some(registry);
        revision = maps.update_dependencies("local", id, "main", revision, dependencies)?;
    }
    store.write(|tx| {
        maps.configure(tx, "local", "builder", id, None, &profile)?
            .commit(tx)?;
        Ok(())
    })?;
    let release = store.write(|tx| {
        let key = maps
            .submit(tx, "local", "builder", id, "main", revision)?
            .commit(tx)?
            .key();
        let evidence = maps
            .validate_candidate(tx, "local", "builder", key)?
            .commit(tx)?;
        maps.review(tx, "local", "reviewer", key, Decision::Approve)?
            .commit(tx)?;
        Ok(maps
            .publish(tx, "local", "publisher", key, evidence.digest)?
            .commit(tx)?
            .id)
    })?;
    Ok(Published {
        id,
        release,
        revision,
    })
}
