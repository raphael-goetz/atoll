mod forecourt;
mod garden;
mod light;
mod registry;
mod walk;

use atoll_store::{Storage as _, Store};
use std::collections::{BTreeSet, HashSet};

use super::{AIR, Build, MIN, Platform, Point, SIDE, generate};
use crate::{MapStore, Position, ValidationProfile};

fn position(p: &Position) -> Point {
    p.xyz.map(|n| n.floor() as i32)
}

// Reconstruct the consumer's volume, including omissions in run encoding.
fn volume(seed: u64, map: &Platform) -> Build {
    let front = map.blocks.iter().map(|c| c.max[2]).max().unwrap();
    let mut b = Build::through(seed, front);
    b.metadata = map.metadata.clone();
    for c in &map.blocks {
        b.fill(c.min, c.max, c.block);
    }
    b
}

fn coordinates(b: &Build, i: usize) -> Point {
    [
        MIN[0] + (i % SIDE) as i32,
        MIN[1] + (i / (SIDE * b.depth)) as i32,
        MIN[2] + (i / SIDE % b.depth) as i32,
    ]
}

// Check face connectivity to the stone bed, including the upper branches,
// roof trim and suspended lights.
fn supported(b: &Build) -> usize {
    let mut seen = vec![false; b.grid.len()];
    let mut stack = vec![b.index([MIN[0], 63, MIN[2]])];
    let layer = SIDE * b.depth;
    let mut count = 0;
    while let Some(i) = stack.pop() {
        if seen[i] || b.grid[i] == AIR {
            continue;
        }
        seen[i] = true;
        count += 1;
        let mut visit = |j: usize| {
            if !seen[j] {
                stack.push(j);
            }
        };
        let row = i / SIDE;
        if !i.is_multiple_of(SIDE) {
            visit(i - 1);
        }
        if i % SIDE != SIDE - 1 {
            visit(i + 1);
        }
        if !row.is_multiple_of(b.depth) {
            visit(i - SIDE);
        }
        if row % b.depth != b.depth - 1 {
            visit(i + SIDE);
        }
        if i >= layer {
            visit(i - layer);
        }
        if i + layer < b.grid.len() {
            visit(i + layer);
        }
    }
    if let Some((i, block)) = b
        .grid
        .iter()
        .enumerate()
        .find(|&(i, &block)| block != AIR && !seen[i])
    {
        panic!(
            "seed {}: floating {block} at {:?}",
            b.seed,
            coordinates(b, i)
        );
    }
    count
}

