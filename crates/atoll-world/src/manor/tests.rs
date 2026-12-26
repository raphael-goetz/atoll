mod garden;

use super::{AIR, Build, Platform, generate};
use crate::{MapStore, ValidationProfile};
use atoll_store::{Storage as _, Store};

// Reconstruct the consumer's volume, including omissions in run encoding.
fn volume(seed: u64, map: &Platform) -> Build {
    let mut b = Build::new(seed);
    b.metadata = map.metadata.clone();
    for c in &map.blocks {
        b.fill(c.min, c.max, c.block);
    }
    b
}

#[test]
fn the_drive_and_back_door_stay_clear_beneath_the_broken_windows() {
    let b = volume(26, &generate(26));
    garden::check(&b);
    for z in [16, -16] {
        for x in -1..=1 {
            for y in 64..=65 {
                assert_eq!(b.get([x, y, z]), AIR);
            }
        }
        for y in [66, 71] {
            let bays = [6, 12, 17, 20];
            assert!(bays.iter().any(|&x| b.get([-x, y, z]) == AIR));
            assert!(
                bays.iter()
                    .any(|&x| b.get([x, y, z + z.signum()]).contains("spruce_slab"))
            );
        }
    }
}

#[test]
fn the_same_seed_is_the_same_playable_revision() -> crate::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let profile = ValidationProfile::vanilla(store.blobs().put(b"runtime")?);
    let maps = MapStore::new(store);
    let map = generate(u64::MAX);
    let id = maps.stage_platform(&map)?.id();
    assert_eq!(id, maps.stage_platform(&generate(u64::MAX))?.id());
    assert_ne!(id, maps.stage_platform(&generate(0))?.id());
    maps.validate_release(id, &profile)?;
    let chunk = maps.chunk(
        id,
        "minecraft:overworld",
        crate::chunk::ChunkKind::Terrain,
        0,
        1,
    )?;
    let crate::chunk::Chunk::Present(data) = chunk else {
        panic!("missing porch")
    };
    let light = data.sections[&4].block_light.as_ref().unwrap();
    // Three flames on the east porch, then a step towards the garden.
    assert_eq!(light[(256 + 5 * 16 + 5) / 2] >> 4, 9);
    assert_eq!(light[(256 + 6 * 16 + 5) / 2] >> 4, 8);
    let objects = maps.arena_tree(id)?.into_values().collect();
    let (starts, doc) = MapStore::restore_arena_metadata(id, objects, &dir.path().join("arena"))?;
    assert_eq!(doc, map.metadata);
    assert_eq!(starts.len(), 18);
    Ok(())
}
