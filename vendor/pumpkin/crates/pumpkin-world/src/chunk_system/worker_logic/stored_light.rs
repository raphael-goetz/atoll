//! Lighting for a disposable level without a terrain generation stage.
//! No tickets or recursive scheduler work: read at most eight neighbours
//! through the same file manager and check the bake on the compute pool.

use crate::ProtoChunk;
use crate::chunk::ChunkData;
use crate::chunk::format::LightContainer;
use crate::chunk::io::{FileIO, LoadedData};
use crate::chunk::palette::BlockPalette;
use crate::chunk_system::{Cache, Chunk, ChunkPos, HashMapType};
use crate::level::{Level, SyncChunk};
use crate::lighting::{LightEngine, SkyLightHeightMigration, decayed, sky_descended};
use pumpkin_data::BlockDirection;
use pumpkin_data::chunk::ChunkStatus;
use std::sync::{Arc, PoisonError, atomic::Ordering::Relaxed};

type Rim = HashMapType<ChunkPos, SyncChunk>;

fn dark(layer: &LightContainer) -> bool {
    match layer {
        LightContainer::Empty(level) => *level == 0,
        LightContainer::Full(data) => data.iter().all(|&b| b == 0),
    }
}

/// Absent NBT layers decode as dark. That is valid below an opaque roof,
/// but not when light can enter through the section above or below.
fn missing_layer(
    blocks: &[BlockPalette],
    layers: &[LightContainer],
    index: usize,
    sky: bool,
) -> bool {
    if !dark(&layers[index]) {
        return false;
    }
    for (other, y, face) in [
        (index.checked_sub(1), 0, BlockDirection::Up),
        (Some(index + 1), 15, BlockDirection::Down),
    ] {
        let Some(other) = other.filter(|&n| n < layers.len() && !dark(&layers[n])) else {
            continue;
        };
        for i in 0..256 {
            let (x, z) = (i % 16, i / 16);
            let level = layers[other].get(x, 15 - y, z);
            if level < 2 {
                continue;
            }
            let from = blocks[other].get(x, 15 - y, z).to_state();
            let into = blocks[index].get(x, y, z).to_state();
            let opacity = LightEngine::get_light_dampening_into(from, into, face, into.opacity);
            let incoming = if sky && face == BlockDirection::Down {
                sky_descended(level, opacity)
            } else {
                decayed(level, opacity)
            };
            if incoming > 0 {
                return true;
            }
        }
    }
    false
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
            if missing_layer(sections, &light.sky_light, index, true)
                || missing_layer(sections, &light.block_light, index, false)
            {
                return false;
            }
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
fn could_have_spill(chunk: &ChunkData, rim: &Rim) -> bool {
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
    near_dark(chunk) || rim.values().any(|source| near_dark(source))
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
            if let Some(chunk) = level.read_chunk_sync(&pos, Arc::clone) {
                rim.insert(pos, chunk);
                continue;
            }
            // Unload registers the handoff before unpublishing. Wait after
            // observing absence, then prefer the kept override over the map.
            super::wait_for_write(&level.io_lock, &pos).await;
            if let Some(chunk) = level.kept_chunk(&pos) {
                rim.insert(pos, chunk);
            } else if !level.level_folder.managed || level.level_folder.base_dimension.is_some() {
                // A disposable world without a base has no on-disk terrain.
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

/// The scheduler may publish another neighbour between the private read and
/// our turn. Keep the inputs until the centre is visible to the runtime flood.
pub struct Prepared {
    level: Arc<Level>,
    rim: Rim,
    revisions: HashMapType<ChunkPos, u64>,
    stored: bool,
    repaired: bool,
}

impl Prepared {
    pub(super) fn new(level: Arc<Level>, chunk: &ChunkData, rim: Rim, stored: bool) -> Self {
        let revisions: HashMapType<_, _> = rim
            .iter()
            .map(|(&pos, source)| (pos, source.section.packet_revision()))
            .collect();
        // A live edit can also remove light from an otherwise complete bake.
        // The map's saved arrays cannot describe that newer neighbourhood.
        let force = revisions.values().any(|&revision| revision != 0)
            || (stored && !locally_complete(chunk));
        let repaired = (force || could_have_spill(chunk, &rim))
            && initialize(&level, chunk, &rim, force);
        Self {
            level,
            rim,
            revisions,
            stored,
            repaired,
        }
    }

    pub(crate) fn publish<R>(mut self, chunk: &ChunkData, publish: impl FnOnce() -> R) -> R {
        let center = ChunkPos::new(chunk.x, chunk.z);
        // The propagation lock alone lets a block change during the retry.
        // Take both before any chunk lookup, never across I/O or listeners.
        let _edits = self
            .level
            .match_light_edits
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        self.level.light_engine.with_publication(|| {
            let mut stale = false;
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let pos = center.add_raw(dx, dz);
                    if pos == center {
                        continue;
                    }
                    let Some(current) = self
                        .level
                        .read_chunk_sync(&pos, Arc::clone)
                        .or_else(|| self.level.kept_chunk(&pos))
                    else {
                        continue;
                    };
                    let revision = current.section.packet_revision();
                    // A concurrently decoded, unedited copy of the same
                    // immutable map (including empty air) has revision zero.
                    let replaced = self
                        .rim
                        .get(&pos)
                        .is_none_or(|old| !Arc::ptr_eq(old, &current));
                    stale |= self.revisions.get(&pos).copied().unwrap_or(0) != revision
                        || (revision != 0 && replaced);
                    self.rim.insert(pos, current);
                }
            }
            // One bounded retry from the latest blocks. Further match edits
            // and propagation both resume after the centre is public.
            if stale {
                initialize(&self.level, chunk, &self.rim, true);
            }
            if self.stored && (self.repaired || stale) {
                self.level.work.stored_relights.fetch_add(1, Relaxed);
            }
            publish()
        })
    }
}

fn initialize(level: &Level, chunk: &ChunkData, rim: &Rim, force: bool) -> bool {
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
