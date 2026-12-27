//! Small authored worlds made of block cuboids, for example the arena of a
//! game template. The same input always stages the same revision.

mod daylight;

use std::{collections::BTreeMap, io::Write};

use atoll_store::Storage as _;
use flate2::{Compression, GzBuilder};
use xxhash_rust::xxh64::xxh64;

use crate::{
    ChunkObject, DATA_VERSION, GAME_VERSION, Generator, MapMetadata, MapStore, Prepared,
    RegionIndex, Result,
    blocks::{self, Light},
    chunk::ChunkKind,
    invalid,
};
use daylight::ChunkLight;

const DIMENSION: &str = "minecraft:overworld";
const PREFIX: &str = "dimensions/minecraft/overworld";
/// Largest side of the built area in chunks.
const MAX_CHUNKS: i32 = 16;
/// Empty chunks around the built area, so that nothing is generated in view.
const MARGIN: i32 = 4;
/// Java level format of the pinned game version.
const LEVEL_FORMAT: i32 = 19_133;

/// Blocks from one corner to the opposite one, both included.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cuboid {
    /// Lowest X, Y and Z.
    pub min: [i32; 3],
    /// Highest X, Y and Z.
    pub max: [i32; 3],
    /// Vanilla block without properties, such as `minecraft:stone`.
    pub block: &'static str,
}

/// An authored world: later cuboids replace earlier ones, all else is air.
#[derive(Clone, Debug)]
pub struct Platform {
    /// What to build.
    pub blocks: Vec<Cuboid>,
    /// Gameplay document of the revision.
    pub metadata: MapMetadata,
    /// World spawn block.
    pub spawn: [i32; 3],
}

fn text(out: &mut Vec<u8>, value: &str) {
    // Callers pass short literals and validated block names.
    out.extend(u16::try_from(value.len()).unwrap_or(u16::MAX).to_be_bytes());
    out.extend(value.as_bytes());
}

fn named(out: &mut Vec<u8>, tag: u8, name: &str) {
    out.push(tag);
    text(out, name);
}

fn int(out: &mut Vec<u8>, name: &str, value: i32) {
    named(out, 3, name);
    out.extend(value.to_be_bytes());
}

fn string(out: &mut Vec<u8>, name: &str, value: &str) {
    named(out, 8, name);
    text(out, value);
}

fn gzip(nbt: &[u8]) -> Result<Vec<u8>> {
    // No time stamp in the header: equal input gives equal bytes.
    let mut file = GzBuilder::new().write(Vec::new(), Compression::default());
    file.write_all(nbt)?;
    Ok(file.finish()?)
}

/// `level.dat` with the pinned versions and a fixed spawn.
fn level(spawn: [i32; 3]) -> Result<Vec<u8>> {
    let mut nbt = b"\x0a\0\0".to_vec();
    named(&mut nbt, 10, "Data");
    int(&mut nbt, "DataVersion", DATA_VERSION);
    int(&mut nbt, "version", LEVEL_FORMAT);
    string(&mut nbt, "LevelName", "platform");
    int(&mut nbt, "SpawnX", spawn[0]);
    int(&mut nbt, "SpawnY", spawn[1]);
    int(&mut nbt, "SpawnZ", spawn[2]);
    // The engine refuses a world without a seed, also one that generates nothing.
    named(&mut nbt, 10, "WorldGenSettings");
    named(&mut nbt, 4, "seed");
    nbt.extend([0; 8]);
    nbt.push(0);
    named(&mut nbt, 10, "Version");
    int(&mut nbt, "Id", DATA_VERSION);
    string(&mut nbt, "Name", GAME_VERSION);
    nbt.extend([0, 0, 0]);
    gzip(&nbt)
}

/// Generator settings of an empty world, in the form that Java writes for a
/// flat world. Without them the engine grows a normal landscape around the
/// stored chunks as soon as somebody looks past them.
pub(crate) fn void_settings() -> Result<Vec<u8>> {
    let mut nbt = b"\x0a\0\0".to_vec();
    int(&mut nbt, "DataVersion", DATA_VERSION);
    named(&mut nbt, 10, "data");
    named(&mut nbt, 4, "seed");
    nbt.extend([0; 8]);
    for flag in ["generate_structures", "bonus_chest"] {
        named(&mut nbt, 1, flag);
        nbt.push(0);
    }
    nbt.extend(void_dimensions());
    nbt.extend([0, 0]);
    gzip(&nbt)
}

/// The dimensions tag alone, so an import can fill in missing settings
/// without replacing the seed or other fields that came with the world.
pub(crate) fn void_dimensions() -> Vec<u8> {
    let mut nbt = Vec::new();
    named(&mut nbt, 10, "dimensions");
    nbt.extend(void_overworld());
    nbt.push(0);
    nbt
}

