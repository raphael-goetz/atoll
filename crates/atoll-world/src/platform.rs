//! Small authored worlds made of block cuboids, for example the arena of a
//! game template. The same input always stages the same revision.

pub(crate) mod daylight;
mod light;
pub(crate) mod lobby;

use std::{collections::BTreeMap, io::Write};

use atoll_store::Storage as _;
use flate2::{Compression, GzBuilder};

use crate::{
    ChunkObject, DATA_VERSION, GAME_VERSION, Generator, MapMetadata, MapStore, Prepared,
    RegionIndex, Result,
    chunk::{BlockState, ChunkKind},
    invalid,
    metadata::valid_dimension,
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
    /// Vanilla block state, such as `minecraft:stone` or `minecraft:oak_log[axis=x]`.
    /// The caller chooses names and properties from the pinned game version.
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

pub(crate) fn named(out: &mut Vec<u8>, tag: u8, name: &str) {
    out.push(tag);
    text(out, name);
}

pub(crate) fn int(out: &mut Vec<u8>, name: &str, value: i32) {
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

/// Check the syntax before writing NBT. Registry lookup belongs to the engine.
pub(crate) fn parse_state(literal: &str) -> Option<BlockState> {
    let token = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    };
    if literal.len() > 256 {
        return None;
    }
    let mut properties = BTreeMap::new();
    let name = if let Some((name, fields)) = literal.split_once('[') {
        for field in fields.strip_suffix(']')?.split(',') {
            let (key, value) = field.split_once('=')?;
            if !token(key)
                || !token(value)
                || properties.len() == 16
                || properties
                    .insert(key.to_owned(), value.to_owned())
                    .is_some()
            {
                return None;
            }
        }
        name
    } else {
        literal
    };
    valid_dimension(name).then(|| BlockState {
        name: name.into(),
        properties,
    })
}

/// Indices in the platform's state table, with zero reserved for air.
type Section = Box<[u8; 4096]>;

fn section(out: &mut Vec<u8>, y: i32, blocks: &[u8], states: &[BlockState], light: &ChunkLight) {
    named(out, 1, "Y");
    out.extend((y as i8).to_be_bytes());
    named(out, 10, "block_states");
    // Keep air first and number the remaining states in first-use order,
    // so the four-bit block encoding stays stable for small palettes.
    let mut palette = vec![0u8];
    let mut local = [0u8; 256];
    for &id in blocks {
        let index = &mut local[usize::from(id)];
        if id != 0 && *index == 0 {
            *index = palette.len() as u8;
            palette.push(id);
        }
    }
    named(out, 9, "palette");
    out.push(10);
    out.extend((palette.len() as u32).to_be_bytes());
    for &id in &palette {
        let state = &states[usize::from(id)];
        string(out, "Name", &state.name);
        if !state.properties.is_empty() {
            named(out, 10, "Properties");
            for (key, value) in &state.properties {
                string(out, key, value);
            }
            out.push(0);
        }
        out.push(0);
    }
    if palette.len() > 1 {
        // Java packs whole samples into each long, leaving spare high bits.
        let bits = palette.len().next_power_of_two().ilog2().max(4) as usize;
        let per_word = 64 / bits;
        named(out, 12, "data");
        out.extend((blocks.len().div_ceil(per_word) as u32).to_be_bytes());
        for group in blocks.chunks(per_word) {
            let word = group.iter().rev().fold(0u64, |word, &id| {
                (word << bits) | u64::from(local[usize::from(id)])
            });
            out.extend(word.to_be_bytes());
        }
    }
    out.push(0);
    light_arrays(out, y, light);
    out.push(0);
}

pub(crate) fn light_arrays(out: &mut Vec<u8>, y: i32, light: &ChunkLight) {
    for (name, arrays) in [("BlockLight", &light.block), ("SkyLight", &light.sky)] {
        if let Some(levels) = arrays.get(&y) {
            named(out, 7, name);
            out.extend((levels.len() as u32).to_be_bytes());
            out.extend(levels.iter());
        }
    }
}

fn chunk(
    x: i32,
    z: i32,
    sections: Option<&BTreeMap<i32, Section>>,
    states: &[BlockState],
    light: &ChunkLight,
) -> Vec<u8> {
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
    // Keep an explicit air palette for players above the highest block.
    // The native reader also uses the last Y to size the whole column,
    // including restored open sky. Even void chunks need all 24 sections.
    let above = all.keys().next_back().map_or(0, |y| (y + 1).min(19));
    all.entry(above).or_insert(None);
    all.entry(19).or_insert(None);
    for &y in light.block.keys().chain(light.sky.keys()) {
        all.entry(y).or_insert(None);
    }
    named(&mut nbt, 9, "sections");
    nbt.push(10);
    nbt.extend((all.len() as u32).to_be_bytes());
    for (y, blocks) in all {
        section(
            &mut nbt,
            y,
            blocks.map_or(&[][..], |v| v.as_slice()),
            states,
            light,
        );
    }
    nbt.push(0);
    nbt
}

impl MapStore {
    /// Stage a native world made of `platform.blocks`. Built areas are limited
    /// to 16 × 16 chunks and 255 distinct non-air states. A state may have
    /// up to 16 properties and its complete literal must fit in 256 bytes.
    /// Includes sky and block light for the authored states.
    pub fn stage_platform(&self, platform: &Platform) -> Result<Prepared> {
        self.stage_generated(platform, MARGIN)
    }

    /// Stage a static, fully lit world without a margin of saved empty chunks.
    /// The Lobby distro supplies void outside the built area, with no generator.
    /// The same limits and bake as [Self::stage_platform] apply.
    pub fn stage_lobby(&self, platform: &Platform) -> Result<Prepared> {
        self.stage_generated(platform, 0)
    }

    fn stage_generated(&self, platform: &Platform, margin: i32) -> Result<Prepared> {
        let mut low = [i32::MAX; 2];
        let mut high = [i32::MIN; 2];
        let mut names = BTreeMap::from([("minecraft:air", 0u8)]);
        let mut states = vec![BlockState {
            name: "minecraft:air".into(),
            properties: BTreeMap::new(),
        }];
        for (i, part) in platform.blocks.iter().enumerate() {
            let path = || format!("blocks/{i}");
            if (0..3).any(|axis| part.min[axis] > part.max[axis])
                || part.min[1] < -64
                || part.max[1] > 303
            {
                return Err(invalid(path(), "cuboid corners out of order or height"));
            }
            if let std::collections::btree_map::Entry::Vacant(slot) = names.entry(part.block) {
                let state = parse_state(part.block)
                    .ok_or_else(|| invalid(path(), "invalid block state"))?;
                // Different property orders spell the same game state.
                let id = states
                    .iter()
                    .position(|v| v == &state)
                    .unwrap_or(states.len());
                let index = u8::try_from(id)
                    .map_err(|_| invalid(path(), "provide at most 255 non-air block states"))?;
                slot.insert(index);
                if id == states.len() {
                    states.push(state);
                }
            }
            for (side, axis) in [0, 2].into_iter().enumerate() {
                low[side] = low[side].min(part.min[axis].div_euclid(16));
                high[side] = high[side].max(part.max[axis].div_euclid(16));
            }
        }
        if platform.blocks.is_empty() {
            return Err(invalid("blocks", "provide at least one cuboid"));
        }
        if (0..2).any(|side| i64::from(high[side]) - i64::from(low[side]) >= i64::from(MAX_CHUNKS))
        {
            return Err(invalid("blocks", "the built area exceeds 16 by 16 chunks"));
        }
        let mut chunks: BTreeMap<[i32; 2], BTreeMap<i32, Section>> = BTreeMap::new();
        for part in &platform.blocks {
            let id = names[part.block];
            for x in part.min[0]..=part.max[0] {
                for z in part.min[2]..=part.max[2] {
                    let sections = chunks
                        .entry([x.div_euclid(16), z.div_euclid(16)])
                        .or_default();
                    for y in part.min[1]..=part.max[1] {
                        let section = sections
                            .entry(y.div_euclid(16))
                            .or_insert_with(|| Box::new([0; 4096]));
                        let at = y.rem_euclid(16) * 256 + z.rem_euclid(16) * 16 + x.rem_euclid(16);
                        section[at as usize] = id;
                    }
                }
            }
        }
        let lights = light::bake(&chunks, &states);
        let open = ChunkLight::open();
        let mut regions: BTreeMap<[i32; 2], RegionIndex> = BTreeMap::new();
        for x in low[0] - margin..=high[0] + margin {
            for z in low[1] - margin..=high[1] + margin {
                let nbt = chunk(
                    x,
                    z,
                    chunks.get(&[x, z]),
                    &states,
                    lights.get(&[x, z]).unwrap_or(&open),
                );
                let frame = crate::region::native_frame(&nbt)?;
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
        let world = self.finish(manifest)?;
        lobby::remember_lit(world.id(), None);
        Ok(world)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Position, Spawn, chunk::Chunk};

    #[test]
    fn generated_columns_cover_the_overworld_with_or_without_a_void_margin()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(dir.path())?);
        let platform = Platform {
            blocks: vec![Cuboid {
                min: [0, 63, 0],
                max: [0, 63, 0],
                block: "minecraft:stone",
            }],
            metadata: MapMetadata::default(),
            spawn: [0, 64, 0],
        };
        let lobby = maps.stage_lobby(&platform)?.id();
        let arena = maps.stage_platform(&platform)?.id();
        let chunk = |revision, x| maps.chunk(revision, DIMENSION, ChunkKind::Terrain, x, 0);
        assert_eq!(chunk(lobby, 0)?, chunk(arena, 0)?);
        assert_eq!(chunk(lobby, 1)?, Chunk::Absent);
        for x in [0, 1, MARGIN] {
            let column = chunk(arena, x)?.into_data()?;
            assert_eq!(column.sections.keys().next_back(), Some(&19));
            assert!(column.sections.values().any(|s| s.sky_light.is_some()));
        }
        Ok(())
    }

    #[test]
    fn a_plain_template_keeps_its_four_bit_encoding() -> std::result::Result<(), &'static str> {
        let states = [
            parse_state("minecraft:air").ok_or("air")?,
            parse_state("minecraft:stone").ok_or("stone")?,
        ];
        let mut blocks = [0; 4096];
        for at in [0, 15, 16, 4095] {
            blocks[at] = 1;
        }
        let mut bytes = Vec::new();
        section(&mut bytes, 3, &blocks, &states, &ChunkLight::default());
        let mut expected = b"\x01\0\x01Y\x03\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x02\
            \x08\0\x04Name\0\x0dminecraft:air\0\x08\0\x04Name\0\x0fminecraft:stone\0\
            \x0c\0\x04data\0\0\x01\0"
            .to_vec();
        expected.extend(0x1000_0000_0000_0001_u64.to_be_bytes());
        expected.extend(1_u64.to_be_bytes());
        expected.resize(expected.len() + 253 * 8, 0);
        expected.extend(0x1000_0000_0000_0000_u64.to_be_bytes());
        expected.extend([0, 0]);
        assert_eq!(bytes, expected);
        Ok(())
    }

    #[test]
    fn packed_states_round_trip_across_word_and_palette_boundaries()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut states = vec![parse_state("minecraft:air").ok_or("air")?];
        for instrument in ["harp", "bass", "snare", "hat", "flute", "bell"] {
            for note in 0..25 {
                for powered in [false, true] {
                    let literal = format!(
                        "minecraft:note_block[instrument={instrument},note={note},powered={powered}]"
                    );
                    states.push(parse_state(&literal).ok_or("note block")?);
                }
            }
        }
        for count in [16, 17, 33, 65, 129, 256] {
            // Reverse the order to exercise the local palette remapping.
            let blocks = Box::new(std::array::from_fn(|i| (count - 1 - i % count) as u8));
            let sections = BTreeMap::from([(0, blocks)]);
            let bytes = chunk(
                0,
                0,
                Some(&sections),
                &states[..count],
                &ChunkLight::default(),
            );
            let data = Chunk::decode(bytes, 0, 0, DATA_VERSION, ChunkKind::Terrain).into_data()?;
            let palette = data.sections[&0].blocks.as_ref().ok_or("no blocks")?;
            assert_eq!(palette.entries.len(), count);
            for (i, &id) in sections[&0].iter().enumerate() {
                let block = palette.get((i % 16) as u8, (i / 256) as u8, (i / 16 % 16) as u8);
                assert_eq!(
                    block,
                    Some(&states[usize::from(id)]),
                    "sample {i} of {count} states"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn malformed_states_cannot_be_written_as_palette_names() {
        for state in [
            "minecraft:",
            "minecraft:oak_log[]",
            "minecraft:oak_log[axis=x",
            "minecraft:oak_log[axis=x,axis=z]",
            "minecraft:oak_log[axis=]",
            "minecraft:oak_log[axis=x]foo",
            "minecraft:stone\0",
        ] {
            assert!(parse_state(state).is_none(), "{state}");
        }
        assert!(parse_state(&format!("minecraft:{}", "a".repeat(256))).is_none());
    }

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
