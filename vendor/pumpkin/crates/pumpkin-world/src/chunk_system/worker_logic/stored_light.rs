//! Lighting for a disposable level without a terrain generation stage.
//! No tickets or recursive scheduler work: read at most eight neighbours
//! through the same file manager and run one pass on the compute pool.

use crate::ProtoChunk;
use crate::chunk::ChunkData;
use crate::chunk::format::LightContainer;
use crate::chunk::io::{FileIO, LoadedData};
use crate::chunk::palette::BlockPalette;
use crate::chunk_system::{Cache, Chunk, ChunkPos, HashMapType};
use crate::level::{Level, SyncChunk};
use crate::lighting::{LightEngine, SkyLightHeightMigration};
use pumpkin_data::chunk::ChunkStatus;
use std::sync::{Arc, PoisonError, atomic::Ordering::Relaxed};

type Rim = HashMapType<ChunkPos, SyncChunk>;

/// Complex block light alone is not evidence that the sky pass ran. A
/// marked, populated overworld chunk may legitimately have no emitters.
pub(super) fn complete(chunk: &ChunkData) -> bool {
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
        let mut open = true;
        for (index, blocks) in sections.iter().enumerate().rev() {
            open &= blocks.non_air_block_count() == 0;
            if open && light.sky_light[index].uniform_level() == Some(0) {
                return false;
            }
            if light.block_light[index].uniform_level() == Some(0) && blocks.max_luminance() > 0 {
                return false;
            }
        }
        true
    })
}

pub(super) async fn neighbours(level: &Level, center: ChunkPos) -> Result<Rim, Box<str>> {
    let mut rim = Rim::default();
    let mut missing = Vec::with_capacity(8);
    for dx in -1..=1 {
        for dz in -1..=1 {
            let pos = center.add_raw(dx, dz);
            if pos == center {
                continue;
            }
            if let Some(chunk) = level
                .read_chunk_sync(&pos, Arc::clone)
                .or_else(|| level.kept_chunk(&pos))
            {
                rim.insert(pos, chunk);
            } else {
                missing.push(pos);
            }
        }
    }
    if !missing.is_empty() {
        // Exactly one result per coordinate. Drain after the read without
        // ever holding a file lock while waiting for another chunk ticket.
        let (send, mut recv) = tokio::sync::mpsc::channel(missing.len());
        level
            .chunk_saver
            .fetch_chunks(&level.level_folder, &missing, send)
            .await;
        for _ in missing {
            match recv.recv().await {
                Some(LoadedData::Loaded(chunk)) if chunk.status == ChunkStatus::Full => {
                    rim.insert(ChunkPos::new(chunk.x, chunk.z), chunk);
                }
                // Outside the published terrain there is initialized air.
                Some(LoadedData::Missing(_) | LoadedData::Loaded(_)) => {}
                Some(LoadedData::Error((_, error))) => return Err(error.to_string().into()),
                None => return Err("Missing light neighbourhood read".into()),
            }
        }
    }
    Ok(rim)
}

pub(super) fn initialize(level: &Level, chunk: &ChunkData, rim: Rim) {
    let generator = level.world_gen.load();
    let sky = generator.dimension().has_skylight;
    let mut cache = Cache::new(chunk.x - 1, chunk.z - 1, 3);
    for x in chunk.x - 1..=chunk.x + 1 {
        for z in chunk.z - 1..=chunk.z + 1 {
            let source = if (x, z) == (chunk.x, chunk.z) {
                Some(chunk)
            } else {
                rim.get(&ChunkPos::new(x, z)).map(Arc::as_ref)
            };
            // Only blocks and their column tops are inputs. Do not copy
            // pending ticks, block entities, or the incomplete light itself.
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
    }
    LightEngine::new().light_stored(&mut cache, sky);
    let center = cache.chunks[4].get_proto_chunk_mut();
    let light = std::mem::take(&mut center.light);
    *chunk
        .light_engine
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = light;
    SkyLightHeightMigration::discard_persisted(chunk);
    chunk.light_populated.store(true, Relaxed);
    level.work.stored_relights.fetch_add(1, Relaxed);
}
