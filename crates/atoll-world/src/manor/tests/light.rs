//! What a visitor can see, read at eye level from the baked chunks.

use std::collections::BTreeMap;

use super::*;
use crate::chunk::{ChunkData, ChunkKind};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Baked(BTreeMap<[i32; 2], ChunkData>);

impl Baked {
    fn new(maps: &MapStore, map: &Platform) -> Result<Self> {
        let id = maps.stage_platform(map)?.id();
        let mut chunks = BTreeMap::new();
        for x in -2..=1 {
            for z in -1..=0 {
                let chunk = maps.chunk(id, "minecraft:overworld", ChunkKind::Terrain, x, z)?;
                chunks.insert([x, z], chunk.into_data()?);
            }
        }
        Ok(Self(chunks))
    }

    fn at_eye(&self, [x, y, z]: Point) -> u8 {
        let y = y + 1;
        let chunk = &self.0[&[x.div_euclid(16), z.div_euclid(16)]];
        let i = (y.rem_euclid(16) * 256 + z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize;
        let light = chunk
            .sections
            .get(&y.div_euclid(16))
            .and_then(|s| s.block_light.as_ref());
        light.map_or(0, |bytes| bytes[i / 2] >> (i % 2 * 4) & 15)
    }
}

// Seven at eye level counts as readable. Corners may stay dark, but no more
// than a tenth of a floor, and never a lock or a start. The house stays dim
// as well, with at most a third of the tiles at ten or more.
#[test]
fn the_night_is_readable_and_the_lamps_still_make_a_difference() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let maps = MapStore::new(Store::open(dir.path())?);
    for seed in [0, 17] {
        let mut map = generate(seed);
        let b = volume(seed, &map);
        let night = Baked::new(&maps, &map)?;
        for c in &mut map.blocks {
            if c.block == "minecraft:redstone_lamp[lit=false]" {
                c.block = "minecraft:redstone_lamp[lit=true]";
            }
        }
        let day = Baked::new(&maps, &map)?;
        let indoors = |[x, _, z]: Point| x.abs() <= 21 && z.abs() <= 15;
        let mut tiles = walk::tiles(&b);
        tiles.retain(|p| indoors(*p));
        for floor in [60, 64, 70, 74] {
            let sorted = |light: &Baked| {
                let mut levels: Vec<_> = tiles
                    .iter()
                    .filter(|p| p[1] == floor)
                    .map(|p| light.at_eye(*p))
                    .collect();
                levels.sort_unstable();
                levels
            };
            let (dark, lit) = (sorted(&night), sorted(&day));
            let (before, after) = (dark[dark.len() / 2], lit[lit.len() / 2]);
            let black = dark.iter().filter(|n| **n < 3).count();
            let bright = dark.iter().filter(|n| **n >= 10).count();
            eprintln!(
                "seed {seed}, floor {floor}: median {before}, with lamps {after}, {black} of {} tiles below 3, {bright} at 10 or more",
                dark.len()
            );
            assert!(
                before >= 7,
                "seed {seed}: floor {floor} has a median of {before}"
            );
            assert!(
                black * 10 <= dark.len(),
                "seed {seed}: {black} dark tiles on {floor}"
            );
            assert!(
                bright * 3 <= dark.len(),
                "seed {seed}: {bright} bright tiles on {floor}"
            );
            assert!(
                after >= before + 4,
                "seed {seed}: lamps on {floor} only reach {after}"
            );
        }
        for (id, marker) in &b.metadata.markers {
            let p = position(&marker.position);
            if indoors(p)
                && ["lock_", "haunted_", "ghost_"]
                    .iter()
                    .any(|k| id.starts_with(k))
            {
                let light = night.at_eye(p);
                assert!(light >= 7, "seed {seed}: {id} at {p:?} has light {light}");
            }
        }
        for (room, [x0, z0, x1, z1]) in walk::ROOMS {
            let y = position(&b.metadata.markers[&format!("hide_{room}")].position)[1];
            let [x, z] = [(x0 + x1) / 2, (z0 + z1) / 2];
            let centre = tiles
                .iter()
                .filter(|p| p[1] == y)
                .min_by_key(|p| (p[0] - x).pow(2) + (p[2] - z).pow(2))
                .unwrap();
            let light = night.at_eye(*centre);
            assert!(
                light >= 9,
                "seed {seed}: the middle of {room} has light {light}"
            );
        }
    }
    Ok(())
}
