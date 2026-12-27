use crate::chunk_system::{ChunkListener, ChunkLoading, GenerationSchedule, LevelChannel};
use crate::generation::generator::WorldGenerator;
#[cfg(feature = "worldgen")]
use crate::generation::get_world_gen_with_all_settings;
use crate::lighting::DynamicLightEngine;
use crate::world_info::{Generator, data_files::read_world_gen_settings};
use crate::{
    chunk::{
        ChunkData, ChunkEntityData, ChunkReadingError,
        io::{
            ChunkExecutors, Dirtiable, FileIO, LoadedData,
            converter::{
                ChunkConversionError, RegionFormat, convert_folder, parse_region_file_name,
            },
            file_manager::LevelFileIO,
        },
        palette::has_random_ticking_fluid,
    },
    tick::{OrderedTick, ScheduledTick, TickPriority, order},
    world::WorldPortalExt,
};
use arc_swap::ArcSwap;
use crossbeam::queue::SegQueue;
use dashmap::{DashMap, Entry};
use pumpkin_config::{chunk::ChunkConfig, lighting::LightingEngineConfig, world::LevelConfig};
use pumpkin_data::biome::Biome;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::{Block, BlockStateId, block_properties::has_random_ticks, fluid::Fluid};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_util::world_seed::Seed;
use rustc_hash::{FxBuildHasher, FxHashSet};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, trace, warn};
// use tokio::runtime::Handle;
use tokio::{
    select,
    sync::{
        mpsc::{self, Receiver},
        oneshot,
    },
    task::JoinHandle,
};
use tokio_util::task::TaskTracker;

pub type SyncChunk = Arc<ChunkData>;
pub type SyncEntityChunk = Arc<ChunkEntityData>;

/// Flushes world-owned chunk state (such as live block entities) into `chunk`
/// immediately before it is persisted or unloaded.
pub trait ChunkSaveHook: Send + Sync {
    fn before_chunk_save(&self, chunk: &ChunkData, unloading: bool);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadedChunkChange {
    Loaded(Vector2<i32>),
    Unloaded(Vector2<i32>),
}

pub type ChunkSaver = LevelFileIO<ChunkData>;

pub type EntitySaver = LevelFileIO<ChunkEntityData>;

/// Host policy for a fixed overworld. A read-only storage provider alone
/// still allows ephemeral edits, whereas this policy freezes terrain in RAM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StaticWorld {
    /// Feet block. Players stand at the horizontal center.
    pub spawn: [i32; 3],
    /// Width in blocks, centered on the spawn.
    pub border_diameter: u32,
    /// Frozen time of day in game ticks.
    pub time: u32,
}

impl StaticWorld {
    #[must_use]
    pub fn spawn_position(self) -> pumpkin_util::math::vector3::Vector3<f64> {
        let [x, y, z] = self.spawn.map(f64::from);
        pumpkin_util::math::vector3::Vector3::new(x + 0.5, y, z + 0.5)
    }

    /// The border itself is outside the playable square.
    #[must_use]
    pub fn inside_border(self, position: pumpkin_util::math::vector3::Vector3<f64>) -> bool {
        let center = self.spawn_position();
        let radius = f64::from(self.border_diameter) / 2.0;
        (position.x - center.x).abs() < radius && (position.z - center.z).abs() < radius
    }
}

/// Cumulative work at the dispatch sites, independent of host settings.
#[derive(Default)]
pub struct SubsystemWork {
    pub generation_jobs: AtomicU64,
    pub mob_ai_steps: AtomicU64,
    pub spawn_censuses: AtomicU64,
    pub comparator_passes: AtomicU64,
    pub light_passes: AtomicU64,
    pub stored_relights: AtomicU64,
}

/// Host-provided settings applied before opening storage or starting workers.
#[derive(Clone, Default)]
pub struct LevelOptions {
    pub static_world: Option<StaticWorld>,
    pub executors: ChunkExecutors,
    pub capabilities: SubsystemCapabilities,
    pub missing_chunks: MissingChunkPolicy,
    pub storage: StoragePolicy,
    /// Keep changed chunks and entity records in memory when they unload, and
    /// return them on the next load instead of storage. Only for levels that
    /// do not save chunks, which would otherwise drop the changes.
    pub keep_changes: bool,
}

/// Standalone servers retain automatic conversion. A managed world is
/// already in the target format and can read missing files from a snapshot.
#[derive(Clone, Debug, Default)]
pub enum StoragePolicy {
    #[default]
    Standalone,
    Managed {
        base: Option<PathBuf>,
    },
}

impl StoragePolicy {
    #[must_use]
    pub fn base(&self) -> Option<&std::path::Path> {
        match self {
            Self::Standalone => None,
            Self::Managed { base } => base.as_deref(),
        }
    }
}

/// What a load ticket may do when terrain is absent from storage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MissingChunkPolicy {
    /// Run the configured terrain generator and its dependency stages.
    #[default]
    Generate,
    /// Supply an initialized air chunk without running the generator.
    Empty,
    /// Leave the chunk unloaded and fail requests for it.
    Reject,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ChunkRequestError {
    #[error("terrain generation is disabled for this level")]
    GenerationDisabled,
    #[error("could not load or generate chunk")]
    Unavailable,
}

/// Host limits shared by every dimension of an instance. Game rules and
/// commands can pause enabled systems, but cannot enable an omitted system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubsystemCapabilities {
    /// Persist chunk and entity regions, POIs and dependent dimension data.
    pub chunk_saving: bool,
    /// Advance the day clock automatically, independently of world age.
    pub daylight_cycle: bool,
    /// Advance the rain and thunder timers.
    pub weather_cycle: bool,
    /// Run mob goals, brains and movement controllers.
    pub mob_ai: bool,
    /// Run automatic mob spawners, including generation-time spawning.
    pub natural_spawning: bool,
    /// Register redstone components and allow power propagation.
    pub redstone: bool,
    /// Run scheduled and random block updates and tick block entities.
    pub block_ticks: bool,
    /// Register fluid behaviors and run scheduled and random fluid updates.
    pub fluids: bool,
    /// Register the built-in command tree.
    pub commands: bool,
    /// Propagate sky and block light after terrain or block changes.
    pub dynamic_light: bool,
}

impl Default for SubsystemCapabilities {
    fn default() -> Self {
        Self {
            chunk_saving: cfg!(feature = "world-write"),
            daylight_cycle: true,
            weather_cycle: true,
            mob_ai: true,
            natural_spawning: true,
            redstone: true,
            block_ticks: true,
            fluids: true,
            commands: true,
            dynamic_light: cfg!(feature = "dynamic-light"),
        }
    }
}

/// The `Level` module provides functionality for working with chunks within or outside a Minecraft world.
///
/// Key features include:
///
/// - **Chunk Loading:** Efficiently loads chunks from disk.
/// - **Chunk Caching:** Stores accessed chunks in memory for faster access.
/// - **Chunk Generation:** Generates new chunks on-demand using a specified `WorldGenerator`.
///
/// For more details on world generation, refer to the `WorldGenerator` module.
pub struct Level {
    pub work: SubsystemWork,
    pub static_world: Option<StaticWorld>,
    pub capabilities: SubsystemCapabilities,
    pub missing_chunks: MissingChunkPolicy,
    /// See [`LevelOptions::keep_changes`]. Never set for a level that saves chunks.
    pub keep_changes: bool,
    pub(crate) executors: ChunkExecutors,
    pub seed: Seed,
    biome_zoom_seed: i64,
    pub world_portal: ArcSwap<Option<Arc<dyn WorldPortalExt>>>,
    pub chunk_save_hook: ArcSwap<Option<Weak<dyn ChunkSaveHook>>>,
    pub level_folder: Arc<LevelFolder>,
    pub lighting_config: LightingEngineConfig,

    /// Counts the number of ticks that have been scheduled for this world
    schedule_tick_counts: AtomicU64,

    // Chunks that are paired with chunk watchers. When a chunk is no longer watched, it is removed
    // from the loaded chunks map and sent to the underlying ChunkIO
    pub loaded_chunks: Arc<DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>>,
    pub(crate) io_lock: crate::chunk_system::IOLock,
    pub(crate) loaded_chunk_changes: Arc<SegQueue<LoadedChunkChange>>,
    pub(crate) finishing_veins: Mutex<FxHashSet<Vector2<i32>>>,
    loaded_entity_chunks: Arc<DashMap<Vector2<i32>, SyncEntityChunk, FxBuildHasher>>,
    /// Changed chunks of a level that keeps changes, once they unloaded. A
    /// reload shares the same data, so a loaded entry costs nothing extra.
    kept_chunks: DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>,
    /// Pinned holes and margins known to be absent from an immutable map.
    pub(crate) match_air: OnceLock<FxHashSet<Vector2<i32>>>,
    pub chunks_with_scheduled_ticks: Arc<dashmap::DashSet<Vector2<i32>>>,
    pub chunk_loading: Mutex<ChunkLoading>,

    chunk_watchers: Arc<DashMap<Vector2<i32>, usize>>,

    pub chunk_saver: Arc<ChunkSaver>,
    entity_saver: Arc<EntitySaver>,

    pub world_gen: ArcSwap<WorldGenerator>,

    /// Handles runtime lighting updates
    pub light_engine: DynamicLightEngine,