fn fixtures(b: &Build) {
    let m = &b.metadata;
    let count = |prefix: &str| m.markers.keys().filter(|id| id.starts_with(prefix)).count();
    assert_eq!(m.players.min, 1);
    assert_eq!(count("ghost_"), 10);
    assert_eq!(count("haunted_"), 16);
    assert_eq!(count("risk_"), 2);
    assert_eq!(count("hide_"), 16);
    assert_eq!(count("key_") + count("exit_"), 0);
    assert!(m.regions.is_empty());
    assert_eq!(count("lock_"), 32);
    assert_eq!(count("candle_"), 24);
    assert!(count("door_") <= 24);
    assert!(count("lamp_") <= 160);
    assert!(count("lobby_camera_") >= 4);
    for kind in [
        "candle_",
        "lamp_",
        "door_",
        "sound_cellar_",
        "sound_outside_",
        "sound_upstairs_",
    ] {
        assert!(count(kind) > 0, "no {kind}");
    }
    let path = &m.paths["lobby_camera"];
    assert_eq!(path.len(), count("lobby_camera_"));
    for (i, p) in path.iter().enumerate() {
        let [x, _, z] = position(p);
        assert_eq!(
            position(&m.markers[&format!("lobby_camera_{}", i + 1)].position),
            [x, 64, z]
        );
    }
    for pair in path.windows(2) {
        let [from, to] = [&pair[0].xyz, &pair[1].xyz];
        assert!(from[1] > to[1] && from[2] > to[2]);
        for i in 0..=32 {
            let t = f64::from(i) / 32.0;
            let p = std::array::from_fn(|k| (from[k] + (to[k] - from[k]) * t).floor() as i32);
            assert_eq!(b.get(p), AIR, "obstructed camera path at {p:?}");
        }
    }

    let mut targets = HashSet::new();
    let mut doors = HashSet::new();
    for (id, o) in &m.objectives {
        let [x, y, z] = position(&o.position);
        let [u, v, w] = position(&m.markers[id].position);
        let block = b.get([x, y, z]);
        assert!(targets.insert([x, y, z]), "two fixtures at {x},{y},{z}");
        match o.kind.as_str() {
            "lock" => {
                assert_eq!(y, v + 1);
                assert_eq!((x - u).abs() + (z - w).abs(), 1);
                assert_ne!(block, AIR);
                assert_ne!(b.get([x, y - 1, z]), AIR);
            }
            "lamp" => assert_eq!(block, "minecraft:redstone_lamp[lit=false]"),
            "candle" | "lantern" => {
                assert!(block.contains(&o.kind), "wrong fixture at {id}");
                let rest = if block.contains("hanging=true") {
                    1
                } else {
                    -1
                };
                assert_ne!(b.get([x, y + rest, z]), AIR, "missing support for {id}");
            }
            "door" => {
                assert!(block.contains("_door[") && block.contains("half=lower"));
                let dx = i32::from(block.contains("facing=south"));
                for side in 0..=1 {
                    for dy in 0..=1 {
                        let p = [x + dx * side, y + dy, z + (1 - dx) * side];
                        let leaf = b.get(p);
                        assert!(doors.insert(p));
                        assert!(
                            leaf.contains("open=true") && leaf.contains("_door["),
                            "{id} at {p:?}"
                        );
                    }
                }
            }
            _ => panic!("unexpected fixture {id}"),
        }
    }
    for (i, &state) in b.grid.iter().enumerate() {
        if state == AIR {
            continue;
        }
        if state.contains("_door[") {
            assert!(
                doors.contains(&coordinates(b, i)),
                "unmarked door at {:?}",
                coordinates(b, i)
            );
        }
        if state.contains("candle[") || state.contains("lantern[") || state.contains("lamp[") {
            assert!(
                targets.contains(&coordinates(b, i)),
                "unmarked {state} at {:?}",
                coordinates(b, i)
            );
        }
    }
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
    assert_eq!(maps.verify(id)?.id(), id);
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
    let lit = b"\x01\0\x09isLightOn\x01";
    assert!(data.nbt.windows(lit.len()).any(|tag| tag == lit));
    assert!(
        data.sections
            .values()
            .any(|section| section.sky_light.is_some())
    );
    let light = data.sections[&4].block_light.as_ref().unwrap();
    // Three flames on the east porch, then a step towards the garden.
    assert_eq!(light[(256 + 5 * 16 + 5) / 2] >> 4, 9);
    assert_eq!(light[(256 + 6 * 16 + 5) / 2] >> 4, 8);
    let objects = maps.arena_tree(id)?.into_values().collect();
    let arena = dir.path().join("arena");
    let (starts, doc) = MapStore::restore_arena_metadata(id, objects, &arena)?;
    assert!(arena.join(crate::tree::GENERATOR_SETTINGS).is_file());
    assert_eq!(doc, map.metadata);
    assert_eq!(starts.len(), 16 + 10);
    for i in 4..=10 {
        let id = format!("ghost_{i}");
        let at = position(&doc.markers[&id].position);
        assert!(starts.contains(&at), "missing outer return {id}");
        assert_eq!(position(&doc.spawns[&id].position), at);
    }
    // Even at the largest 32-block return radius a player can cover
    // just one corner. Verify the geometry from the restored starts.
    for i in 7..=10 {
        let [x, _, z] = position(&doc.spawns[&format!("ghost_{i}")].position);
        for j in i + 1..=10 {
            let [u, _, w] = position(&doc.spawns[&format!("ghost_{j}")].position);
            assert!((x - u).pow(2) + (z - w).pow(2) > 64 * 64);
        }
    }
    Ok(())
}

#[test]
fn two_hundred_estates_are_walkable_supported_and_small() -> crate::Result<()> {
    let registry = registry::Registry::load();
    let mut checked = HashSet::new();
    let mut solid = HashSet::new();
    let mut variants: [BTreeSet<_>; 5] = Default::default();
    let dir = tempfile::tempdir()?;
    let maps = MapStore::new(Store::open(dir.path())?);
    let mut max_blocks = 0;
    let mut max_bytes = 0;
    for seed in 0..200 {
        let map = generate(seed);
        let b = volume(seed, &map);
        let mut chunks = BTreeSet::new();
        for c in &map.blocks {
            if checked.insert(c.block) && registry.verify(c.block) {
                solid.insert(c.block);
            }
            for x in c.min[0].div_euclid(16)..=c.max[0].div_euclid(16) {
                chunks.insert([x, c.min[2].div_euclid(16)]);
            }
        }
        assert_eq!(chunks.len(), 36);
        for (id, m) in &b.metadata.markers {
            let [x, y, z] = position(&m.position);
            let floor = b.get([x, y - 1, z]);
            assert!(solid.contains(floor), "seed {seed}: {id} stands on {floor}");
        }
        fixtures(&b);
        garden::check(&b);
        walk::check(&b);
        max_blocks = max_blocks.max(supported(&b));
        // Sample actual changed blocks, not just a differing seed field.
        for (samples, (x, y, z)) in variants.iter_mut().zip([
            (4..=34, 64, -37..=-22),
            (-36..=-7, 64, -36..=-22),
            (-21..=21, 66, 16..=16),
            (-7..=-7, 64, 7..=13),
            (11..=16, 70, 7..=7),
        ]) {
            let mut sample = Vec::new();
            for u in x {
                for v in z.clone() {
                    sample.push(b.get([u, y, v]));
                }
            }
            samples.insert(sample);
        }
        let id = maps.stage_platform(&map)?.id();
        max_bytes = max_bytes.max(maps.release_size(id)?);
    }
    assert!(variants.iter().all(|distinct| distinct.len() > 1));
    eprintln!(
        "200 seeds, 36 built chunks, at most {max_blocks} blocks and {max_bytes} release bytes"
    );
    assert!(max_blocks < 80_000);
    assert!(max_bytes < 512 * 1024);
    Ok(())
}