pub(crate) fn void_overworld() -> Vec<u8> {
    let mut nbt = Vec::new();
    named(&mut nbt, 10, DIMENSION);
    string(&mut nbt, "type", DIMENSION);
    nbt.extend(void_generator());
    nbt.push(0);
    nbt
}

pub(crate) fn void_generator() -> Vec<u8> {
    let mut nbt = Vec::new();
    named(&mut nbt, 10, "generator");
    string(&mut nbt, "type", "minecraft:flat");
    named(&mut nbt, 10, "settings");
    string(&mut nbt, "biome", "minecraft:the_void");
    for flag in ["features", "lakes"] {
        named(&mut nbt, 1, flag);
        nbt.push(0);
    }
    named(&mut nbt, 9, "layers");
    nbt.extend([10, 0, 0, 0, 1]);
    string(&mut nbt, "block", "minecraft:air");
    int(&mut nbt, "height", 1);
    // The layer, the settings and the generator.
    nbt.extend([0; 3]);
    nbt
}

/// Block names of one 16 × 16 × 16 section, `None` for air.
type Section = Box<[Option<&'static str>; 4096]>;

fn section(out: &mut Vec<u8>, y: i32, blocks: Option<&Section>, light: &ChunkLight) {
    named(out, 1, "Y");
    out.extend((y as i8).to_be_bytes());
    named(out, 10, "block_states");
    let mut palette = vec!["minecraft:air"];
    let mut words = [0u64; 256];
    for (at, block) in blocks.iter().flat_map(|b| b.iter()).enumerate() {
        let Some(block) = *block else { continue };
        let index = palette.iter().position(|b| *b == block).unwrap_or_else(|| {
            palette.push(block);
            palette.len() - 1
        });
        words[at / 16] |= (index as u64) << (4 * (at % 16));
    }
    named(out, 9, "palette");
    out.push(10);
    out.extend((palette.len() as u32).to_be_bytes());
    for block in &palette {
        string(out, "Name", block);
        out.push(0);
    }
    if palette.len() > 1 {
        named(out, 12, "data");
        out.extend((words.len() as u32).to_be_bytes());
        for word in words {
            out.extend(word.to_be_bytes());
        }
    }
    out.push(0);
    for (name, arrays) in [("BlockLight", &light.block), ("SkyLight", &light.sky)] {
        if let Some(levels) = arrays.get(&y) {
            named(out, 7, name);
            out.extend((levels.len() as u32).to_be_bytes());
            out.extend(levels.iter());
        }
    }
    out.push(0);
}

fn chunk(x: i32, z: i32, sections: Option<&BTreeMap<i32, Section>>, light: &ChunkLight) -> Vec<u8> {
    let mut nbt = b"\x0a\0\0".to_vec();
    int(&mut nbt, "DataVersion", DATA_VERSION);
    int(&mut nbt, "xPos", x);
    int(&mut nbt, "zPos", z);
    int(&mut nbt, "yPos", -4);
    string(&mut nbt, "Status", "minecraft:full");
    // The engine then keeps the light below instead of computing its own.
    named(&mut nbt, 1, "isLightOn");
    nbt.push(1);
    let mut all: BTreeMap<i32, Option<&Section>> = sections
        .into_iter()
        .flatten()
        .map(|(y, section)| (*y, Some(section)))
        .collect();
    // Players stand in the section above the highest block.
    let above = all.keys().next_back().map_or(0, |y| (y + 1).min(19));
    all.entry(above).or_insert(None);
    for &y in light.block.keys().chain(light.sky.keys()) {
        all.entry(y).or_insert(None);
    }
    named(&mut nbt, 9, "sections");
    nbt.push(10);
    nbt.extend((all.len() as u32).to_be_bytes());
    for (y, blocks) in all {
        section(&mut nbt, y, blocks, light);
    }
    nbt.push(0);
    nbt
}

impl MapStore {
    /// Stage a native world made of `platform.blocks`. Built areas are limited
    /// to 16 × 16 chunks and 15 different blocks.
    pub fn stage_platform(&self, platform: &Platform) -> Result<Prepared> {
        let mut low = [i32::MAX; 2];
        let mut high = [i32::MIN; 2];
        let mut names = std::collections::BTreeSet::new();
        for (i, part) in platform.blocks.iter().enumerate() {
            let path = || format!("blocks/{i}");
            if (0..3).any(|axis| part.min[axis] > part.max[axis])
                || part.min[1] < -64
                || part.max[1] > 303
            {
                return Err(invalid(path(), "cuboid corners out of order or height"));
            }
            names.insert(part.block);
            for (side, axis) in [0, 2].into_iter().enumerate() {
                low[side] = low[side].min(part.min[axis].div_euclid(16));
                high[side] = high[side].max(part.max[axis].div_euclid(16));
            }
        }
        if platform.blocks.is_empty() || names.len() > 15 {
            return Err(invalid("blocks", "provide 1 to 15 kinds of blocks"));
        }
        if (0..2).any(|side| i64::from(high[side]) - i64::from(low[side]) >= i64::from(MAX_CHUNKS))
        {
            return Err(invalid("blocks", "the built area exceeds 16 by 16 chunks"));
        }
        let mut chunks: BTreeMap<[i32; 2], BTreeMap<i32, Section>> = BTreeMap::new();
        for part in &platform.blocks {
            for x in part.min[0]..=part.max[0] {
                for z in part.min[2]..=part.max[2] {
                    let sections = chunks
                        .entry([x.div_euclid(16), z.div_euclid(16)])
                        .or_default();
                    for y in part.min[1]..=part.max[1] {
                        let section = sections
                            .entry(y.div_euclid(16))
                            .or_insert_with(|| Box::new([None; 4096]));
                        let at = y.rem_euclid(16) * 256 + z.rem_euclid(16) * 16 + x.rem_euclid(16);
                        section[at as usize] = Some(part.block);
                    }
                }
            }
        }
        let lights = daylight::bake(&chunks, |block| {
            block
                .and_then(blocks::block)
                .map_or_else(Light::default, |block| block.light(|_| None))
        });
        let open = ChunkLight::open();
        let mut regions: BTreeMap<[i32; 2], RegionIndex> = BTreeMap::new();
        for x in low[0] - MARGIN..=high[0] + MARGIN {
            for z in low[1] - MARGIN..=high[1] + MARGIN {
                let nbt = chunk(
                    x,
                    z,
                    chunks.get(&[x, z]),
                    lights.get(&[x, z]).unwrap_or(&open),
                );
                let mut frame = (nbt.len() as u32).to_be_bytes().to_vec();
                frame.extend(xxh64(&nbt, 0).to_be_bytes());
                frame.extend(
                    zrip::compress(&nbt, 1)
                        .map_err(|_| invalid("blocks", "cannot compress a chunk"))?,
                );
                let region = [x.div_euclid(32), z.div_euclid(32)];
                let slot = (x.rem_euclid(32) + 32 * z.rem_euclid(32)) as u16;
                regions
                    .entry(region)
                    .or_insert_with(|| RegionIndex {
                        dimension: DIMENSION.into(),
                        kind: ChunkKind::Terrain,
                        native: true,
                        region,
                        slots: BTreeMap::new(),
                    })
                    .slots
                    .insert(
                        slot,
                        ChunkObject {
                            blob: self.store.blobs().put(&frame)?,
                            compression: 0,
                            external: false,
                            timestamp: 0,
                        },
                    );
            }
        }
        platform.metadata.validate()?;
        let mut manifest = self.manifest(self.stage_new(Generator::Void)?.id())?;
        manifest.generator = None;
        manifest.metadata = self.put(&platform.metadata)?;
        for ([x, z], index) in regions {
            manifest
                .regions
                .insert(format!("{PREFIX}/region/r.{x}.{z}.pump"), self.put(&index)?);
        }
        manifest.files.insert(
            "level.dat".into(),
            self.store.blobs().put(&level(platform.spawn)?)?,
        );
        manifest.files.insert(
            crate::tree::GENERATOR_SETTINGS.into(),
            self.store.blobs().put(&void_settings()?)?,
        );
        self.finish(manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Position, Spawn};

    #[test]
    fn a_node_restores_the_delivery_of_an_authored_world()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(dir.path().join("store"))?);
        let mut metadata = MapMetadata::default();
        let position = Position {
            dimension: DIMENSION.into(),
            xyz: [0.5, 64.0, 0.5],
        };
        let start = Spawn {
            position,
            yaw: 0.0,
            pitch: 0.0,
            purpose: "start".into(),
            team: None,
        };
        metadata.spawns.insert("spawn".into(), start);
        let platform = Platform {
            blocks: vec![Cuboid {
                min: [-20, 63, -20],
                max: [20, 63, 20],
                block: "minecraft:stone",
            }],
            metadata,
            spawn: [0, 64, 0],
        };
        let revision = maps.stage_platform(&platform)?.id();
        // An empty store takes the world inside the transaction that names it.
        let store = atoll_store::Store::open(dir.path().join("other"))?;
        let other = MapStore::new(store.clone());
        let world = maps.portable(&maps.verify(revision)?)?;
        let kept = store.write(|tx| {
            other
                .keep(tx, &world)
                .and_then(|kept| kept.check(tx).map(|()| kept.id()))
                .map_err(atoll_store::Error::from)
        })?;
        assert_eq!(kept, revision);
        let maps = other;
        let objects = maps.arena_tree(revision)?.into_values().collect();
        let world = dir.path().join("world");
        let (spawns, _) = MapStore::restore_arena(revision, objects, &world)?;
        assert_eq!(spawns, [[0, 64, 0]]);
        assert!(world.join("level.dat").is_file());
        Ok(())
    }
}
