use super::chunk_state::{Chunk, StagedChunkEnum};
use super::generation_cache::Cache;
use super::{ChunkPos, IOLock};
#[cfg(any(feature = "worldgen", test))]
use crate::ProtoChunk;
use crate::chunk::format::LightContainer;
use crate::chunk::io::LoadedData::Loaded;
use crate::chunk::io::{Dirtiable, FileIO, LoadedData, run_cpu};
use crate::chunk::palette::{BiomePalette, BlockPalette};
use crate::chunk::{ChunkData, ChunkLight, ChunkParsingError, ChunkReadingError, ChunkSections};
use crate::level::{Level, MissingChunkPolicy};
#[cfg(any(feature = "worldgen", test))]
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::{
    BlockStateId,
    chunk::{Biome, ChunkStatus},
};
use std::collections::hash_map::Entry;
use std::sync::Arc;
#[cfg(any(feature = "worldgen", test))]
use std::sync::atomic::Ordering::Relaxed;
#[cfg(feature = "world-write")]
use std::time::{Duration, Instant};
use tracing::{debug, error, warn};

#[cfg(feature = "dynamic-light")]
mod stored_light;

pub enum RecvChunk {
    IO(Chunk),
    #[cfg(feature = "dynamic-light")]
    MatchLight(Arc<ChunkData>, Box<stored_light::Prepared>),
    MissingCustomBiome(Box<str>),
    Generation(Cache),
    NoiseFailed(
        Cache,
        std::sync::Weak<crate::generation::generator::WorldGenerator>,
    ),
    GenerationFailure {
        pos: ChunkPos,
        stage: StagedChunkEnum,
        error: String,
    },
    Refused(Box<str>),
}

/// Checks if a chunk needs relighting based on the current lighting configuration
/// Returns true if the chunk has uniform lighting (from full/dark mode) but the server
/// is now running in default mode (which needs proper lighting calculation)
#[cfg(any(feature = "worldgen", test))]
fn needs_relighting(chunk: &crate::chunk::ChunkData, config: LightingEngineConfig) -> bool {
    if config != LightingEngineConfig::Default {
        return false;
    }

    // If the chunk says it's already lit, believe it.
    if chunk.light_populated.load(Relaxed) {
        return false;
    }

    let engine = chunk
        .light_engine
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Scan for any complex lighting data
    let has_complex_light = engine.sky_light.iter().any(|lc| match lc {
        LightContainer::Full(data) => data.iter().any(|&b| b != 0x00 && b != 0xFF),
        LightContainer::Empty(val) => *val != 0 && *val != 15,
    }) || engine.block_light.iter().any(|lc| match lc {
        LightContainer::Full(data) => data.iter().any(|&b| b != 0x00 && b != 0xFF),
        LightContainer::Empty(val) => *val != 0 && *val != 15,
    });

    // If it has complex light, we don't need to relight.
    !has_complex_light
}

#[cfg(feature = "worldgen")]
fn load_proto_chunk(chunk: &crate::chunk::ChunkData, level: &Level) -> ProtoChunk {
    ProtoChunk::from_chunk_data(chunk, &level.world_gen.load())
}

/// Rebuilds the stored heightmaps from the blocks. Older builds saved them transposed,
/// and sky light takes `WorldSurface` as the top of each column, so a stale one lets
/// open sky in under roofs.
fn refresh_heightmaps(chunk: &crate::chunk::ChunkData) {
    let rebuilt = chunk.calculate_heightmap();
    let mut stored = chunk
        .heightmap
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if stored.same_columns(&rebuilt, chunk.section.min_y) {
        return;
    }
    *stored = rebuilt;
    drop(stored);
    chunk.mark_dirty(true);
    // The persisted cut height was derived from the stale surface.
    crate::lighting::SkyLightHeightMigration::discard_persisted(chunk);
}

#[cfg(not(feature = "worldgen"))]
fn process_loaded_chunk(chunk: Arc<crate::chunk::ChunkData>, _: &Level) -> Chunk {
    refresh_heightmaps(&chunk);
    Chunk::Level(chunk)
}

