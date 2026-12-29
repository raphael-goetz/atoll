use std::collections::{BTreeMap, BTreeSet};

use super::{AIR, Build, position, registry::Registry, supported, volume};
use crate::{GameField, MapStore, RegionShape, ValidationProfile, manor::forecourt};
use atoll_store::{Storage as _, Store};

#[test]
fn the_road_leads_to_the_same_estate() -> crate::Result<()> {
    let seed = u64::MAX;
    let map = forecourt(seed);
    let same = forecourt(seed);
    assert_eq!(map.blocks, same.blocks);
    assert_eq!(map.metadata, same.metadata);
    assert_ne!(map.blocks, forecourt(0).blocks);
    let lobby = volume(seed, &map);
    let house = volume(seed, &crate::manor::generate(seed));
    // The broken shingles, clock and tower are the ones in this match. Its
    // locks and lights belong to the round, and the lobby has none of them.
    let fixtures: BTreeSet<_> = house
        .metadata
        .objectives
        .values()
        .map(|o| position(&o.position))
        .collect();
    for y in 74..=99 {
        for z in -18..=18 {
            for x in -24..=24 {
                let p = [x, y, z];
                let block = house.get(p);
                if block != AIR
                    && !fixtures.contains(&p)
                    && (x.abs() >= 22 || z.abs() >= 16 || y >= 89)
                {
                    assert_eq!(lobby.get(p), block, "different roof at {p:?}");
                }
            }
        }
    }
    assert_eq!(lobby.get([0, 69, 0]), AIR);
    assert_eq!(map.metadata.fields["lobby_time"], GameField::Integer(18000));
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let profile = ValidationProfile::vanilla(store.blobs().put(b"runtime")?);
    let maps = MapStore::new(store);
    let revision = maps.stage_lobby(&map)?.id();
    // Include saved void as well as solid terrain in the delivered footprint.
    let mut chunks = BTreeSet::new();
    for &id in maps.manifest(revision)?.regions.values() {
        let index = maps.index(id)?;
        for &slot in index.slots.keys() {
            chunks.insert(index.coordinates(slot)?);
        }
    }
    let expected = (-3..=2).flat_map(|x| (-3..=4).map(move |z| [x, z]));
    assert_eq!(chunks, expected.collect::<BTreeSet<_>>());
    maps.validate_release(revision, &profile)
}

#[test]
fn arrivals_can_reach_every_grave_and_cannot_walk_out() -> crate::Result<()> {
    let registry = Registry::load();
    let mut states = BTreeMap::new();
    for seed in 0..32 {
        let map = forecourt(seed);
        let b = volume(seed, &map);
        b.metadata.validate()?;
        supported(&b);
        for c in &map.blocks {
            let emission = states
                .entry(c.block)
                .or_insert_with(|| registry.inspect(c.block))
                .1;
            for axis in [0, 2] {
                assert!(c.min[axis].div_euclid(16) >= -3 && c.max[axis].div_euclid(16) <= 4);
            }
            if emission > 0 {
                assert_eq!(c.min, c.max);
                assert!(matches!(c.min, [12, 71, 15] | [3, 65, 42]));
            }
        }
        let solid = |p| states[b.get(p)].2;
        for x in -20..=20 {
            for z in 39..=64 {
                // Even the freshly dug grave has a solid, transparent cover.
                assert!(solid([x, 63, z]), "hole at {x},{z}");
                if z == 39 {
                    for y in 64..=66 {
                        let p = [x, y, z];
                        assert!(
                            solid(p)
                                || b.get(p)
                                    == "minecraft:iron_bars[east=true,north=false,south=false,waterlogged=false,west=true]",
                            "open gate at {p:?}"
                        );
                    }
                    assert!(solid([x, 70, z]));
                } else if x.abs() == 20 || z == 64 {
                    for y in [64, 65, 68, 69, 70] {
                        assert!(solid([x, y, z]), "open wall at {x},{y},{z}");
                    }
                }
            }
        }

        // Walk from the primary arrival without jumping or squeezing.
        let mut reached = BTreeSet::new();
        let mut todo = vec![map.spawn];
        while let Some([x, y, z]) = todo.pop() {
            if b.get([x, y, z]) != AIR || b.get([x, y + 1, z]) != AIR || !reached.insert([x, y, z])
            {
                continue;
            }
            assert!((-19..=19).contains(&x) && (40..=63).contains(&z));
            todo.extend([[x - 1, y, z], [x + 1, y, z], [x, y, z - 1], [x, y, z + 1]]);
        }
        let m = &b.metadata;
        assert_eq!(m.spawns.len(), 16);
        let mut starts = BTreeSet::new();
        for spawn in m.spawns.values() {
            let p = position(&spawn.position);
            assert!(reached.contains(&p) && starts.insert(p));
            let [x, _, z] = spawn.position.xyz;
            let yaw = f64::from(spawn.yaw).to_radians();
            assert!(yaw.cos() < 0.0);
            let aim = x - (39.5 - z) * yaw.tan();
            assert!((aim - 0.5).abs() < 0.05, "missed gate from {p:?}");
        }
        assert_eq!(m.objectives.len(), 5);
        for i in 1..=5 {
            let id = format!("grave_{i}");
            let o = &m.objectives[&id];
            assert_eq!(o.kind, "grave");
            let p = position(&o.position);
            assert!(solid(p));
            let stand = position(&m.markers[&id].position);
            assert_eq!(stand, [p[0], 64, p[2] + 2]);
            assert!(reached.contains(&stand));
        }
        for id in ["caretaker", "hut", "gate"] {
            assert!(reached.contains(&position(&m.markers[id].position)));
        }
        assert!(m.regions.contains_key("gate"));
        let RegionShape::Cuboid { bounds } = m.regions["window"].shape else {
            panic!("expected a window box");
        };
        assert_eq!((bounds.min, bounds.max), ([12, 70, 16], [12, 72, 16]));
        assert_eq!(states[b.get([12, 71, 15])].1, 15);
        for y in 70..=72 {
            assert_eq!(b.get([12, y, 16]), "minecraft:orange_stained_glass");
            assert_eq!(b.get([12, y, 17]), AIR);
        }
        check_flight(&b);
    }
    Ok(())
}

fn check_flight(b: &Build) {
    let path = &b.metadata.paths["lobby_camera"];
    assert_eq!(path.len(), 8);
    assert_eq!(path[7].xyz, [12.5, 71.5, 19.5]);
    for pair in path.windows(2) {
        let (from, to) = (pair[0].xyz, pair[1].xyz);
        for i in 0..=64 {
            let t = f64::from(i) / 64.0;
            let p = std::array::from_fn(|k| (from[k] + (to[k] - from[k]) * t).floor() as i32);
            assert_eq!(b.get(p), AIR, "blocked flight at {p:?}");
        }
    }
}
