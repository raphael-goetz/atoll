//! Floor of a lobby whose world brings no map: one layer of blocks under the
//! spawn, written with its light into a private world before the engine opens
//! it. The server still reads a finished map and generates nothing.

use std::{
    fs,
    path::Path,
    sync::{PoisonError, atomic::Ordering},
};

use pumpkin_config::BasicConfiguration;
use pumpkin_data::{Block, biome::Biome, dimension::Dimension};
use pumpkin_util::world_seed::Seed;
use pumpkin_world::{
    chunk::{
        ChunkData,
        format::{LightContainer, anvil::REGION_SIZE, pump::PumpFile},
        io::RegionFile,
        palette::{BiomePalette, BlockPalette},
    },
    chunk_system::ChunkPos,
    level::Level,
};

use crate::{EngineError, WorldKind, setup_error, world};

/// Blocks from the center to each side. The platform is 9 by 9.
const RADIUS: i32 = 4;

/// Write the platform under `spawn` into `root`, a world without any chunk.
/// An empty directory becomes an empty world first.
pub(crate) fn publish(root: &Path, seed: Seed, spawn: [i32; 3]) -> Result<(), EngineError> {
    let basic = BasicConfiguration {
        seed,
        ..Default::default()
    };
    world::prepare(root, &basic, WorldKind::Void)?;
    let [x, y, z] = spawn;
    if y <= Dimension::OVERWORLD.min_y {
        tracing::warn!(y, "The lobby spawn is too low for a floor under it");
        return Ok(());
    }
    let folder = Level::dimension_folder(root, &Dimension::OVERWORLD).join("region");
    fs::create_dir_all(&folder)?;
    let chunks = |center: i32| {
        (center - RADIUS).div_euclid(BlockPalette::SIZE as i32)
            ..=(center + RADIUS).div_euclid(BlockPalette::SIZE as i32)
    };
    let size = REGION_SIZE as i32;
    for chunk_x in chunks(x) {
        for chunk_z in chunks(z) {
            let region = ChunkPos::new(chunk_x.div_euclid(size), chunk_z.div_euclid(size));
            let index = chunk_x.rem_euclid(size) + chunk_z.rem_euclid(size) * size;
            let payload = chunk(chunk_x, chunk_z, spawn)
                .internal_to_pump_bytes()
                .map_err(setup_error)?;
            let path = folder.join(PumpFile::file_name(region));
            let mut file = PumpFile::open(&path, region).map_err(setup_error)?;
            file.stage_chunk(
                index as usize,
                PumpFile::encode_chunk(payload, &()).map_err(setup_error)?,
            );
            file.flush(false)?;
        }
    }
    Ok(())
}

/// One chunk of the empty world with its part of the platform. Biome and light
/// match the air that the engine supplies for every other chunk.
fn chunk(chunk_x: i32, chunk_z: i32, [x, y, z]: [i32; 3]) -> ChunkData {
    let dimension = Dimension::OVERWORLD;
    let count = dimension.height as usize / BlockPalette::SIZE;
    let mut chunk = ChunkData::empty(chunk_x, chunk_z);
    chunk
        .section
        .biome_sections
        .get_mut()
        .unwrap_or_else(PoisonError::into_inner)
        .fill(BiomePalette::Homogeneous(Biome::THE_VOID.id));
    let mut sky = vec![LightContainer::Empty(15); count].into_boxed_slice();
    let floor = (y - 1 - dimension.min_y) as usize;
    for local_z in 0..BlockPalette::SIZE {
        for local_x in 0..BlockPalette::SIZE {
            let away = (chunk_x * 16 + local_x as i32 - x)
                .abs()
                .max((chunk_z * 16 + local_z as i32 - z).abs());
            if away > RADIUS {
                continue;
            }
            chunk.set_block_absolute_y(local_x, y - 1, local_z, Block::STONE.default_state.id);
            // Daylight reaches the shadow from the nearest open column and
            // loses one level for each block on the way.
            let shadow = 15 - (RADIUS + 1 - away) as u8;
            for level in 0..=floor {
                let light = if level == floor { 0 } else { shadow };
                sky[level / 16].set(local_x, level % 16, local_z, light);
            }
        }
    }
    let light = chunk
        .light_engine
        .get_mut()
        .unwrap_or_else(PoisonError::into_inner);
    light.sky_light = sky;
    light.block_light = vec![LightContainer::Empty(0); count].into_boxed_slice();
    chunk.light_populated.store(true, Ordering::Relaxed);
    chunk
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lighting::{Coverage, validate_snapshot};

    type Result = std::result::Result<(), Box<dyn std::error::Error>>;

    // Spawns in the middle of a chunk, across chunk and region borders, and at
    // both ends of the height range. The lobby's own check covers the light.
    #[test]
    fn a_lit_layer_of_81_blocks_lies_under_the_spawn() -> Result {
        for spawn in [
            [0, 64, 0],
            [8, 64, 8],
            [-512, 100, 511],
            [3, -63, -5],
            [3, 318, -5],
        ] {
            let root = tempfile::tempdir()?;
            publish(root.path(), Seed(7), spawn)?;
            assert_eq!(validate_snapshot(root.path(), spawn)?, Coverage::Spawn);

            let [x, y, z] = spawn;
            let mut blocks = 0;
            for chunk_x in x.div_euclid(16) - 1..=x.div_euclid(16) + 1 {
                for chunk_z in z.div_euclid(16) - 1..=z.div_euclid(16) + 1 {
                    let chunk = chunk(chunk_x, chunk_z, spawn);
                    for column in 0..256_i32 {
                        let (local_x, local_z) = (column % 16, column / 16);
                        let near = (chunk_x * 16 + local_x - x).abs() <= 4
                            && (chunk_z * 16 + local_z - z).abs() <= 4;
                        for height in -64..320 {
                            let state = chunk
                                .section
                                .get_block_absolute_y(local_x as usize, height, local_z as usize)
                                .ok_or("no block")?;
                            let floor = near && height == y - 1;
                            assert_eq!(state == Block::STONE.default_state.id, floor);
                            assert_eq!(state.to_state().is_air(), !floor);
                            blocks += u32::from(floor);
                        }
                    }
                }
            }
            assert_eq!(blocks, 81);
        }
        Ok(())
    }

    #[test]
    fn a_spawn_on_the_lowest_layer_has_no_room_for_a_floor() -> Result {
        let root = tempfile::tempdir()?;
        publish(root.path(), Seed(7), [0, -64, 0])?;
        assert_eq!(
            validate_snapshot(root.path(), [0, -64, 0])?,
            Coverage::Empty
        );
        Ok(())
    }
}