#[cfg(feature = "worldgen")]
fn process_loaded_chunk(chunk: Arc<crate::chunk::ChunkData>, level: &Level) -> Chunk {
    let pos = ChunkPos::new(chunk.x, chunk.z);
    if chunk.status == ChunkStatus::Full {
        let needs_relight = level.missing_chunks == MissingChunkPolicy::Generate
            && needs_relighting(&chunk, level.lighting_config);
        if needs_relight {
            debug!(
                "Chunk {pos:?} has uniform lighting, downgrading to Features stage for relighting"
            );

            // Heightmaps come back rebuilt from the blocks, so the relight starts from the
            // real column tops.
            let mut proto = load_proto_chunk(&chunk, level);

            // Dark, like a freshly generated chunk: the light pass fills the sky above each
            // column top, and anything it does not reach must stay unlit.
            let section_count = proto.light.sky_light.len();
            proto.light.sky_light = (0..section_count)
                .map(|_| LightContainer::new_empty(0))
                .collect();
            proto.light.block_light = (0..section_count)
                .map(|_| LightContainer::new_empty(0))
                .collect();
            proto.stage = StagedChunkEnum::Features;
            Chunk::Proto(Box::new(proto))
        } else {
            refresh_heightmaps(&chunk);
            Chunk::Level(chunk)
        }
    } else {
        let proto = load_proto_chunk(&chunk, level);
        Chunk::Proto(Box::new(proto))
    }
}

#[cfg(feature = "dynamic-light")]
async fn prepare_match_light(level: &Arc<Level>, chunk: Arc<ChunkData>, stored: bool) -> RecvChunk {
    let pos = ChunkPos::new(chunk.x, chunk.z);
    let rim = match stored_light::neighbours(level, pos).await {
        Ok(rim) => rim,
        Err(error) => return RecvChunk::Refused(error),
    };
    let worker_level = level.clone();
    let work = move || {
        if stored {
            refresh_heightmaps(&chunk);
        }
        let prepared = stored_light::Prepared::new(worker_level, &chunk, rim, stored);
        RecvChunk::MatchLight(chunk, Box::new(prepared))
    };
    run_cpu(&level.executors, work)
        .await
        .unwrap_or_else(|err| RecvChunk::Refused(err.to_string().into()))
}

async fn decode_chunk(level: &Arc<Level>, chunk: Arc<ChunkData>) -> RecvChunk {
    if level.missing_chunks != MissingChunkPolicy::Generate && chunk.status != ChunkStatus::Full {
        return RecvChunk::Refused("Stored chunk requires terrain generation".into());
    }
    #[cfg(feature = "dynamic-light")]
    if level.keeps_match_light() && chunk.status == ChunkStatus::Full {
        return prepare_match_light(level, chunk, true).await;
    }
    let pos = ChunkPos::new(chunk.x, chunk.z);
    let worker_level = level.clone();
    let work = move || process_loaded_chunk(chunk, &worker_level);
    match run_cpu(&level.executors, work).await {
        Ok(processed) => RecvChunk::IO(processed),
        Err(err)
            if level.level_folder.managed
                || level.missing_chunks != MissingChunkPolicy::Generate =>
        {
            RecvChunk::Refused(err.to_string().into())
        }
        Err(err) => RecvChunk::GenerationFailure {
            pos,
            stage: StagedChunkEnum::Empty,
            error: err.to_string(),
        },
    }
}

