//! Worlds made of block cuboids.

use atoll_store::{Storage as _, Store};
use atoll_world::{
    Cuboid, MapMetadata, MapStore, Platform, PlayerLimits, Position, Spawn, ValidationProfile,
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