    /// Tracks tasks associated with this world instance
    tasks: TaskTracker,
    pub rt_handle: OnceLock<tokio::runtime::Handle>,
    pub chunk_system_tasks: TaskTracker,
    /// Notification that interrupts tasks for shutdown
    pub cancel_token: CancellationToken,
    /// Cancel terrain waiters before joining players, without stopping world saves.
    pub stop_fetches: CancellationToken,

    pub shut_down_chunk_system: AtomicBool,
    pub should_save: AtomicBool,
    checkpoints: mpsc::Sender<oneshot::Sender<()>>,
    checkpoint_lock: tokio::sync::Mutex<()>,
    // Shared by active region mutations. Publication takes the exclusive
    // side only after the scheduler and its queued writes have drained.
    region_writes: tokio::sync::RwLock<()>,
    /// Background saves have no caller to return to. Report the first failure
    /// at the next explicit checkpoint, even if a subsequent retry succeeds.
    write_error: Mutex<Option<String>>,
    pub should_unload: AtomicBool,
    /// Whether periodic autosaving is enabled. Toggled by `/save-off` and `/save-on`;
    /// a manual `/save-all` still saves while this is `false`.
    pub save_enabled: AtomicBool,
    /// Number of ticks between autosave checks. If 0, autosave is disabled.
    pub autosave_ticks: u64,

    pending_entity_generations: Arc<DashMap<Vector2<i32>, Vec<oneshot::Sender<SyncEntityChunk>>>>,

    pub level_channel: Arc<LevelChannel>,
    pub thread_tracker: Mutex<Vec<thread::JoinHandle<()>>>,
    pub chunk_listener: Arc<ChunkListener>,
}

#[derive(Default)]
pub struct TickData {
    pub block_ticks: Vec<OrderedTick<&'static Block>>,
    pub fluid_ticks: Vec<OrderedTick<&'static Fluid>>,
    pub random_ticks: Vec<RandomTickSample>,
}

#[derive(Clone, Copy)]
pub struct RandomTickSample {
    pub position: BlockPos,
    pub tick_block: bool,
    pub tick_fluid: bool,
}

pub struct LevelFolder {
    /// Managed storage must never replace unreadable data with generated terrain or entities.
    pub managed: bool,
    pub base_dimension: Option<PathBuf>,
    pub root_folder: PathBuf,
    pub dim_folder: PathBuf,
    pub region_folder: PathBuf,
    pub entities_folder: PathBuf,
    pub poi_folder: PathBuf,
}

/// Defers unload of a generated vein's owner while its pending work is
/// recorded, or of a neighboring chunk while water can flow into it.
pub struct VeinOwner<'a> {
    level: &'a Level,
    pos: Vector2<i32>,
}

impl Drop for VeinOwner<'_> {
    fn drop(&mut self) {
        self.level
            .finishing_veins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.pos);
    }
}

impl LevelFolder {
    pub fn open(
        root_folder: PathBuf,
        dimension: &Dimension,
        chunk_config: &ChunkConfig,
    ) -> Result<Self, ChunkConversionError> {
        Self::open_with_capabilities(
            root_folder,
            dimension,
            chunk_config,
            SubsystemCapabilities::default(),
        )
    }

    pub fn open_with_capabilities(
        root_folder: PathBuf,
        dimension: &Dimension,
        chunk_config: &ChunkConfig,
        capabilities: SubsystemCapabilities,
    ) -> Result<Self, ChunkConversionError> {
        Self::open_storage(
            root_folder,
            dimension,
            chunk_config,
            capabilities,
            &StoragePolicy::Standalone,
            false,
        )
    }

    fn open_storage(
        root_folder: PathBuf,
        dimension: &Dimension,
        chunk_config: &ChunkConfig,
        capabilities: SubsystemCapabilities,
        storage: &StoragePolicy,
        diskless: bool,
    ) -> Result<Self, ChunkConversionError> {
        let base_dimension = storage
            .base()
            .map(|base| Level::dimension_folder(base, dimension));
        if base_dimension.is_some() && !matches!(chunk_config, ChunkConfig::Pump) {
            return Err(std::io::Error::other("Only Pump storage supports base regions").into());
        }
        let dim_folder = Level::dimension_folder(&root_folder, dimension);
        let region_folder = dim_folder.join("region");
        let entities_folder = dim_folder.join("entities");
        let poi_folder = dim_folder.join("poi");

        if diskless {
            if capabilities.chunk_saving || root_folder.try_exists()? {
                return Err(
                    std::io::Error::other("static world requires an absent upper layer").into(),
                );
            }
        } else {
            std::fs::create_dir_all(&region_folder)?;
            std::fs::create_dir_all(&entities_folder)?;
            std::fs::create_dir_all(&poi_folder)?;
        }

        let target_format = RegionFormat::from_config(chunk_config);
        for folder in [&region_folder, &entities_folder] {
            if diskless {
                continue;
            }
            if !capabilities.chunk_saving || !matches!(storage, StoragePolicy::Standalone) {
                // Conversion can delete source regions. Refuse an incompatible
                // world instead of treating its existing chunks as missing.
                for entry in std::fs::read_dir(folder)? {
                    if let Some((_, format)) =
                        entry?.file_name().to_str().and_then(parse_region_file_name)
                        && format != target_format
                    {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "Region conversion requires an explicit writable copy",
                        )
                        .into());
                    }
                }
                continue;
            }
            let stats = convert_folder(folder, chunk_config, true).inspect_err(|err| {
                error!(
                    "Failed converting region files in {} to {} format: {err}",
                    folder.display(),
                    target_format.name()
                );
            })?;
            if stats.regions_converted > 0 {
                info!(
                    "Converted {} region(s) ({} chunk(s)) in {} to {} format",
                    stats.regions_converted,
                    stats.chunks_converted,
                    folder.display(),
                    target_format.name()
                );
            }
        }

        Ok(Self {
            managed: matches!(storage, StoragePolicy::Managed { .. }),
            base_dimension,
            root_folder,
            dim_folder,
            region_folder,
            entities_folder,
            poi_folder,
        })
    }
}

/// Keeps one chunk at full level through a read or a deferred delivery.
#[derive(Debug)]
pub struct FetchTicket {
    level: Weak<Level>,
    pos: Vector2<i32>,
}

impl FetchTicket {
    pub const fn position(&self) -> Vector2<i32> {
        self.pos
    }
}

impl Drop for FetchTicket {
    fn drop(&mut self) {
        let Some(level) = self.level.upgrade() else {
            return;
        };
        let mut loading = level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loading.remove_force_ticket(self.pos);
        loading.send_change();
    }
}

impl Level {
    pub fn from_root_folder(
        level_config: &LevelConfig,
        root_folder: PathBuf,
        seed: i64,
        dimension: Dimension,
    ) -> std::io::Result<Arc<Self>> {
        Self::from_root_folder_with_options(
            level_config,
            root_folder,
            seed,
            dimension,
            &LevelOptions::default(),
        )
    }

    pub fn from_root_folder_with_options(
        level_config: &LevelConfig,
        root_folder: PathBuf,
        seed: i64,
        dimension: Dimension,
        options: &LevelOptions,
    ) -> std::io::Result<Arc<Self>> {
        let settings = read_world_gen_settings(&root_folder);
        let generator = settings
            .as_ref()
            .and_then(|settings| settings.dimensions.get(dimension.minecraft_name))
            .map(|settings| &settings.generator);
        Self::from_root_folder_with_generator_and_options(
            level_config,
            root_folder,
            seed,
            dimension,
            generator,
            options,
        )
        .map_err(|err| match err {
            ChunkConversionError::Io(err) => err,
            other => std::io::Error::other(other),
        })
    }

    /// Opens a level with the generator selected by the caller.
    pub fn from_root_folder_with_generator(
        level_config: &LevelConfig,
        root_folder: PathBuf,
        seed: i64,
        dimension: Dimension,
        generator: Option<&Generator>,
    ) -> Result<Arc<Self>, ChunkConversionError> {
        Self::from_root_folder_with_generator_and_options(
            level_config,
            root_folder,
            seed,
            dimension,
            generator,
            &LevelOptions::default(),
        )
    }