async fn missing_chunk(level: &Arc<Level>, pos: ChunkPos) -> RecvChunk {
    match level.missing_chunks {
        #[cfg(not(feature = "worldgen"))]
        MissingChunkPolicy::Generate => RecvChunk::Refused("Terrain generation is disabled".into()),
        #[cfg(feature = "worldgen")]
        MissingChunkPolicy::Generate => RecvChunk::IO(Chunk::Proto(Box::new(ProtoChunk::new(
            pos.x,
            pos.y,
            &level.world_gen.load(),
        )))),
        MissingChunkPolicy::Empty => {
            let generator = level.world_gen.load();
            let dimension = generator.dimension();
            let count = dimension.height as usize / BlockPalette::SIZE;
            let sky = if dimension.has_skylight { 15 } else { 0 };
            let chunk = ChunkData {
                section: ChunkSections::from_palettes(
                    vec![BlockPalette::Homogeneous(BlockStateId::AIR); count].into_boxed_slice(),
                    vec![BiomePalette::Homogeneous(Biome::THE_VOID.id); count].into_boxed_slice(),
                    dimension.min_y,
                ),
                light_engine: std::sync::Mutex::new(ChunkLight {
                    sky_light: vec![LightContainer::Empty(sky); count].into_boxed_slice(),
                    block_light: vec![LightContainer::Empty(0); count].into_boxed_slice(),
                }),
                light_populated: std::sync::atomic::AtomicBool::new(true),
                ..ChunkData::empty(pos.x, pos.y)
            };
            drop(generator);
            #[cfg(feature = "dynamic-light")]
            if level.keeps_match_light() {
                return prepare_match_light(level, Arc::new(chunk), false).await;
            }
            RecvChunk::IO(Chunk::Level(Arc::new(chunk)))
        }
        MissingChunkPolicy::Reject => {
            RecvChunk::Refused("Missing chunk rejected by level policy".into())
        }
    }
}

async fn wait_for_write(lock: &IOLock, pos: &ChunkPos) {
    loop {
        let notified = lock.1.notified();
        if !lock
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(pos)
        {
            return;
        }
        notified.await;
    }
}

