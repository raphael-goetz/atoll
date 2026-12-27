//! Complete the light of a pinned match before admission. Only immutable
//! terrain is an input. Every centre can be solved independently.

use crate::ProtoChunk;
use crate::chunk::ChunkData;
use crate::chunk::format::LightContainer;
use crate::chunk::io::run_cpu;
use crate::chunk::palette::BlockPalette;
use crate::chunk_system::{Cache, Chunk, ChunkPos};
use crate::level::{ChunkRequestError, Level, SyncChunk};
use crate::lighting::{LightEngine, SkyLightHeightMigration};
use std::sync::{Arc, PoisonError, atomic::Ordering::Relaxed};

type Area = [Option<SyncChunk>; 9];

fn dark(layer: &LightContainer) -> bool {
    match layer {
        LightContainer::Empty(level) => *level == 0,
        LightContainer::Full(data) => data.iter().all(|&b| b == 0),
    }
}

/// Complex block light alone is not evidence that the sky pass ran. A
/// marked, populated overworld chunk may legitimately have no emitters.
fn locally_complete(chunk: &ChunkData) -> bool {
    if !chunk.light_populated.load(Relaxed) {
        return false;
    }
    let light = chunk
        .light_engine
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    chunk.section.with_blocks(|sections| {
        if light.sky_light.len() != sections.len() || light.block_light.len() != sections.len() {
            return false;
        }
        // The native reader expands absent layers to uniform zero. A fully
        // open top cell must still see the sky, including on short imports.
        if let (Some(top), Some(sky)) = (sections.last(), light.sky_light.last())
            && sky.uniform_level() != Some(15)
            && (0..256).any(|i| {
                top.get(i % 16, 15, i / 16).to_state().is_air() && sky.get(i % 16, 15, i / 16) != 15
            })
        {
            return false;
        }
        for (index, blocks) in sections.iter().enumerate().rev() {
            // A palette can retain a removed emitter. Check the actual cells before
            // discarding a complete bake, including partially written arrays.
            if blocks.max_luminance() > 0
                && (0..4096).any(|i| {
                    let (x, y, z) = (i % 16, i / 256, (i / 16) % 16);
                    blocks.get(x, y, z).to_state().luminance > light.block_light[index].get(x, y, z)
                })
            {
                return false;
            }
        }
        true
    })
}

/// A missing array and an intentionally dark layer have the same encoding.
/// Sky can enter from a neighbouring column at any height. Block light can
/// reach only the source section or one above or below it, even diagonally.
fn could_have_spill(chunk: &ChunkData, area: &Area) -> bool {
    let light = chunk
        .light_engine
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if light.sky_light.iter().any(dark) {
        return true;
    }
    let near_dark = |source: &ChunkData| {
        source.section.with_blocks(|blocks| {
            blocks.iter().enumerate().any(|(i, palette)| {
                if palette.max_luminance() == 0 {
                    return false;
                }
                source.section.min_y != chunk.section.min_y
                    || (i.saturating_sub(1)..=i + 1)
                        .any(|n| light.block_light.get(n).is_some_and(dark))
            })
        })
    };
    area.iter().flatten().any(|source| near_dark(source))
}

impl Level {
    /// Called once after all tickets are loaded and before any players or
    /// game actions are admitted. A false flag denotes a gap or the air ring.
    pub async fn prepare_match_light(
        self: &Arc<Self>,
        terrain: Vec<(ChunkPos, bool)>,
    ) -> Result<(), ChunkRequestError> {
        for (pos, stored) in terrain {
            let level = Arc::clone(self);
            run_cpu(&self.executors, move || {
                let area: Area = std::array::from_fn(|i| {
                    let pos = pos.add_raw((i / 3) as i32 - 1, (i % 3) as i32 - 1);
                    level.read_chunk_sync(&pos, Arc::clone)
                });
                let chunk = area[4].as_deref().ok_or(ChunkRequestError::Unavailable)?;
                let force = !locally_complete(chunk);
                let repaired = (force || could_have_spill(chunk, &area))
                    && initialize(&level, chunk, &area, force);
                if stored && repaired {
                    level.work.stored_relights.fetch_add(1, Relaxed);
                }
                Ok::<_, ChunkRequestError>(())
            })
            .await
            .map_err(|_| ChunkRequestError::Unavailable)??;
        }
        Ok(())
    }
}

fn initialize(level: &Level, chunk: &ChunkData, area: &Area, force: bool) -> bool {
    let generator = level.world_gen.load();
    let sky = generator.dimension().has_skylight;
    let mut cache = Cache::new(chunk.x - 1, chunk.z - 1, 3);
    for (i, source) in area.iter().enumerate() {
        let x = chunk.x + (i / 3) as i32 - 1;
        let z = chunk.z + (i % 3) as i32 - 1;
        let mut proto = Box::new(ProtoChunk::new(x, z, &generator));
        if let Some(source) = source {
            proto.copy_sections_from(&source.section);
            proto.recompute_heightmaps_from_blocks();
        }
        if sky {
            let above = proto.flat_block_map.len().div_ceil(BlockPalette::VOLUME);
            proto.light.sky_light[above..].fill(LightContainer::Empty(15));
        }
        cache.chunks.push(Chunk::Proto(proto));
    }
    LightEngine::new().light_stored(&mut cache, sky);
    let center = cache.chunks[4].get_proto_chunk_mut();
    let light = std::mem::take(&mut center.light);
    let mut saved = chunk
        .light_engine
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // Keep an intact bake byte for byte. Only replace an ambiguous layer
    // when the private flood actually brings light into the darkness.
    if !force
        && !saved
            .block_light
            .iter()
            .chain(saved.sky_light.iter())
            .zip(light.block_light.iter().chain(light.sky_light.iter()))
            .any(|(old, new)| dark(old) && !dark(new))
    {
        return false;
    }
    *saved = light;
    drop(saved);
    SkyLightHeightMigration::discard_persisted(chunk);
    chunk.light_populated.store(true, Relaxed);
    true
}
