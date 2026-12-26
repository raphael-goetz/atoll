//! Worlds made of block cuboids.

use std::io::Read as _;

use atoll_store::{Storage as _, Store};
use atoll_world::{
    Cuboid, MapMetadata, MapStore, Platform, PlayerLimits, Position, Spawn, ValidationProfile,
    chunk::ChunkKind,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn platform(block: &'static str) -> Platform {
    let mut metadata = MapMetadata {
        players: PlayerLimits { min: 1, max: 1 },
        ..MapMetadata::default()
    };
    metadata.spawns.insert(
        "spawn".into(),
        Spawn {
            position: Position {
                dimension: "minecraft:overworld".into(),
                xyz: [0.5, 64.0, 0.5],
            },
            yaw: 0.0,
            pitch: 0.0,
            purpose: "start".into(),
            team: None,
        },
    );
    Platform {
        blocks: vec![Cuboid {
            min: [-20, 63, -20],
            max: [20, 63, 20],
            block,
        }],
        metadata,
        spawn: [0, 64, 0],
    }
}

#[test]
fn equal_platforms_are_one_revision_that_passes_the_release_checks() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("store"))?;
    let runtime = store.blobs().put(b"runtime")?;
    let maps = MapStore::new(store);
    let first = maps.stage_platform(&platform("minecraft:stone"))?.id();
    assert_eq!(
        maps.stage_platform(&platform("minecraft:stone"))?.id(),
        first
    );
    assert_ne!(
        maps.stage_platform(&platform("minecraft:gold_block"))?.id(),
        first
    );

    let profile = ValidationProfile::vanilla(runtime);
    maps.validate_release(first, &profile)?;
    let copy = dir.path().join("copy");
    maps.export(first, &copy)?;
    assert!(copy.join("level.dat").is_file());
    Ok(())
}

#[test]
fn the_world_around_a_platform_is_stored_as_void() -> Result {
    let dir = tempfile::tempdir()?;
    let maps = MapStore::new(Store::open(dir.path().join("store"))?);
    let revision = maps.stage_platform(&platform("minecraft:stone"))?.id();
    let copy = dir.path().join("copy");
    maps.export(revision, &copy)?;
    let mut nbt = Vec::new();
    flate2::read::GzDecoder::new(std::fs::File::open(
        copy.join("data/minecraft/world_gen_settings.dat"),
    )?)
    .read_to_end(&mut nbt)?;
    atoll_world::chunk::validate_nbt(&nbt)?;
    for part in [
        &b"\x08\0\x04type\0\x0eminecraft:flat"[..],
        b"\x08\0\x05biome\0\x12minecraft:the_void",
        b"\x08\0\x05block\0\x0dminecraft:air",
    ] {
        assert!(nbt.windows(part.len()).any(|bytes| bytes == part));
    }
    // A copy that somebody uploads again keeps its surroundings.
    drop_native_regions(&copy)?;
    let again = maps.stage_directory(&copy)?.id();
    let settings =
        |id| -> Result<_> { Ok(maps.manifest(id)?.files["data/minecraft/world_gen_settings.dat"]) };
    assert_eq!(settings(again)?, settings(revision)?);
    Ok(())
}

#[test]
fn every_chunk_of_a_platform_stores_its_light() -> Result {
    let dir = tempfile::tempdir()?;
    let maps = MapStore::new(Store::open(dir.path().join("store"))?);
    let revision = maps.stage_platform(&platform("minecraft:stone"))?.id();
    let sky = |x, z| -> Result<_> {
        let chunk = maps
            .chunk(revision, "minecraft:overworld", ChunkKind::Terrain, x, z)?
            .into_data()?;
        let lit = b"\x01\0\x09isLightOn\x01";
        assert!(chunk.nbt.windows(lit.len()).any(|bytes| bytes == lit));
        Ok(chunk
            .sections
            .into_iter()
            .filter_map(|(y, section)| Some((y, section.sky_light?)))
            .collect::<std::collections::BTreeMap<_, _>>())
    };
    // Open sky above the platform needs no array. Block 0, 63, 0 is solid. Below
    // it light comes from the rim, six blocks from 15, 32, 0 and too far from 0.
    let middle = sky(0, 0)?;
    assert_eq!(middle.keys().next_back(), Some(&3));
    assert_eq!(middle[&3][15 * 128] & 15, 0);
    assert_eq!((middle[&2][0] & 15, middle[&2][7] >> 4), (0, 9));
    // An empty chunk at the edge of the stored area is lit from top to bottom.
    let edge = sky(-6, -6)?;
    assert_eq!(edge.keys().collect::<Vec<_>>(), [&-4]);
    assert!(edge[&-4].iter().all(|&levels| levels == 0xff));
    Ok(())
}

/// An upload takes no native regions, and this test needs none.
fn drop_native_regions(world: &std::path::Path) -> std::io::Result<()> {
    std::fs::remove_dir_all(world.join("dimensions/minecraft/overworld/region"))
}

#[test]
fn a_spawn_without_a_floor_does_not_pass() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let runtime = store.blobs().put(b"runtime")?;
    let maps = MapStore::new(store);
    let mut platform = platform("minecraft:stone");
    platform.blocks[0].max[0] = -10;
    let revision = maps.stage_platform(&platform)?.id();
    let profile = ValidationProfile::vanilla(runtime);
    assert!(maps.validate_release(revision, &profile).is_err());
    Ok(())
}