pub async fn io_read_work(
    recv: Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Vec<ChunkPos>>>>,
    send: crossbeam::channel::Sender<(ChunkPos, RecvChunk)>,
    level: Arc<Level>,
    lock: IOLock,
) {
    debug!("io read thread start");

    // Cleaner loop and async recv
    loop {
        let batch = {
            let mut lock_rx = recv.lock().await;
            lock_rx.recv().await
        };
        let Some(mut batch) = batch else {
            break;
        };
        for pos in &batch {
            wait_for_write(&lock, pos).await;
        }

        if level.keep_changes {
            // A changed chunk kept in memory replaces the stored one.
            let mut closed = false;
            batch.retain(|pos| {
                let Some(chunk) = level.kept_chunk(pos) else {
                    return true;
                };
                closed |= send
                    .send((*pos, RecvChunk::IO(Chunk::Level(chunk))))
                    .is_err();
                false
            });
            if closed {
                break;
            }
            if batch.is_empty() {
                continue;
            }
        }

        let (t_send, mut t_recv) = tokio::sync::mpsc::channel(1000);

        let batch_len = batch.len();
        let level_clone = level.clone();

        let fetch_task = tokio::spawn(async move {
            level_clone
                .chunk_saver
                .fetch_chunks(&level_clone.level_folder, &batch, t_send)
                .await;
        });

        for _ in 0..batch_len {
            let Some(data) = t_recv.recv().await else {
                break;
            };

            match data {
                Loaded(chunk) => {
                    let pos = ChunkPos::new(chunk.x, chunk.z);
                    let received = decode_chunk(&level, chunk).await;
                    if send.send((pos, received)).is_err() {
                        break;
                    }
                }
                LoadedData::Error((
                    pos,
                    ChunkReadingError::ParsingError(ChunkParsingError::MissingCustomBiome(name)),
                )) => {
                    if send
                        .send((pos, RecvChunk::MissingCustomBiome(name)))
                        .is_err()
                    {
                        break;
                    }
                }
                LoadedData::Error((pos, err))
                    if level.level_folder.managed
                        || err.is_unsupported_data_version()
                        || level.missing_chunks != MissingChunkPolicy::Generate =>
                {
                    error!(?pos, %err, "Refusing to replace unreadable chunk");
                    if send
                        .send((pos, RecvChunk::Refused(err.to_string().into())))
                        .is_err()
                    {
                        break;
                    }
                }
                LoadedData::Missing(pos) | LoadedData::Error((pos, _)) => {
                    if send.send((pos, missing_chunk(&level, pos).await)).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = fetch_task.await;
    }
    debug!("io read thread stop");
}

pub(super) fn release_chunk_writes(lock: &IOLock, positions: impl IntoIterator<Item = ChunkPos>) {
    {
        let mut data = lock
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for i in positions {
            match data.entry(i) {
                Entry::Occupied(mut entry) => {
                    let rc = entry.get_mut();
                    if *rc <= 1 {
                        entry.remove();
                    } else {
                        *rc -= 1;
                    }
                }
                Entry::Vacant(_) => {
                    warn!(
                        "io_write: attempted to release missing lock entry for {:?}",
                        i
                    );
                }
            }
        }
    }
    lock.1.notify_waiters();
}

/// How often the writer checks for region files with chunks waiting to be written.
#[cfg(feature = "world-write")]
const REGION_FLUSH_INTERVAL: Duration = Duration::from_secs(1);

pub(super) enum WriteRequest {
    Chunks(Vec<(ChunkPos, Chunk)>),
    #[cfg_attr(not(feature = "world-write"), allow(dead_code))]
    Barrier(tokio::sync::oneshot::Sender<()>),
}

#[cfg(feature = "world-write")]
pub(super) async fn io_write_work(
    mut recv: tokio::sync::mpsc::Receiver<WriteRequest>,
    level: Arc<Level>,
    lock: IOLock,
) {
    let mut last_flush = Instant::now();
    loop {
        // Don't check cancel_token here (keep saving chunks)
        let received = tokio::time::timeout(REGION_FLUSH_INTERVAL, recv.recv()).await;
        if last_flush.elapsed() >= REGION_FLUSH_INTERVAL {
            level.flush_due_regions().await;
            last_flush = Instant::now();
        }
        let data = match received {
            Ok(Some(WriteRequest::Chunks(data))) => data,
            Ok(Some(WriteRequest::Barrier(done))) => {
                let _ = done.send(());
                continue;
            }
            Ok(None) => break,
            Err(_) => continue,
        };
        // debug!("io write thread receive chunks size {}", data.len());
        let positions = data.iter().map(|(pos, _)| *pos).collect::<Vec<_>>();
        let level_for_upgrade = level.clone();
        let upgrade_result = run_cpu(&level.executors, move || {
            let mut vec = Vec::with_capacity(data.len());
            for (pos, chunk) in data {
                match chunk {
                    Chunk::Level(chunk) => vec.push((pos, chunk)),
                    Chunk::Proto(chunk) => {
                        let mut temp = Chunk::Proto(chunk);
                        temp.upgrade_to_level_chunk(
                            level_for_upgrade.world_gen.load().dimension(),
                            &level_for_upgrade.lighting_config,
                        );
                        let Chunk::Level(chunk) = temp else { panic!() };
                        vec.push((pos, chunk));
                    }
                }
            }
            vec
        })
        .await;
        match upgrade_result {
            Ok(chunks) => level.write_chunks(chunks).await,
            Err(error) => {
                level.record_write_error(format!("Failed to upgrade chunks for saving: {error}"));
                release_chunk_writes(&lock, positions);
                break;
            }
        }
        release_chunk_writes(&lock, positions);
    }
}

#[cfg(feature = "worldgen")]
pub fn run_generation(
    pos: ChunkPos,
    mut cache: Cache,
    stage: StagedChunkEnum,
    level: &Level,
) -> RecvChunk {
    if level.missing_chunks != MissingChunkPolicy::Generate {
        return RecvChunk::Refused("Terrain generation is disabled".into());
    }
    let portal = level.world_portal.load_full();
    let Some(portal_ref) = portal.as_deref() else {
        error!("Chunk generation FAILED at {pos:?} ({stage:?}): World portal is not initialized");
        return RecvChunk::GenerationFailure {
            pos,
            stage,
            error: "World portal is not initialized".to_string(),
        };
    };
    // Run generation with panic catching
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let generator = level.world_gen.load();
        if cache.advance(stage, &generator, portal_ref, &level.lighting_config) {
            RecvChunk::Generation(cache)
        } else {
            RecvChunk::NoiseFailed(cache, Arc::downgrade(&generator))
        }
    }));

    match result {
        Ok(result) => result,
        Err(payload) => {
            let msg = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| {
                    payload
                        .downcast_ref::<String>()
                        .map(std::string::String::as_str)
                })
                .unwrap_or("Unknown panic payload");

            error!("Chunk generation FAILED at {pos:?} ({stage:?}): {msg}");

            RecvChunk::GenerationFailure {
                pos,
                stage,
                error: msg.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::ChunkData;

    /// The shape the light pass leaves : open sky as one value per section,
    /// a real array only where the surface crosses.
    fn lit_chunk(light_populated: bool) -> ChunkData {
        let chunk = ChunkData::empty(0, 0);
        let count = chunk.section.count;
        chunk.light_populated.store(light_populated, Relaxed);
        let mut light = chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        light.sky_light = (0..count)
            .map(|i| match i {
                5 => LightContainer::new_filled(7),
                i if i < 5 => LightContainer::Empty(0),
                _ => LightContainer::Empty(15),
            })
            .collect();
        light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        drop(light);
        chunk
    }

    #[test]
    fn a_chunk_that_reports_lit_is_never_relit() {
        assert!(!needs_relighting(
            &lit_chunk(true),
            LightingEngineConfig::Default
        ));
    }

    const ROOF_Y: i32 = 100;

    fn overworld_level() -> (Arc<Level>, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let level = Level::from_root_folder(
            &pumpkin_config::world::LevelConfig::default(),
            dir.path().to_path_buf(),
            42,
            pumpkin_data::dimension::Dimension::OVERWORLD,
        )
        .expect("open test level");
        (level, dir)
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test]
    async fn a_border_edit_after_repair_wins_before_publication() {
        use crate::chunk_system::HashMapType;
        use pumpkin_data::Block;
        use pumpkin_util::math::position::BlockPos;

        let (level, _dir) = overworld_level();
        let west = ChunkData::empty_sync(-1, 0);
        let pos = ChunkPos::new(-1, 0);
        west.set_block_absolute_y(15, 64, 8, Block::GLOWSTONE.default_state.id);
        {
            let mut light = west.light_engine.lock().unwrap();
            light.block_light = vec![LightContainer::Empty(0); 24].into_boxed_slice();
            light.sky_light = vec![LightContainer::Empty(15); 24].into_boxed_slice();
            light.block_light[8].set(15, 0, 8, 15);
        }
        level.loaded_chunks.insert(pos, west.clone());
        let center = ChunkData::empty_sync(0, 0);
        let sample = || center.light_engine.lock().unwrap().block_light[8].get(0, 0, 8);
        let mut rim = HashMapType::default();
        rim.insert(pos, west.clone());
        let prepared = stored_light::Prepared::new(level.clone(), &center, rim, true);
        assert_eq!(sample(), 14);

        // The worker has handed back its result. Complete the removal flood
        // before letting the scheduler publish it, while the centre is absent.
        west.set_block_absolute_y(15, 64, 8, BlockStateId::AIR);
        level.light_engine.update_lighting_at(BlockPos::new(-1, 64, 8));
        let changes = level.light_engine.drain_queued(&level);
        assert!(changes.contains_key(&pos));
        let origin = ChunkPos::new(0, 0);
        assert!(!level.is_chunk_loaded(&origin));
        prepared.publish(&center, || {
            assert_eq!(sample(), 0);
            level.loaded_chunks.insert(origin, center.clone());
        });
        assert!(level.is_chunk_loaded(&origin));
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test]
    async fn a_new_neighbour_cannot_edit_during_the_final_light_check() {
        use crate::level::{LevelOptions, SubsystemCapabilities};
        use pumpkin_data::Block;
        use std::sync::TryLockError;

        let dir = tempfile::TempDir::new().expect("temp dir");
        let level = Level::from_root_folder_with_options(
            &pumpkin_config::world::LevelConfig::default(),
            dir.path().to_path_buf(),
            42,
            pumpkin_data::dimension::Dimension::OVERWORLD,
            &LevelOptions {
                capabilities: SubsystemCapabilities {
                    chunk_saving: false,
                    dynamic_light: true,
                    ..Default::default()
                },
                missing_chunks: MissingChunkPolicy::Empty,
                keep_changes: true,
                ..Default::default()
            },
        )
        .expect("open match");
        let center = ChunkData::empty_sync(0, 0);
        {
            let mut light = center.light_engine.lock().unwrap();
            light.block_light = vec![LightContainer::Empty(0); 24].into_boxed_slice();
            light.sky_light = vec![LightContainer::Empty(15); 24].into_boxed_slice();
        }
        center.light_populated.store(true, Relaxed);
        let prepared = stored_light::Prepared::new(level.clone(), &center, Default::default(), true);

        // The west chunk was absent when the worker accepted the saved bake.
        // Its first edit must reach the centre even before the runtime flood.
        let west = ChunkPos::new(-1, 0);
        level.loaded_chunks.insert(west, ChunkData::empty_sync(-1, 0));
        let old = level.edit_chunk_sync(&west, |chunk| {
            assert!(matches!(
                level.match_light_edits.try_write(),
                Err(TryLockError::WouldBlock)
            ));
            chunk.set_block_absolute_y(15, 64, 8, Block::GLOWSTONE.default_state.id)
        });
        assert_eq!(old, Some(BlockStateId::AIR));
        prepared.publish(&center, || {
            assert!(matches!(
                level.match_light_edits.try_read(),
                Err(TryLockError::WouldBlock)
            ));
            let light = center.light_engine.lock().unwrap();
            assert_eq!(light.block_light[8].get(0, 0, 8), 14);
        });
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test]
    async fn private_light_reads_wait_for_the_kept_override() {
        let (level, _dir) = overworld_level();
        let pos = ChunkPos::new(-1, -1);
        let kept = ChunkData::empty_sync(pos.x, pos.y);
        for x in -1..=1 {
            for z in -1..=1 {
                if (x, z) != (-1, -1) && (x, z) != (0, 0) {
                    level.loaded_chunks.insert(ChunkPos::new(x, z), ChunkData::empty_sync(x, z));
                }
            }
        }
        level.io_lock.0.lock().unwrap().insert(pos, 1);
        let read = stored_light::neighbours(&level, ChunkPos::new(0, 0));
        tokio::pin!(read);
        tokio::select! {
            biased;
            _ = &mut read => panic!("read crossed an unfinished unload"),
            () = std::future::ready(()) => {}
        }
        level.keep_chunk(pos, kept.clone());
        release_chunk_writes(&level.io_lock, [pos]);
        let rim = read.await.unwrap();
        assert!(Arc::ptr_eq(&rim[&pos], &kept));
    }

    /// A stone roof over empty air, saved with heightmaps that put every column top below
    /// the world, as an older build could leave them.
    fn roofed_chunk_with_stale_heightmaps() -> ChunkData {
        let chunk = ChunkData::empty(0, 0);
        let mut roof = Vec::new();
        for x in 0..16usize {
            for z in 0..16usize {
                roof.push((x, ROOF_Y, z, pumpkin_data::Block::STONE.default_state.id));
            }
        }
        chunk.set_blocks_batch(roof);
        *chunk
            .heightmap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            crate::chunk::ChunkHeightmaps::default();
        chunk
    }

    /// Both have to hold for the sky under a roof to stay dark: the relight starts unlit,
    /// and it reads the column tops from the blocks, not from the stale heightmaps.
    #[tokio::test]
    async fn a_relit_chunk_stays_dark_under_its_roof() {
        use crate::chunk_system::generation_cache::Cache;
        use crate::lighting::LightEngine;

        let (level, _dir) = overworld_level();
        let chunk = roofed_chunk_with_stale_heightmaps();
        let count = chunk.section.count;
        // Saved fullbright, so the load path decides to relight it.
        let mut light = chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        light.sky_light = (0..count).map(|_| LightContainer::Empty(15)).collect();
        light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        drop(light);
        let center = process_loaded_chunk(Arc::new(chunk), &level);
        assert!(matches!(center, Chunk::Proto(_)), "the chunk was not relit");

        let world_gen = level.world_gen.load();
        let mut cache = Cache::new(-1, -1, 3);
        let mut center = Some(center);
        for x in -1..=1 {
            for z in -1..=1 {
                if (x, z) == (0, 0) {
                    cache.chunks.push(center.take().expect("one centre"));
                    continue;
                }
                // Roofed too, so no light reaches the centre from the side.
                let mut proto = ProtoChunk::new(x, z, &world_gen);
                for local_x in 0..16 {
                    for local_z in 0..16 {
                        proto.set_block_state(
                            local_x,
                            ROOF_Y,
                            local_z,
                            pumpkin_data::Block::STONE.default_state,
                        );
                    }
                }
                cache.chunks.push(Chunk::Proto(Box::new(proto)));
            }
        }
        LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, true);

        let Chunk::Proto(lit) = &cache.chunks[4] else {
            panic!("the centre is not a proto chunk");
        };
        let sky = |y: i32| {
            let relative = (y - lit.bottom_y() as i32) as usize;
            lit.light.sky_light[relative / 16].get(8, relative % 16, 8)
        };
        assert_eq!(
            sky(ROOF_Y + 1),
            15,
            "the open sky above the roof stayed dark"
        );
        assert_eq!(sky(ROOF_Y - 1), 0, "sky light got in under the roof");
        assert_eq!(sky(0), 0, "sky light got in under the roof");
    }

    /// A lit chunk is not relit, but its stale heightmaps are still rebuilt, saved, and the
    /// cut height derived from them is dropped.
    #[tokio::test]
    async fn a_lit_chunk_gets_its_stale_heightmaps_rebuilt() {
        use crate::chunk::ChunkHeightmapType;
        use crate::lighting::SkyLightHeightMigration;

        let (level, _dir) = overworld_level();
        let chunk = roofed_chunk_with_stale_heightmaps();
        chunk.light_populated.store(true, Relaxed);
        chunk.mark_dirty(false);
        // A cut height persisted while the heightmaps were stale.
        SkyLightHeightMigration::get(&chunk);
        SkyLightHeightMigration::ensure_persisted(&chunk);
        chunk.sky_light_height_cache.store(0, Relaxed);
        assert!(SkyLightHeightMigration::fast_load_flag(&chunk));

        let Chunk::Level(loaded) = process_loaded_chunk(Arc::new(chunk), &level) else {
            panic!("a lit chunk must stay a level chunk");
        };
        let min_y = loaded.section.min_y;
        assert_eq!(
            loaded
                .heightmap
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(ChunkHeightmapType::WorldSurface, 8, 8, min_y),
            ROOF_Y
        );
        assert!(
            loaded.is_dirty(),
            "the rebuilt heightmaps would never be saved"
        );
        assert!(
            !SkyLightHeightMigration::fast_load_flag(&loaded),
            "the cut height from the stale heightmaps survived"
        );
    }

    #[test]
    fn uniform_sections_alone_do_not_decide_relighting() {
        // Without the flag the scan takes over, and the varied section is what saves the chunk.
        assert!(!needs_relighting(
            &lit_chunk(false),
            LightingEngineConfig::Default
        ));

        let chunk = ChunkData::empty(0, 0);
        let count = chunk.section.count;
        {
            let mut light = chunk
                .light_engine
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            light.sky_light = (0..count).map(|_| LightContainer::Empty(15)).collect();
            light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        };
        assert!(needs_relighting(&chunk, LightingEngineConfig::Default));
    }
}