    pub fn from_root_folder_with_generator_and_options(
        level_config: &LevelConfig,
        root_folder: PathBuf,
        seed: i64,
        dimension: Dimension,
        generator: Option<&Generator>,
        options: &LevelOptions,
    ) -> Result<Arc<Self>, ChunkConversionError> {
        let seed = Seed(seed as u64);
        let world_gen = match options.missing_chunks {
            #[cfg(feature = "worldgen")]
            MissingChunkPolicy::Generate => Self::configured_generator(seed, dimension, generator),
            #[cfg(not(feature = "worldgen"))]
            MissingChunkPolicy::Generate => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "worldgen is not compiled in",
                )
                .into());
            }
            MissingChunkPolicy::Empty | MissingChunkPolicy::Reject => {
                Self::stored_terrain(seed, dimension, generator)
            }
        };
        let folder = options.executors.install_io(|| {
            LevelFolder::open_storage(
                root_folder,
                world_gen.dimension(),
                &level_config.chunk,
                options.capabilities,
                &options.storage,
                options.static_world.is_some(),
            )
        })?;
        Ok(Self::from_folder_with_world_generator_and_options(
            level_config,
            folder,
            world_gen,
            options,
        ))
    }

    // Chunk decoding and Java login still need the dimension, seed and flat flag.
    // A published noise world does not need noise routers or a structure cache.
    fn stored_terrain(
        seed: Seed,
        dimension: Dimension,
        generator: Option<&Generator>,
    ) -> Arc<WorldGenerator> {
        use crate::generation::generator::{CustomChunkGenerator, flat::FlatGenerator};

        if let Some(flat) = generator.filter(|g| g.generator_type == "minecraft:flat") {
            let biome = flat
                .settings
                .as_ref()
                .and_then(crate::world_info::GeneratorSettings::as_flat_settings)
                .map_or_else(|| "minecraft:plains".to_owned(), |settings| settings.biome);
            return Arc::new(WorldGenerator::Flat(Box::new(FlatGenerator::new(
                seed,
                dimension,
                Vec::new(),
                biome,
            ))));
        }

        struct StoredTerrain(Seed, Dimension);
        impl CustomChunkGenerator for StoredTerrain {
            fn dimension(&self) -> &Dimension {
                &self.1
            }

            fn seed(&self) -> u64 {
                self.0.0
            }
        }
        Arc::new(WorldGenerator::Custom(Arc::new(StoredTerrain(
            seed, dimension,
        ))))
    }

    /// Resolves vanilla generation settings without opening or converting world storage.
    #[cfg(feature = "worldgen")]
    #[must_use]
    pub fn configured_generator(
        seed: Seed,
        dimension: Dimension,
        generator: Option<&Generator>,
    ) -> Arc<WorldGenerator> {
        let mut is_flat = false;
        let mut flat_layers = Vec::new();
        let mut flat_biome = "minecraft:plains".to_string();
        let mut generator_settings_name: Option<String> = None;
        let mut biome_source: Option<crate::world_info::BiomeSource> = None;
        let mut structure_overrides: Option<Vec<String>> = None;

        if let Some(generator) = generator {
            biome_source.clone_from(&generator.biome_source);

            if generator.generator_type == "minecraft:flat" {
                is_flat = true;
                let flat_settings = generator
                    .settings
                    .as_ref()
                    .and_then(crate::world_info::GeneratorSettings::as_flat_settings)
                    .or_else(|| {
                        crate::world_info::FlatLevelGeneratorPreset::from_name("classic_flat")
                            .map(|p| p.settings)
                    });
                if let Some(flat_settings) = flat_settings {
                    flat_layers = flat_settings.to_flat_layers();
                    structure_overrides = flat_settings.structure_overrides_vec();
                    flat_biome = flat_settings.biome;
                }
            } else if let Some(crate::world_info::GeneratorSettings::Reference(s)) =
                &generator.settings
            {
                generator_settings_name = Some(s.clone());
            }
        }

        Arc::from(get_world_gen_with_all_settings(
            seed,
            dimension,
            is_flat,
            flat_layers,
            flat_biome,
            generator_settings_name.as_deref(),
            biome_source.as_ref(),
            structure_overrides.as_deref(),
        ))
    }

    /// Resolves the actual storage directory, including pre-26.2 layouts.
    #[must_use]
    pub fn dimension_folder(root_folder: &std::path::Path, dimension: &Dimension) -> PathBuf {
        let (namespace, name) = match dimension.minecraft_name.split_once(':') {
            Some((ns, n)) => (ns, n),
            None => ("minecraft", dimension.minecraft_name),
        };

        // 26.2 canonical layout: root_folder/dimensions/<namespace>/<name>
        let canonical_dim_folder = root_folder.join("dimensions").join(namespace).join(name);

        // Check if canonical 26.2 folder exists, or fall back to pre-26.2 legacy folders
        if canonical_dim_folder.exists() {
            canonical_dim_folder
        } else if dimension.minecraft_name == Dimension::OVERWORLD.minecraft_name
            && root_folder.join("region").exists()
        {
            root_folder.to_path_buf()
        } else if dimension.minecraft_name == Dimension::THE_NETHER.minecraft_name
            && root_folder.join("DIM-1").join("region").exists()
        {
            root_folder.join("DIM-1")
        } else if dimension.minecraft_name == Dimension::THE_END.minecraft_name
            && root_folder.join("DIM1").join("region").exists()
        {
            root_folder.join("DIM1")
        } else {
            canonical_dim_folder
        }
    }

    /// Starts the chunk scheduler with the resolved generator and storage.
    #[must_use]
    pub fn from_folder_with_world_generator(
        level_config: &LevelConfig,
        folder: LevelFolder,
        world_gen: Arc<WorldGenerator>,
    ) -> Arc<Self> {
        Self::from_folder_with_world_generator_and_options(
            level_config,
            folder,
            world_gen,
            &LevelOptions::default(),
        )
    }

    #[must_use]
    pub fn from_folder_with_world_generator_and_options(
        level_config: &LevelConfig,
        folder: LevelFolder,
        world_gen: Arc<WorldGenerator>,
        options: &LevelOptions,
    ) -> Arc<Self> {
        let seed = Seed(world_gen.seed());
        let executors = &options.executors;
        if executors.chunk_io.is_none() {
            crate::chunk::io::init_io_pool(level_config.chunk_io_threads);
        }
        let level_folder = Arc::new(folder);

        let missing_chunks = match options.missing_chunks {
            MissingChunkPolicy::Generate if !cfg!(feature = "worldgen") => {
                MissingChunkPolicy::Reject
            }
            policy => policy,
        };
        #[cfg(feature = "worldgen")]
        if missing_chunks == MissingChunkPolicy::Generate
            && let Some(cache) = world_gen.global_structure_cache()
        {
            if let Some(pool) = &executors.generation {
                cache.prepare_strongholds_on(pool);
            } else {
                cache.ensure_strongholds_generated();
            }
        }

        let chunk_saver = Arc::new(ChunkSaver::new(&level_config.chunk, executors));
        let entity_saver = Arc::new(EntitySaver::new(&level_config.chunk, executors));

        let pending_entity_generations = Arc::new(DashMap::new());
        let level_channel = Arc::new(LevelChannel::new());
        let (checkpoints, checkpoint_rx) = mpsc::channel(1);
        let thread_tracker = Mutex::new(Vec::new());
        let listener = Arc::new(ChunkListener::new());
        let rt_handle = OnceLock::new();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let _ = rt_handle.set(handle);
        }

        let mut capabilities = options.capabilities;
        capabilities.chunk_saving &= cfg!(feature = "world-write");
        capabilities.dynamic_light &= cfg!(feature = "dynamic-light");
        let level_ref = Arc::new(Self {
            work: SubsystemWork::default(),
            executors: executors.clone(),
            static_world: options.static_world,
            capabilities,
            missing_chunks,
            keep_changes: options.keep_changes && !capabilities.chunk_saving,
            seed,
            biome_zoom_seed: crate::biome::hash_seed(seed.0),
            world_portal: ArcSwap::new(Arc::new(None)),
            chunk_save_hook: ArcSwap::new(Arc::new(None)),
            world_gen: ArcSwap::new(world_gen),
            level_folder,
            // A static world already has validated light. Preserve it, including
            // the empty-chunk policy's open sky and zero block light.
            lighting_config: match level_config.lighting {
                _ if options.static_world.is_some() => LightingEngineConfig::Default,
                LightingEngineConfig::Default if !capabilities.dynamic_light => {
                    LightingEngineConfig::Full
                }
                other => other,
            },
            light_engine: DynamicLightEngine::new(),
            chunk_saver,
            entity_saver,
            schedule_tick_counts: AtomicU64::new(0),
            loaded_chunks: Arc::default(),
            io_lock: Arc::default(),
            loaded_chunk_changes: Arc::new(SegQueue::new()),
            finishing_veins: Mutex::default(),
            loaded_entity_chunks: Arc::default(),
            kept_chunks: DashMap::default(),
            match_air: OnceLock::new(),
            chunks_with_scheduled_ticks: Arc::new(dashmap::DashSet::new()),
            chunk_loading: Mutex::new(ChunkLoading::new(level_channel.clone())),
            chunk_watchers: Arc::new(DashMap::new()),
            tasks: TaskTracker::new(),
            rt_handle,
            chunk_system_tasks: TaskTracker::new(),
            cancel_token: CancellationToken::new(),
            stop_fetches: CancellationToken::new(),
            shut_down_chunk_system: AtomicBool::new(false),
            should_save: AtomicBool::new(false),
            checkpoints,
            checkpoint_lock: tokio::sync::Mutex::new(()),
            region_writes: tokio::sync::RwLock::new(()),
            write_error: Mutex::default(),
            should_unload: AtomicBool::new(false),
            save_enabled: AtomicBool::new(true),
            autosave_ticks: if capabilities.chunk_saving {
                level_config.autosave_ticks
            } else {
                0
            },
            pending_entity_generations,
            level_channel: level_channel.clone(),
            thread_tracker,
            chunk_listener: listener.clone(),
        });

        GenerationSchedule::create(
            4,
            level_ref.clone(),
            level_channel,
            listener,
            checkpoint_rx,
            level_ref
                .thread_tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_mut(),
        );

        level_ref
    }

    pub(crate) fn chunk_save_hook(&self) -> Option<Arc<dyn ChunkSaveHook>> {
        self.chunk_save_hook
            .load()
            .as_ref()
            .as_ref()
            .and_then(Weak::upgrade)
    }

    pub fn set_world_gen(&self, generator: Arc<WorldGenerator>) {
        self.world_gen.store(generator);
    }

    #[must_use]
    pub fn world_gen(&self) -> Arc<WorldGenerator> {
        self.world_gen.load_full()
    }

    pub fn spawn_entity_generation(self: &Arc<Self>, pos: Vector2<i32>) {
        let arc_chunk = self
            .loaded_entity_chunks
            .entry(pos)
            .or_insert_with(|| {
                Arc::new(ChunkEntityData {
                    x: pos.x,
                    z: pos.y,
                    data: std::sync::Mutex::new(Vec::new()),
                    live: AtomicBool::new(false),
                    dirty: AtomicBool::new(false),
                })
            })
            .clone();

        if let Some((_, waiters)) = self.pending_entity_generations.remove(&pos) {
            for tx in waiters {
                let _ = tx.send(arc_chunk.clone());
            }
        }
    }

    /// Spawns a task associated with this world. All tasks spawned with this method are awaited
    /// when the client. This means tasks should complete in a reasonable (no looping) amount of time.
    pub fn spawn_task<F>(&self, task: F) -> Option<JoinHandle<F::Output>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        if let Some(handle) = self.rt_handle.get() {
            Some(self.tasks.spawn_on(task, handle))
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let _ = self.rt_handle.set(handle.clone());
            Some(self.tasks.spawn_on(task, &handle))
        } else {
            None
        }
    }

    pub async fn shutdown(&self) {
        if let Err(error) = self.shutdown_result().await {
            error!(%error, "Level shutdown failed");
        }
    }

    pub async fn shutdown_result(&self) -> Result<(), String> {
        let _checkpoint = self.checkpoint_lock.lock().await;
        let world_id = self.level_folder.root_folder.display();
        info!("Saving level ({})...", world_id);
        self.cancel_token.cancel();
        self.stop_fetches.cancel();
        self.shut_down_chunk_system.store(true, Ordering::Relaxed);
        self.level_channel.notify();

        self.tasks.close();
        self.chunk_system_tasks.close();

        let handles = {
            let mut lock = self
                .thread_tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            lock.drain(..).collect::<Vec<_>>()
        };

        let handle_count = handles.len();
        info!("Joining {} threads for {}...", handle_count, world_id);
        // Never release a host's directory lease while the scheduler can enqueue writes.
        let joined = tokio::task::spawn_blocking(move || {
            handles
                .into_iter()
                .map(thread::JoinHandle::join)
                .filter(Result::is_err)
                .count()
        })
        .await;
        if !matches!(joined, Ok(0)) {
            self.record_write_error("Chunk scheduler failed during shutdown".into());
        }

        self.tasks.wait().await;
        self.chunk_system_tasks.wait().await;

        if !self
            .io_lock
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            self.record_write_error("Chunk writer stopped with outstanding writes".into());
        }
        self.save_entity_regions().await;
        self.loaded_entity_chunks.clear();
        self.kept_chunks.clear();
        self.flush_all_regions().await
    }

    /// Queue the barrier behind unloads and the scheduler's live block-entity
    /// snapshot. Wait for the writer before syncing both sets of region files.
    pub async fn checkpoint(&self) -> Result<(), String> {
        if !self.capabilities.chunk_saving {
            return Ok(());
        }
        let _checkpoint = self.checkpoint_lock.lock().await;
        let (done, completion) = oneshot::channel();
        self.checkpoints
            .send(done)
            .await
            .map_err(|_| "Chunk scheduler stopped")?;
        self.should_save.store(true, Ordering::SeqCst);
        self.level_channel.notify();
        completion
            .await
            .map_err(|_| "Chunk writer stopped before checkpoint")?;
        self.save_entity_regions().await;
        self.flush_all_regions().await
    }

    async fn save_entity_regions(&self) {
        if !cfg!(feature = "world-write") || !self.capabilities.chunk_saving {
            return;
        }
        let chunks_to_write = self
            .loaded_entity_chunks
            .iter()
            .map(|chunk| (*chunk.key(), chunk.value().clone()))
            .collect::<Vec<_>>();
        self.write_entity_chunks(chunks_to_write).await;
    }

    pub fn record_write_error(&self, error: String) {
        error!(%error, "Background world write failed");
        self.write_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert(error);
    }

    /// Syncs block and entity region files and closes those with no pending I/O.
    pub async fn flush_all_regions(&self) -> Result<(), String> {
        self.freeze_regions().await.map(drop)
    }

    /// Wait for in-flight terrain and entity writes, sync their results and
    /// retain the exclusive permit while the host verifies its snapshot.
    /// Never wait for a scheduler barrier while holding this permit.
    pub async fn freeze_regions(&self) -> Result<tokio::sync::RwLockWriteGuard<'_, ()>, String> {
        let guard = self.region_writes.write().await;
        let world_id = self.level_folder.root_folder.display();
        info!("Flushing chunk data to disk for {}...", world_id);
        let terrain = self
            .chunk_saver
            .flush_all()
            .await
            .map_err(|err| format!("Failed to flush terrain: {err}"));
        info!("Flushing entity data to disk for {}...", world_id);
        let entities = self
            .entity_saver
            .flush_all()
            .await
            .map_err(|err| format!("Failed to flush entities: {err}"));
        let background = self
            .write_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        background.map_or(Ok(()), Err).and(terrain).and(entities)?;
        if !self
            .io_lock
            .2
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            return Err(
                "Some chunks could not be saved. Restart before publishing a snapshot.".into(),
            );
        }
        Ok(guard)
    }

    /// Writes region files whose saved chunks have waited long enough.
    pub async fn flush_due_regions(&self) {
        let _write = self.region_writes.read().await;
        if let Err(error) = self.chunk_saver.flush_due().await {
            self.record_write_error(format!("Failed to flush terrain: {error}"));
        }
        if let Err(error) = self.entity_saver.flush_due().await {
            self.record_write_error(format!("Failed to flush entities: {error}"));
        }
    }

    pub fn loaded_chunk_count(&self) -> usize {
        self.loaded_chunks.len()
    }

    pub fn list_cached(&self) {
        for entry in self.loaded_chunks.iter() {
            debug!("In map: {:?}", entry.key());
        }
    }

    /// Marks chunks as "watched" by a unique player. When no players are watching a chunk,
    /// it is removed from memory. Should only be called on chunks the player was not watching
    /// before
    pub fn mark_chunks_as_newly_watched(&self, chunks: &[Vector2<i32>]) {
        for chunk in chunks {
            self.chunk_watchers
                .entry(*chunk)
                .and_modify(|count| *count = count.saturating_add(1))
                .or_insert(1);
        }
    }

    /// Marks chunks no longer "watched" by a unique player. When no players are watching a chunk,
    /// it is removed from memory. Should only be called on chunks the player was watching before
    pub fn mark_chunks_as_not_watched(
        &self,
        chunks: impl IntoIterator<Item = impl std::borrow::Borrow<Vector2<i32>>>,
    ) -> Vec<Vector2<i32>> {
        let mut chunks_to_clean = Vec::new();

        for chunk in chunks {
            let chunk = chunk.borrow();
            if let Entry::Occupied(mut entry) = self.chunk_watchers.entry(*chunk) {
                *entry.get_mut() = entry.get().saturating_sub(1);
                if *entry.get() == 0 {
                    entry.remove();
                    chunks_to_clean.push(*chunk);
                }
            }
        }

        chunks_to_clean
    }

    /// Returns whether the chunk should be removed from memory
    #[inline]
    pub fn mark_chunk_as_not_watched(&self, chunk: Vector2<i32>) -> bool {
        !self.mark_chunks_as_not_watched([chunk]).is_empty()
    }

    /// A player watcher or direct loading ticket keeps this chunk's entities in memory.
    pub fn is_chunk_retained(&self, chunk: &Vector2<i32>) -> bool {
        self.chunk_watchers
            .get(chunk)
            .is_some_and(|count| *count != 0)
            || self.has_loading_ticket(*chunk)
    }

    fn has_loading_ticket(&self, chunk: Vector2<i32>) -> bool {
        self.chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ticket
            .contains_key(&chunk)
    }

    pub fn clean_entity_chunks(
        self: &Arc<Self>,
        chunks: impl IntoIterator<Item = impl std::borrow::Borrow<Vector2<i32>>>,
    ) {
        let chunks_to_process: Vec<_> = chunks
            .into_iter()
            .filter_map(|pos_borrow| {
                let pos = pos_borrow.borrow();
                let watchers = self.chunk_watchers.entry(*pos);
                if matches!(&watchers, Entry::Occupied(entry) if *entry.get() != 0) {
                    return None;
                }

                let loading = self
                    .chunk_loading
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if loading.ticket.contains_key(pos) {
                    return None;
                }

                self.loaded_entity_chunks
                    .get(pos)
                    .map(|chunk| (*pos, chunk.clone()))
            })
            .collect();

        if chunks_to_process.is_empty() {
            return;
        }

        let level = self.clone();
        self.spawn_task(async move {
            debug!("Writing {} entity chunks to disk", chunks_to_process.len());
            level.write_entity_chunks(chunks_to_process.clone()).await;

            for (pos, saved_chunk) in chunks_to_process {
                let watchers = level.chunk_watchers.entry(pos);
                if matches!(&watchers, Entry::Occupied(entry) if *entry.get() != 0) {
                    continue;
                }

                let loading = level
                    .chunk_loading
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if loading.ticket.contains_key(&pos) {
                    continue;
                }

                // Asked while the entry is locked. A snapshot marks the chunk dirty and then
                // looks it up, so it finds it here or knows that it is gone.
                if let Entry::Occupied(entry) = level.loaded_entity_chunks.entry(pos)
                    && Arc::ptr_eq(entry.get(), &saved_chunk)
                    && !saved_chunk.live.load(Ordering::Acquire)
                    && !((level.capabilities.chunk_saving || level.keep_changes)
                        && saved_chunk.is_dirty())
                {
                    entry.remove();
                }
            }
        });
    }

    pub fn get_tick_data(
        &self,
        active_chunks: &FxHashSet<Vector2<i32>>,
        random_tick_speed: i64,
    ) -> TickData {
        if !self.capabilities.block_ticks && !self.capabilities.fluids {
            return TickData::default();
        }
        let samples_per_section = random_tick_speed.max(0);

        let mut ticks = TickData {
            block_ticks: Vec::new(),
            fluid_ticks: Vec::new(),
            random_ticks: Vec::with_capacity(active_chunks.len() * 3),
        };

        // 1. Process active chunks (random ticks, block entities)
        for pos in active_chunks {
            if let Some(chunk) = self.loaded_chunks.get(pos) {
                let chunk = chunk.value();
                let chunk_x_base = chunk.x * 16;
                let chunk_z_base = chunk.z * 16;
                let section_count = chunk.section.count;

                // Use the bitmask to skip sections
                let mask = chunk.section.randomly_ticking_mask.load();
                if mask.iter().any(|&word| word != 0) {
                    let sections = chunk
                        .section
                        .block_sections
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let min_y = chunk.section.min_y;

                    for i in crate::chunk::iter_random_tick_sections(mask)
                        .take_while(|&i| i < section_count.min(sections.len()))
                    {
                        let y_base = min_y + (i as i32 * 16);
                        for _ in 0..samples_per_section {
                            let r = rand::random::<u32>();
                            let x_offset = (r & 0xF) as usize;
                            let z_offset = (r >> 8 & 0xF) as usize;
                            let y_in_section = ((r >> 4) & 0xF) as usize;

                            let block_state_id = sections[i].get(x_offset, y_in_section, z_offset);
                            let tick_block =
                                self.capabilities.block_ticks && has_random_ticks(block_state_id);
                            let tick_fluid = self.capabilities.fluids
                                && has_random_ticking_fluid(block_state_id);
                            if tick_block || tick_fluid {
                                ticks.random_ticks.push(RandomTickSample {
                                    position: BlockPos::new(
                                        chunk_x_base + x_offset as i32,
                                        y_base + y_in_section as i32,
                                        chunk_z_base + z_offset as i32,
                                    ),
                                    tick_block,
                                    tick_fluid,
                                });
                            }
                        }
                    }
                }
            }
        }

        // 2. Process chunks with scheduled ticks
        // We collect keys first to avoid holding DashSet shard lock while accessing loaded_chunks (deadlock risk)
        let scheduled_chunk_pos: Vec<_> = self
            .chunks_with_scheduled_ticks
            .iter()
            .map(|p| *p)
            .collect();
        for pos in scheduled_chunk_pos {
            if let Some(chunk) = self.loaded_chunks.get(&pos) {
                let chunk = chunk.value();
                // Once time advances on a snapshot queue, unloading must not
                // restore its original delay or resurrect consumed work.
                if self.keep_changes {
                    chunk.mark_dirty(true);
                }
                // Leave disabled queues intact for a subsequent full simulation.
                if self.capabilities.block_ticks {
                    ticks.block_ticks.append(&mut chunk.block_ticks.step_tick());
                }
                if self.capabilities.fluids {
                    ticks.fluid_ticks.append(&mut chunk.fluid_ticks.step_tick());
                }

                // Enqueue releases the queue lock before registering the chunk.
                self.chunks_with_scheduled_ticks.remove_if(&pos, |_| {
                    !(self.capabilities.block_ticks && chunk.block_ticks.has_ticks()
                        || self.capabilities.fluids && chunk.fluid_ticks.has_ticks())
                });
            } else if let dashmap::mapref::entry::Entry::Vacant(_entry) =
                self.loaded_chunks.entry(pos)
            {
                self.chunks_with_scheduled_ticks.remove(&pos);
            }
        }

        ticks.block_ticks.sort_unstable();
        ticks.fluid_ticks.sort_unstable();

        ticks
    }

    pub fn clean_entity_chunk(self: &Arc<Self>, chunk: &Vector2<i32>) {
        self.clean_entity_chunks([*chunk]);
    }

    pub fn is_chunk_watched(&self, chunk: &Vector2<i32>) -> bool {
        self.chunk_watchers.get(chunk).is_some()
    }

    pub fn clean_memory(self: &Arc<Self>) -> Vec<Vector2<i32>> {
        self.chunk_watchers.retain(|_, watcher| *watcher != 0);
        let ticketed: FxHashSet<_> = self
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ticket
            .keys()
            .copied()
            .collect();

        // The eviction task locks watchers before entity chunks.
        let mut entity_chunks_to_remove: Vec<_> = self
            .loaded_entity_chunks
            .iter()
            // Kept records have nothing left to save and are never evicted.
            .filter(|entry| {
                !(self.keep_changes && entry.is_dirty() && !entry.live.load(Ordering::Acquire))
            })
            .map(|entry| *entry.key())
            .collect();
        entity_chunks_to_remove
            .retain(|pos| !self.chunk_watchers.contains_key(pos) && !ticketed.contains(pos));

        // We do not clean them here because we want the caller to save any active entities in them first.

        // if the difference is too big, we can shrink the loaded chunks
        // (1024 chunks is the equivalent to a 32x32 chunks area)
        if self.chunk_watchers.capacity() - self.chunk_watchers.len() >= 4096 {
            self.chunk_watchers.shrink_to_fit();
        }

        if self.loaded_chunks.capacity() - self.loaded_chunks.len() >= 4096 {
            self.loaded_chunks.shrink_to_fit();
        }

        if self.loaded_entity_chunks.capacity() - self.loaded_entity_chunks.len() >= 4096 {
            self.loaded_entity_chunks.shrink_to_fit();
        }
        entity_chunks_to_remove
    }

    pub async fn get_or_fetch_chunk<R, F: Fn(&SyncChunk) -> R>(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        f: F,
    ) -> R {
        // Preserve the infallible API without publishing or saving a replacement chunk.
        self.try_get_or_fetch_chunk(pos, &f)
            .await
            .unwrap_or_else(|| f(&ChunkData::empty_sync(pos.x, pos.y)))
    }

    /// An explicit generation request must respect the policy even on a cache hit.
    pub async fn request_generation(
        self: &Arc<Self>,
        pos: Vector2<i32>,
    ) -> Result<SyncChunk, ChunkRequestError> {
        if self.missing_chunks != MissingChunkPolicy::Generate {
            return Err(ChunkRequestError::GenerationDisabled);
        }
        self.try_get_or_fetch_chunk(pos, Arc::clone)
            .await
            .ok_or(ChunkRequestError::Unavailable)
    }

    /// Returns None for a refused missing chunk or an unavailable saved chunk.
    pub async fn try_get_or_fetch_chunk<R, F: Fn(&SyncChunk) -> R>(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        f: F,
    ) -> Option<R> {
        if let Some(res) = self.read_chunk_sync(&pos, &f) {
            return Some(res);
        }
        self.fetch_chunk(pos, f).await
    }

    /// Returns whether the chunk at `pos` is currently loaded, kept in memory or exists on disk.
    pub async fn is_chunk_generated(&self, pos: Vector2<i32>) -> bool {
        if self.is_chunk_loaded(&pos) || self.kept_chunks.contains_key(&pos) {
            return true;
        }
        self.chunk_saver
            .is_chunk_generated(&self.level_folder, pos)
            .await
    }

    /// Deletes an unloaded chunk (and its entity chunk) from disk storage.
    /// Returns `false` when saving is disabled or the chunk is loaded or absent.
    pub async fn delete_chunk(&self, pos: Vector2<i32>) -> bool {
        if !self.capabilities.chunk_saving || self.is_chunk_loaded(&pos) {
            return false;
        }
        let _write = self.region_writes.read().await;
        let chunk_deleted = self.chunk_saver.delete_chunk(&self.level_folder, pos).await;
        let entity_deleted = self
            .entity_saver
            .delete_chunk(&self.level_folder, pos)
            .await;
        chunk_deleted || entity_deleted
    }

    pub fn loaded_chunk_changes(&self) -> impl Iterator<Item = LoadedChunkChange> + '_ {
        std::iter::from_fn(|| self.loaded_chunk_changes.pop())
    }

    #[must_use]
    pub fn fetch_ticket(self: &Arc<Self>, pos: Vector2<i32>) -> FetchTicket {
        let mut loading = self
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loading.add_force_ticket(pos);
        loading.send_change();
        FetchTicket {
            level: Arc::downgrade(self),
            pos,
        }
    }

    async fn fetch_chunk<R>(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        f: impl Fn(&SyncChunk) -> R,
    ) -> Option<R> {
        let recv = self.chunk_listener.add_single_chunk_listener(pos);
        let _ticket = self.fetch_ticket(pos);
        // The scheduler drops listeners for chunks waiting on a plugin.
        self.stop_fetches
            .run_until_cancelled(recv)
            .await?
            .ok()?
            .inspect_err(|err| {
                error!("Failed to fetch chunk ({}, {}): {err}", pos.x, pos.y);
            })
            .ok()?;
        // The scheduler publishes before notifying listeners. Resolve its
        // current copy while still holding the ticket, without republishing.
        self.read_chunk_sync(&pos, f)
    }

    async fn load_single_entity_chunk(
        &self,
        pos: Vector2<i32>,
    ) -> Result<(SyncEntityChunk, bool), ChunkReadingError> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        self.entity_saver
            .fetch_chunks(&self.level_folder, &[pos], tx)
            .await;

        match rx.recv().await {
            Some(LoadedData::Loaded(chunk)) => Ok((chunk, false)),
            Some(LoadedData::Error((_, err))) => Err(err),
            _ => Err(ChunkReadingError::ChunkNotExist),
        }
    }

    fn cache_entity_chunk(&self, pos: Vector2<i32>, chunk: SyncEntityChunk) -> SyncEntityChunk {
        self.loaded_entity_chunks
            .entry(pos)
            .or_insert(chunk)
            .clone()
    }

    pub fn receive_entity_chunks(
        self: &Arc<Self>,
        chunks: Vec<Vector2<i32>>,
    ) -> Receiver<(Weak<ChunkEntityData>, bool)> {
        let (sender, receiver) = mpsc::channel(64);
        let level = self.clone();

        self.spawn_task(async move {
            let cancel_notifier = level.cancel_token.cancelled();

            let fetch_task = async {
                let to_fetch: Vec<_> = chunks
                    .iter()
                    .filter(|pos| {
                        level.loaded_entity_chunks.get(pos).is_none_or(|chunk| {
                            let _ = sender.try_send((Arc::downgrade(chunk.value()), false));
                            false // Don't fetch
                        })
                    })
                    .copied()
                    .collect();

                if !to_fetch.is_empty() {
                    let (tx, mut rx) = tokio::sync::mpsc::channel::<
                        LoadedData<SyncEntityChunk, ChunkReadingError>,
                    >(to_fetch.len());

                    level
                        .entity_saver
                        .fetch_chunks(&level.level_folder, &to_fetch, tx)
                        .await;

                    while let Some(data) = rx.recv().await {
                        match data {
                            LoadedData::Loaded(chunk) => {
                                let pos = Vector2::new(chunk.x, chunk.z);
                                let chunk = level.cache_entity_chunk(pos, chunk);
                                let _ = sender.send((Arc::downgrade(&chunk), true)).await;
                            }
                            LoadedData::Error((pos, err))
                                if level.level_folder.managed || err.is_unsupported_data_version() =>
                            {
                                tracing::error!(
                                    "Refusing to load entity chunk ({}, {}) (leaving stored chunk untouched): {err}",
                                    pos.x,
                                    pos.y
                                );
                            }
                            LoadedData::Missing(pos) | LoadedData::Error((pos, _)) => {
                                let (tx, rx) = oneshot::channel();
                                match level.pending_entity_generations.entry(pos) {
                                    dashmap::mapref::entry::Entry::Occupied(mut entry) => {
                                        entry.get_mut().push(tx);
                                    }
                                    dashmap::mapref::entry::Entry::Vacant(entry) => {
                                        entry.insert(vec![tx]);
                                        level.spawn_entity_generation(pos);
                                    }
                                }
                                let sender_clone = sender.clone();
                                level.spawn_task(async move {
                                    if let Ok(chunk) = rx.await {
                                        let _ =
                                            sender_clone.send((Arc::downgrade(&chunk), true)).await;
                                    }
                                });
                            }
                        }
                    }
                }
            };

            select! {
                () = cancel_notifier => {},
                () = fetch_task => {}
            }
        });

        receiver
    }

    pub async fn get_entity_chunk(self: &Arc<Self>, pos: Vector2<i32>) -> SyncEntityChunk {
        if let Some(chunk) = self.loaded_entity_chunks.get(&pos) {
            return chunk.clone();
        }

        match self.load_single_entity_chunk(pos).await {
            Ok((chunk, _)) => self.cache_entity_chunk(pos, chunk),
            Err(err)
                if err.is_unsupported_data_version()
                    || (self.level_folder.managed
                        && !matches!(err, ChunkReadingError::ChunkNotExist)) =>
            {
                error!(
                    "Refusing to load entity chunk ({}, {}) (leaving stored chunk untouched): {err}",
                    pos.x, pos.y
                );
                // Return an uncached empty chunk so callers cannot save over the stored chunk.
                Arc::new(ChunkEntityData {
                    x: pos.x,
                    z: pos.y,
                    data: std::sync::Mutex::new(Vec::new()),
                    live: AtomicBool::new(false),
                    dirty: AtomicBool::new(false),
                })
            }
            Err(err) => {
                if !matches!(err, ChunkReadingError::ChunkNotExist) {
                    warn!("Failed to load entity chunk {},{}: {err}", pos.x, pos.y);
                }
                let (tx, rx) = oneshot::channel();
                match self.pending_entity_generations.entry(pos) {
                    dashmap::mapref::entry::Entry::Occupied(mut entry) => {
                        entry.get_mut().push(tx);
                    }
                    dashmap::mapref::entry::Entry::Vacant(entry) => {
                        entry.insert(vec![tx]);
                        self.spawn_entity_generation(pos);
                    }
                }
                rx.await.unwrap_or_else(|_| {
                    self.cache_entity_chunk(
                        pos,
                        Arc::new(ChunkEntityData {
                            x: pos.x,
                            z: pos.y,
                            data: std::sync::Mutex::new(Vec::new()),
                            live: AtomicBool::new(false),
                            dirty: AtomicBool::new(false),
                        }),
                    )
                })
            }
        }
    }

    #[must_use]
    pub const fn biome_zoom_seed(&self) -> i64 {
        self.biome_zoom_seed
    }

    pub fn get_block_state(&self, position: &BlockPos) -> BlockStateId {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        let id = self
            .read_chunk_sync(&chunk_coordinate, |chunk| {
                chunk.section.get_block_absolute_y(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                )
            })
            .flatten();

        id.unwrap_or(Block::VOID_AIR.default_state.id)
    }

    pub fn set_block_state(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
    ) -> BlockStateId {
        if self.static_world.is_some() {
            return self.get_block_state(position);
        }
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        self.read_chunk_sync(&chunk_coordinate, |chunk| {
            let replaced_block_state_id = chunk.set_block_absolute_y(
                relative.x as usize,
                relative.y,
                relative.z as usize,
                block_state_id,
            );
            if replaced_block_state_id != block_state_id {
                chunk.mark_dirty(true);
            }
            replaced_block_state_id
        })
        .unwrap_or(Block::VOID_AIR.default_state.id)
    }

    /// Persist loaded terrain and entity records before publishing dependent dimension data.
    pub async fn save_chunk_snapshot(
        &self,
        positions: &[Vector2<i32>],
    ) -> Result<(), crate::chunk::ChunkWritingError> {
        if !cfg!(feature = "world-write") || !self.capabilities.chunk_saving {
            return Err(crate::chunk::ChunkWritingError::IoError(
                std::io::Error::new(std::io::ErrorKind::Unsupported, "Chunk saving is disabled"),
            ));
        }
        let hook = self.chunk_save_hook();
        let mut terrain = Vec::new();
        let mut entities = Vec::new();
        for &pos in positions {
            if let Some(chunk) = self
                .loaded_chunks
                .get(&pos)
                .map(|entry| entry.value().clone())
            {
                if let Some(hook) = &hook {
                    hook.before_chunk_save(&chunk, false);
                }
                terrain.push((pos, chunk));
            } else if self
                .io_lock
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&pos)
            {
                // The unload hook or writer still owns the only copy. A later save can retry.
                return Err(crate::chunk::ChunkWritingError::IoError(
                    std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "Arena chunk is being saved",
                    ),
                ));
            }
            if let Some(chunk) = self.get_entity_chunk_sync(&pos) {
                entities.push((pos, chunk));
            }
        }
        let _write = self.region_writes.read().await;
        self.chunk_saver
            .save_chunks(&self.level_folder, terrain)
            .await?;
        self.chunk_saver.sync_regions(positions).await?;
        self.entity_saver
            .save_chunks(&self.level_folder, entities)
            .await?;
        self.entity_saver.sync_regions(positions).await
    }

    pub async fn write_chunks(&self, chunks_to_write: Vec<(Vector2<i32>, SyncChunk)>) -> bool {
        if !cfg!(feature = "world-write")
            || !self.capabilities.chunk_saving
            || chunks_to_write.is_empty()
        {
            return true;
        }

        let _write = self.region_writes.read().await;
        let chunk_saver = self.chunk_saver.clone();
        let level_folder = self.level_folder.clone();

        trace!("Sending chunks to ChunkIO {:}", chunks_to_write.len());
        if let Err(error) = chunk_saver
            .save_chunks(&level_folder, chunks_to_write)
            .await
        {
            self.record_write_error(format!("Failed to write terrain: {error}"));
            return false;
        }
        true
    }

    pub async fn write_entity_chunks(&self, chunks_to_write: Vec<(Vector2<i32>, SyncEntityChunk)>) {
        if !cfg!(feature = "world-write")
            || !self.capabilities.chunk_saving
            || chunks_to_write.is_empty()
        {
            return;
        }

        let _write = self.region_writes.read().await;
        let chunk_saver = self.entity_saver.clone();
        let level_folder = self.level_folder.clone();

        trace!("Sending chunks to ChunkIO {:}", chunks_to_write.len());
        if let Err(error) = chunk_saver
            .save_chunks(&level_folder, chunks_to_write)
            .await
        {
            self.record_write_error(format!("Failed to write entities: {error}"));
        }
    }

    pub fn is_chunk_loaded(&self, coordinates: &Vector2<i32>) -> bool {
        self.loaded_chunks.contains_key(coordinates)
    }

    /// Before requesting any terrain, distinguish known air from missing
    /// storage. The host's read policy still applies to every other chunk.
    pub fn define_match_air(
        &self,
        pinned: &[Vector2<i32>],
        terrain: &[(Vector2<i32>, bool)],
    ) -> Result<(), ChunkRequestError> {
        if !self.keep_changes || !self.capabilities.dynamic_light {
            return Err(ChunkRequestError::Unavailable);
        }
        let mut air: FxHashSet<_> = pinned.iter().copied().collect();
        for &(pos, stored) in terrain {
            if stored {
                air.remove(&pos);
            }
        }
        self.match_air
            .set(air)
            .map_err(|_| ChunkRequestError::Unavailable)
    }

    /// Changed chunks kept in memory after they unloaded, loaded again or not.
    #[must_use]
    pub fn kept_chunk_count(&self) -> usize {
        self.kept_chunks.len()
    }

    /// Keep a changed chunk that unloads. Call before its write lock is released.
    pub(crate) fn keep_chunk(&self, pos: Vector2<i32>, chunk: SyncChunk) {
        self.kept_chunks.insert(pos, chunk);
    }

    pub(crate) fn kept_chunk(&self, pos: &Vector2<i32>) -> Option<SyncChunk> {
        self.kept_chunks.get(pos).map(|chunk| chunk.clone())
    }

    /// Reserve before checking identity. The scheduler checks this set and
    /// removes the published chunk in the same critical section.
    /// Returns None if already reserved or no longer published with this
    /// identity. Drop the reservation before awaiting other work.
    #[must_use = "keep the reservation until the generated water update completes"]
    pub fn reserve_vein_owner(&self, owner: &SyncChunk) -> Option<VeinOwner<'_>> {
        let pos = Vector2::new(owner.x, owner.z);
        if !self
            .finishing_veins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pos)
        {
            return None;
        }
        let guard = VeinOwner { level: self, pos };
        (self.read_chunk_sync(&pos, |loaded| Arc::ptr_eq(loaded, owner)) == Some(true))
            .then_some(guard)
    }

    pub fn read_chunk_sync<R, F: Fn(&SyncChunk) -> R>(
        &self,
        coordinates: &Vector2<i32>,
        f: F,
    ) -> Option<R> {
        self.loaded_chunks.get(coordinates).map(|x| f(x.value()))
    }

    pub fn read_entity_chunk_sync<R, F: Fn(&SyncEntityChunk) -> R>(
        &self,
        coordinates: &Vector2<i32>,
        f: F,
    ) -> Option<R> {
        self.loaded_entity_chunks
            .get(coordinates)
            .map(|x| f(x.value()))
    }

    pub fn get_rough_biome(&self, position: &BlockPos) -> &'static Biome {
        self.get_rough_biome_id(position)
            .map_or(&Biome::THE_VOID, |id| {
                Biome::from_id(id).unwrap_or(&Biome::PLAINS)
            })
    }

    pub fn get_rough_biome_id(&self, position: &BlockPos) -> Option<u8> {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        let id = self.read_chunk_sync(&chunk_coordinate, |chunk| {
            chunk.section.get_rough_biome_absolute_y(
                relative.x as usize,
                relative.y,
                relative.z as usize,
            )
        });
        id.flatten()
    }

    /// Resolves a block biome using the same quart cells as the chunk sent to the client.
    #[must_use]
    pub fn try_get_biome(&self, position: &BlockPos) -> Option<&'static Biome> {
        let origin = position.chunk_position();
        let chunk = self.read_chunk_sync(&origin, Arc::clone)?;
        let min_y = chunk.section.min_y;
        let max_y = min_y + (chunk.section.count as i32) * 16 - 1;
        let quart = crate::generation::biome::get_biome_blend_unclamped(
            self.biome_zoom_seed,
            position.0.x,
            position.0.y.clamp(min_y, max_y),
            position.0.z,
        );
        let target = Vector2::new(quart.x >> 2, quart.z >> 2);
        if target != origin
            && let Some(neighbor) = self.read_chunk_sync(&target, Arc::clone)
        {
            return Biome::from_id(
                neighbor
                    .section
                    .get_noise_biome_quart(quart.x, quart.y, quart.z)?,
            );
        }

        // CachedChunkBiomeResolver extends the nearest edge for unloaded neighbors.
        let x = origin.x << 2;
        let z = origin.y << 2;
        Biome::from_id(chunk.section.get_noise_biome_quart(
            quart.x.clamp(x, x + 3),
            quart.y,
            quart.z.clamp(z, z + 3),
        )?)
    }

    /// Resolves the biome at `position` using vanilla's Voronoi `BiomeManager.getBiome` zoom,
    /// falling back to `THE_VOID` when unloaded.
    #[must_use]
    pub fn get_biome(&self, position: &BlockPos) -> &'static Biome {
        self.try_get_biome(position).unwrap_or(&Biome::THE_VOID)
    }

    pub fn with_structure_spawn_bounds<R>(
        &self,
        position: &BlockPos,
        f: impl FnOnce(&[crate::chunk::ChunkStructureBounds]) -> R,
    ) -> Option<R> {
        let chunk_pos = position.chunk_position();
        let chunk = self.loaded_chunks.get(&chunk_pos)?.value().clone();
        let world_gen = self.world_gen.load();
        if let Some(cached) = chunk.structure_spawn_bounds.load().as_ref()
            && cached
                .source
                .as_ref()
                .is_none_or(|source| std::ptr::eq(source.as_ptr(), Arc::as_ptr(&world_gen)))
        {
            return Some(f(&cached.bounds));
        }
        let mut failed = false;
        let bounds = world_gen
            .with_structure_context(|ctx| {
                let lookup = ctx.starts;
                let references = crate::ProtoChunk::structure_references_in_chunk(
                    ctx,
                    chunk.x,
                    chunk.z,
                    chunk.section.min_y,
                    (chunk.section.count * crate::chunk::palette::BlockPalette::SIZE) as u16,
                    |key| {
                        !pumpkin_data::structures::Structure::get(&key)
                            .spawn_overrides
                            .is_empty()
                    },
                );
                failed = lookup.failed();
                crate::chunk::ChunkStructureBounds::from_collectors(
                    chunk.x,
                    chunk.z,
                    references.iter().map(|(k, col)| (*k, col.as_ref())),
                )
            })
            .unwrap_or_else(|| Box::new([]));
        let cached = Arc::new(crate::chunk::StructureSpawnBounds {
            source: Some(Arc::downgrade(&world_gen)),
            bounds,
        });
        if !failed {
            chunk.structure_spawn_bounds.store(Some(cached.clone()));
        }
        Some(f(&cached.bounds))
    }

    pub fn get_entity_chunk_sync(&self, pos: &Vector2<i32>) -> Option<SyncEntityChunk> {
        self.loaded_entity_chunks
            .get(pos)
            .map(|x| x.value().clone())
    }

    #[must_use]
    pub fn live_entity_chunk_positions(&self) -> Vec<Vector2<i32>> {
        let mut live = Vec::new();
        let mut dormant = Vec::new();
        for entry in self.loaded_entity_chunks.iter() {
            if entry.live.load(Ordering::Acquire) {
                live.push(*entry.key());
            } else {
                dormant.push((*entry.key(), entry.value().clone()));
            }
        }
        // Never wait on activation while holding a map shard.
        for (pos, chunk) in dormant {
            if chunk.is_live_for_save() {
                live.push(pos);
            }
        }
        live
    }

    pub async fn get_or_fetch_entity_chunk<R, F: Fn(&SyncEntityChunk) -> R>(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        f: F,
    ) -> R {
        if let Some(res) = self.read_entity_chunk_sync(&pos, &f) {
            return res;
        }
        let chunk = self.get_entity_chunk(pos).await;
        f(&chunk)
    }

    pub fn try_get_entity_chunk(
        &self,
        coordinates: Vector2<i32>,
    ) -> Option<dashmap::mapref::one::Ref<'_, Vector2<i32>, Arc<ChunkEntityData>>> {
        self.loaded_entity_chunks.try_get(&coordinates).try_unwrap()
    }

    /// Reserves tick orders for `entities` entities; entity `i` starts at
    /// `first + i * ORDERS_PER_ENTITY`.
    pub fn reserve_entity_tick_orders(&self, entities: usize) -> u64 {
        self.schedule_tick_counts.fetch_add(
            entities as u64 * order::ORDERS_PER_ENTITY,
            Ordering::Relaxed,
        )
    }

    pub fn schedule_block_tick(
        &self,
        block: &Block,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        // SAFETY: Existing callers pass blocks from the static registry.
        let block = unsafe { &*std::ptr::from_ref::<Block>(block) };
        self.schedule_block_tick_inner(block, block_pos, delay, priority, false);
    }

    /// Save this tick even when the change that triggered it dirtied only a neighboring chunk.
    pub fn schedule_persistent_block_tick(
        &self,
        block: &'static Block,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        self.schedule_block_tick_inner(block, block_pos, delay, priority, true);
    }

    fn schedule_block_tick_inner(
        &self,
        block: &'static Block,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
        persist: bool,
    ) {
        if !self.capabilities.block_ticks {
            return;
        }
        let tick_order = order::next_entity_order()
            .unwrap_or_else(|| self.schedule_tick_counts.fetch_add(1, Ordering::Relaxed));
        let scheduled_tick = ScheduledTick {
            delay,
            position: block_pos,
            priority,
            value: block,
        };

        let chunk_pos = block_pos.chunk_position();
        if self
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk.block_ticks.schedule_tick(&scheduled_tick, tick_order);
                if persist || self.keep_changes {
                    chunk.mark_dirty(true);
                }
            })
            .is_some()
        {
            self.chunks_with_scheduled_ticks.insert(chunk_pos);
        }
    }

    pub fn schedule_fluid_tick(
        &self,
        fluid: &'static Fluid,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        if !self.capabilities.fluids {
            return;
        }
        let tick_order = order::next_entity_order()
            .unwrap_or_else(|| self.schedule_tick_counts.fetch_add(1, Ordering::Relaxed));
        let scheduled_tick = ScheduledTick {
            delay,
            position: block_pos,
            priority,
            value: fluid,
        };

        let chunk_pos = block_pos.chunk_position();
        if self
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk.fluid_ticks.schedule_tick(&scheduled_tick, tick_order);
                if self.keep_changes {
                    chunk.mark_dirty(true);
                }
            })
            .is_some()
        {
            self.chunks_with_scheduled_ticks.insert(chunk_pos);
        }
    }

    pub fn is_block_tick_scheduled(&self, block_pos: &BlockPos, block: &Block) -> bool {
        self.read_chunk_sync(&block_pos.chunk_position(), |chunk| {
            chunk.block_ticks.is_scheduled(*block_pos, block)
        })
        .unwrap_or(false)
    }

    pub fn is_fluid_tick_scheduled(&self, block_pos: &BlockPos, fluid: &Fluid) -> bool {
        self.read_chunk_sync(&block_pos.chunk_position(), |chunk| {
            chunk.fluid_ticks.is_scheduled(*block_pos, fluid)
        })
        .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_config::world::LevelConfig;
    use pumpkin_nbt::compound::NbtCompound;
    use std::time::Duration;
    use tempfile::TempDir;

    #[tokio::test]
    async fn stopping_fetches_releases_a_join_ticket_before_world_shutdown() {
        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(12, 12);
        // Hold the read behind a pending write until after the player has left.
        level.io_lock.0.lock().unwrap().insert(pos, 1);
        let fetch = level.try_get_or_fetch_chunk(pos, Arc::clone);
        tokio::pin!(fetch);
        tokio::select! {
            biased;
            _ = &mut fetch => panic!("read overtook the write"),
            () = std::future::ready(()) => {}
        }
        assert!(level.is_chunk_retained(&pos));
        level.stop_fetches.cancel();
        let result = tokio::time::timeout(Duration::from_secs(5), fetch).await;
        level.io_lock.0.lock().unwrap().remove(&pos);
        level.io_lock.1.notify_waiters();
        assert!(result.unwrap().is_none());
        assert!(!level.is_chunk_retained(&pos));
        level.shutdown().await;
    }

    #[tokio::test]
    async fn cleaning_entity_chunk_keeps_it_cached_until_saved() {
        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(0, 0);
        level.spawn_entity_generation(pos);
        let chunk = level.get_entity_chunk(pos).await;
        chunk.data.lock().unwrap().push(NbtCompound::new());
        chunk.mark_dirty(true);

        level.clean_entity_chunks([pos]);
        let cached = level.get_entity_chunk_sync(&pos).unwrap();
        assert!(Arc::ptr_eq(&chunk, &cached));

        level.shutdown().await;
        let reopened = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let saved = reopened.get_entity_chunk(pos).await;
        assert_eq!(saved.data.lock().unwrap().len(), 1);
        reopened.shutdown().await;
    }

    /// The chunk was clean when it was chosen and gets records just before it goes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cleaning_keeps_an_entity_chunk_that_changes_at_the_last_moment() {
        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(0, 0);
        level.spawn_entity_generation(pos);
        let chunk = level.get_entity_chunk(pos).await;
        chunk.mark_dirty(false);
        {
            // The removal waits for this look at the map.
            let cached = level.loaded_entity_chunks.get(&pos).unwrap();
            level.clean_entity_chunks([pos]);
            std::thread::sleep(Duration::from_millis(300));
            cached.data.lock().unwrap().push(NbtCompound::new());
            cached.mark_dirty(true);
        }
        level.tasks.close();
        level.tasks.wait().await;
        let cached = level.get_entity_chunk_sync(&pos).unwrap();
        assert!(Arc::ptr_eq(&chunk, &cached));
        level.shutdown().await;
    }

    #[tokio::test]
    async fn generating_entity_chunk_twice_keeps_existing_records() {
        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(0, 0);

        level.spawn_entity_generation(pos);
        let first = level.get_entity_chunk(pos).await;
        first.data.lock().unwrap().push(NbtCompound::new());
        first.mark_dirty(true);

        level.spawn_entity_generation(pos);
        let cached = level.get_entity_chunk(pos).await;
        assert!(Arc::ptr_eq(&first, &cached));
        assert_eq!(cached.data.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn saved_pump_chunk_waits_for_its_custom_biome() {
        use crate::biome::custom;
        use crate::chunk::palette::BiomePalette;

        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let old_id = 243;
        let new_id = 244;
        let name = "pumpkin_test:late_pump_biome";
        let pos = Vector2::new(0, 0);
        let marker = Block::DIAMOND_BLOCK.default_state.id;
        custom::register(old_id, name);
        let saved = ChunkData::empty_sync(0, 0);
        saved.light_populated.store(true, Ordering::Relaxed);
        saved.section.biome_sections.write().unwrap()[0] = BiomePalette::Homogeneous(old_id);
        saved.set_block_absolute_y(0, 64, 0, marker);
        saved.mark_dirty(true);
        level.write_chunks(vec![(pos, saved)]).await;
        level.chunk_saver.flush_all().await.unwrap();

        custom::register(old_id, "pumpkin_test:late_pump_reused_id");
        let chunk = level.try_get_or_fetch_chunk(pos, Arc::clone);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), chunk)
                .await
                .expect("a missing plugin must not keep a force ticket alive")
                .is_none()
        );
        assert!(!level.is_chunk_loaded(&pos));

        custom::register(new_id, name);
        let loaded = tokio::time::timeout(
            Duration::from_secs(5),
            level.get_or_fetch_chunk(pos, Arc::clone),
        )
        .await
        .expect("saved chunk loads after its biome is registered");
        assert_eq!(loaded.section.get_block_absolute_y(0, 64, 0), Some(marker));
        assert_eq!(
            loaded.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(new_id)
        );
        level.shutdown().await;
    }

    #[tokio::test]
    async fn dimension_paths_26_2() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().to_path_buf();
        let config = LevelConfig::default();

        let overworld_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::OVERWORLD).unwrap();
        assert_eq!(
            overworld_level.level_folder.dim_folder,
            root.join("dimensions").join("minecraft").join("overworld")
        );
        assert_eq!(
            overworld_level.level_folder.region_folder,
            root.join("dimensions")
                .join("minecraft")
                .join("overworld")
                .join("region")
        );

        let nether_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::THE_NETHER).unwrap();
        assert_eq!(
            nether_level.level_folder.dim_folder,
            root.join("dimensions").join("minecraft").join("the_nether")
        );

        let end_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::THE_END).unwrap();
        assert_eq!(
            end_level.level_folder.dim_folder,
            root.join("dimensions").join("minecraft").join("the_end")
        );
    }

    #[tokio::test]
    async fn legacy_dimension_fallback() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().to_path_buf();
        let config = LevelConfig::default();

        // Create legacy directories
        std::fs::create_dir_all(root.join("region")).unwrap();
        std::fs::create_dir_all(root.join("DIM-1").join("region")).unwrap();
        std::fs::create_dir_all(root.join("DIM1").join("region")).unwrap();

        let overworld_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::OVERWORLD).unwrap();
        assert_eq!(overworld_level.level_folder.dim_folder, root);

        let nether_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::THE_NETHER).unwrap();
        assert_eq!(nether_level.level_folder.dim_folder, root.join("DIM-1"));

        let end_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::THE_END).unwrap();
        assert_eq!(end_level.level_folder.dim_folder, root.join("DIM1"));
    }
}
