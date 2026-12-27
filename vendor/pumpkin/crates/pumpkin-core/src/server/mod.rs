use crate::ShutdownError;
use crate::block::registry::BlockRegistry;
use crate::command::commands::defaultgamemode::DefaultGamemode;
use crate::command::commands::dispatcher_for;
use crate::data::VanillaData;
use crate::data::datapack::DatapackManager;
use crate::data::player_server::ServerPlayerData;
use crate::entity::NBTStorage;
use crate::entity::player::CustomScoreboard;
use crate::entity::player::simulated_player::SimulatedPlayer;
use crate::item::registry::ItemRegistry;
use crate::net::authentication::fetch_mojang_public_keys;
use crate::net::{ClientPlatform, DisconnectReason, EncryptionError, GameProfile, PlayerConfig};
use crate::plugin::PluginManager;
use crate::plugin::loader::PluginLoader;
use crate::plugin::player::player_login::PlayerLoginEvent;
use crate::plugin::server::server_broadcast::ServerBroadcastEvent;
use crate::server::tick_rate_manager::ServerTickRateManager;
use crate::world::WorldPortal;
use crate::world::custom_bossbar::CustomBossbars;
use crate::world::scoreboard::Scoreboard;
use crate::{
    command::node::dispatcher::CommandDispatcher, entity::player::Player, world::World,
    world::map::MapManager,
};
use arc_swap::ArcSwap;
use connection_cache::{CachedBranding, CachedStatus};
use key_store::KeyStore;
use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, PumpkinConfig, TelemetryConfig};
use pumpkin_data::dimension::Dimension;
use pumpkin_util::permission::PermissionManager;
use pumpkin_util::text::color::NamedColor;
#[cfg(feature = "worldgen")]
use pumpkin_world::generation::generator::{GeneratorInit, WorldGenerator};
#[cfg(feature = "worldgen")]
use pumpkin_world::level::LevelFolder;
use pumpkin_world::level::{Level, LevelOptions, MissingChunkPolicy, SubsystemCapabilities};
use pumpkin_world::world::WorldPortalExt;
use pumpkin_world::world_info::data_files::read_world_gen_settings;
use tracing::{debug, error, info, warn};

use pumpkin_protocol::java::client::login::CEncryptionRequest;
use pumpkin_protocol::java::client::play::{CChangeDifficulty, CPlayerInfoUpdate, CTabList};
use pumpkin_protocol::{BClientPacket, ClientPacket, java::client::config::CPluginMessage};
use pumpkin_util::Difficulty;
use pumpkin_util::GameMode;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_util::world_seed::Seed;
#[cfg(feature = "worldgen")]
use pumpkin_world::world_info::DataPacks;
use pumpkin_world::world_info::anvil::{
    AnvilLevelInfo, LEVEL_DAT_BACKUP_FILE_NAME, LEVEL_DAT_FILE_NAME,
};
use pumpkin_world::world_info::{LevelData, WorldInfoError, WorldInfoReader, WorldInfoWriter};
use rand::seq::IndexedRandom;
use rayon::prelude::*;
use rsa::PublicKey as RsaPublicKey;
use rustc_hash::FxHashSet;
use std::fs;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32};
use std::{future::Future, sync::atomic::Ordering, time::Duration};
use tokio::sync::OnceCell;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

pub mod builtin_test_functions;
mod connection_cache;
pub(crate) mod debug_profiler;
pub mod enchantment;
pub mod executors;
pub mod host;
use host::{PreparedServer, ServerPaths};
mod key_store;
pub mod perf_profiler;
pub mod recipe;
pub mod scheduler;
pub mod seasonal_events;
pub mod server_test_manager;
pub mod session_key_exchange;
pub mod structure_editor;
mod test_environment;
pub mod tick_rate_manager;
pub mod ticker;

pub use pumpkin_gametest::{GameTestOutcome, GameTestOutcomeStatus, GameTestReporter};
pub use recipe::RecipeManager;
pub use server_test_manager::{GameTestBatchReport, GameTestRetryOptions, GameTestRunRequest};

use crate::data::advancement_data::AdvancementManager;

/// Spawn options for a simulated player.
#[derive(Clone, Copy, Debug)]
pub struct SimulatedPlayerOptions {
    /// Persistent players use a stable UUID based on their name and restore saved data, subject
    /// to the server's save settings. The supplied world and position are used on each spawn.
    pub persistent: bool,
    /// Whether the player counts toward the `players_sleeping_percentage` game rule.
    pub counts_toward_sleep: bool,
}

impl Default for SimulatedPlayerOptions {
    fn default() -> Self {
        Self {
            persistent: false,
            counts_toward_sleep: true,
        }
    }
}

/// Maps a player UUID to the UUID of the loaded world that admits the login.
pub type WorldSelector = Box<dyn Fn(uuid::Uuid) -> Option<uuid::Uuid> + Send + Sync>;

/// Optional host policy installed before serving. Invoked after loading
/// saved abilities, and after mutable packet handlers for Java interactions.
pub trait PlayerAccess: Send + Sync {
    fn admit(&self, player: &Player) -> bool;
    fn current(&self, player: &Player) -> bool;
    fn may_interact(&self, player: &Player) -> bool;
}

/// How long a login announced by [`Server::expect_observer`] may take.
const OBSERVER_LOGIN: std::time::Duration = std::time::Duration::from_secs(30);

/// Work measured in one world during a simulation tick.
#[derive(Clone, Copy, Debug, Default)]
pub struct WorldTimings {
    pub packets: Duration,
    pub chunks: Duration,
    pub players: Duration,
    pub entities: Duration,
    pub block_entities: Duration,
}

/// Called concurrently by world workers. The observer must return promptly.
pub type WorldTickObserver = Box<dyn Fn(WorldTimings) + Send + Sync>;

/// Represents a Minecraft server instance.
#[repr(C)]
pub struct Server {
    pub paths: ServerPaths,
    /// Optional host observer for the measurements in the slow tick log.
    pub world_tick_observer: std::sync::OnceLock<WorldTickObserver>,
    pub player_access: std::sync::OnceLock<Arc<dyn PlayerAccess>>,
    /// Staff characters whose next login starts as a hidden spectator (P074).
    expected_observers: std::sync::Mutex<std::collections::HashMap<uuid::Uuid, std::time::Instant>>,
    /// Item interaction policy installed by an embedding host (P036).
    pub item_hook: std::sync::OnceLock<Arc<dyn crate::item::hooks::ItemHook>>,
    /// Set before accepting connections, only on a trusted proxy listener.
    pub pack_channel: std::sync::OnceLock<crate::net::java::PackChannel>,
    level_options: LevelOptions,
    pub(crate) ticker_failed: AtomicBool,
    pub(crate) ticker_done: std::sync::OnceLock<CancellationToken>,
    pub basic_config: BasicConfiguration,
    pub advanced_config: AdvancedConfiguration,
    pub telemetry_config: TelemetryConfig,
    /// Tracks active and completed player session durations for anonymous telemetry.
    pub telemetry_sessions: crate::telemetry::TelemetrySessionTracker,

    pub data: VanillaData,

    /// Plugin manager
    pub plugin_manager: Arc<PluginManager>,

    /// Permission manager for the server.
    pub permission_manager: Arc<PermissionManager>,

    /// Handles cryptographic keys for secure communication.
    key_store: OnceCell<Arc<KeyStore>>,
    /// Bedrock OIDC provider keys, fetched on startup for 1.26.10+ token validation.
    pub bedrock_oidc_keys: Arc<OnceCell<(String, pumpkin_auth::jwt::Jwks)>>,
    /// Cached Bedrock server private key (process-lifetime). Generated on first Bedrock login and reused.
    /// Manages server status information.
    listing: std::sync::Mutex<CachedStatus>,
    /// Saves server branding information.
    branding: CachedBranding,
    /// Saves and dispatches commands to appropriate handlers.
    pub command_dispatcher: ArcSwap<CommandDispatcher>,
    /// Block behaviour.
    pub block_registry: Arc<BlockRegistry>,
    /// Item behaviour.
    pub item_registry: Arc<ItemRegistry>,
    /// Manages multiple worlds within the server.
    pub worlds: ArcSwap<Vec<Arc<World>>>,
    /// Held from the loaded-world check until the new world is published.
    world_creation: std::sync::Mutex<()>,
    metadata_save: std::sync::Mutex<()>,
    /// All the dimensions that exist on the server.
    pub dimensions: Vec<Dimension>,
    /// Assigns unique IDs to containers.
    container_id: AtomicU32,
    pub recipe_manager: Arc<recipe::RecipeManager>,
    pub datapack_manager: Arc<crate::data::datapack::DatapackManager>,
    pub(crate) static_configuration:
        std::sync::OnceLock<crate::net::java::login::known_packs::StaticConfiguration>,
    game_test_state: server_test_manager::GameTestServerState,
    game_test_driver: server_test_manager::GameTestDriver,
    pub enchantment_manager: Arc<enchantment::EnchantmentManager>,
    /// Mojang's public keys, used for chat session signing
    /// Pulled from Mojang API on startup
    pub mojang_public_keys: ArcSwap<Vec<RsaPublicKey>>,
    /// The server's custom bossbars
    pub bossbars: Arc<std::sync::Mutex<CustomBossbars>>,
    /// Default shared board. Isolated worlds have private boards.
    pub scoreboard: Arc<std::sync::Mutex<Scoreboard>>,
    /// Scoreboard recipients, whichever world holds them. A player that changes worlds is in
    /// neither world's list for a moment, and scoreboard packets must still reach it, as
    /// vanilla sends them to every player of its `PlayerList`.
    pub(crate) players: ArcSwap<Vec<Arc<Player>>>,
    /// Manages all maps on the server
    pub map_manager: Arc<MapManager>,
    /// The default gamemode when a player joins the server (reset every restart)
    pub defaultgamemode: std::sync::Mutex<DefaultGamemode>,
    /// Manages player data storage
    pub player_data_storage: ServerPlayerData,
    /// Command storage for `/data` command
    pub command_storage:
        std::sync::Mutex<std::collections::HashMap<String, pumpkin_nbt::compound::NbtCompound>>,
    /// Global server stopwatches
    pub stopwatches: std::sync::Mutex<crate::world::stopwatches::Stopwatches>,
    /// Global server random sequences
    pub random_sequences: std::sync::Mutex<crate::world::random_sequences::RandomSequences>,
    // Manages player advancement
    pub advancement_manager: Arc<AdvancementManager>,
    // Whether the server whitelist is on or off
    pub white_list: AtomicBool,
    /// Manages the server's tick rate, freezing, and sprinting
    pub tick_rate_manager: Arc<ServerTickRateManager>,
    /// Stores the duration of the last 100 ticks for performance analysis
    pub tick_times_nanos: std::sync::Mutex<[i64; 100]>,
    /// Aggregated tick times for efficient rolling average calculation
    pub aggregated_tick_times_nanos: AtomicI64,
    /// Total number of ticks processed by the server
    pub tick_count: AtomicI32,
    /// Owns the server-wide tick profiling session used by `/debug`.
    pub(crate) debug_profiler: debug_profiler::DebugProfiler,
    /// The metrics recording session driven by `/perf`
    pub perf_profiler: perf_profiler::PerfProfiler,
    /// Random unique Server ID used by Bedrock Edition
    pub server_guid: u64,
    /// Player idle timeout in minutes (0 = disabled)
    pub player_idle_timeout: AtomicI32,
    /// Manages scheduled tasks (e.g. from plugins)
    /// Manages scheduled datapack functions (`/schedule`)
    pub scheduled_functions: Arc<crate::server::scheduler::ScheduledFunctionQueue>,
    tasks: TaskTracker,
    pub runtime: tokio::runtime::Handle,
    /// Dedicated Rayon thread pool for synchronous world and entity simulation (ticks).
    pub simulation_pool: Arc<rayon::ThreadPool>,
    /// Dedicated Rayon thread pool for background CPU computation (RSA, Bedrock crypto, compression).
    pub compute_pool: Arc<rayon::ThreadPool>,
    pub management_hub: Arc<crate::net::management::hub::ManagementHub>,
    /// Cancelled when this server should stop. A child of [`crate::STOP_INTERRUPT`], so a
    /// process-wide stop reaches it, while an integrated server can stop without ending the
    /// process.
    pub stop_token: CancellationToken,
    /// Set once shutdown closes admission, so the shutdown kick pass sees every admitted player.
    admission_closed: std::sync::RwLock<bool>,
    /// Host placement for isolated match worlds. Once set, every login needs a
    /// target world, and chat and tab lists stay within the sender's world.
    world_selector: std::sync::OnceLock<WorldSelector>,
    /// Stores the latest available Pumpkin release if the startup update checker found a newer version.
    pub available_update: std::sync::OnceLock<crate::update_checker::GitHubRelease>,

    // world stuff which maybe should be put into a struct
    pub level_info: Arc<ArcSwap<LevelData>>,
    world_info_writer: Arc<dyn WorldInfoWriter>,
}

/// What the host verified in the snapshot's overworld location tables.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MatchTerrain {
    Empty,
    Stored,
    Lit,
}

/// A match with active storage workers, outside the server's tick and
/// admission lists until the host has finished preparing terrain.
pub struct PreparingMatchWorld {
    server: Arc<Server>,
    world: Arc<World>,
    published: bool,
}

impl PreparingMatchWorld {
    pub fn world(&self) -> &Arc<World> {
        &self.world
    }

    pub fn publish(mut self) -> Result<Arc<World>, String> {
        {
            let _creating = self.server.lock_world_creation();
            let closed = self
                .server
                .admission_closed
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *closed || self.server.stop_token.is_cancelled() {
                return Err("server stopped while preparing the match".into());
            }
            self.server.register_world(&self.world);
            self.published = true;
        }
        self.server.fire_world_init(&self.world);
        Ok(self.world.clone())
    }
}

impl Drop for PreparingMatchWorld {
    fn drop(&mut self) {
        if !self.published {
            // A cancelled or failed open is invisible to the shutdown pass.
            // Stop its workers without firing unload for an unannounced world.
            let world = self.world.clone();
            drop(self.server.spawn_task(async move {
                world.level.shutdown().await;
                world.release_references();
            }));
        }
    }
}

impl Server {
    pub async fn new(
        basic_config: BasicConfiguration,
        advanced_config: AdvancedConfiguration,
        telemetry_config: TelemetryConfig,
        vanilla_data: VanillaData,
        plugin_loaders: Vec<Arc<dyn PluginLoader>>,
    ) -> Result<Arc<Self>, WorldInfoError> {
        let mut paths = ServerPaths::under(Path::new(""));
        paths.world = basic_config.get_world_path();
        PreparedServer::with_data(
            PumpkinConfig {
                basic: basic_config,
                advanced: advanced_config,
                telemetry: telemetry_config,
            },
            paths,
            vanilla_data,
            None,
            SubsystemCapabilities::default(),
            plugin_loaders,
        )
        .load_worlds()
        .await
    }

    #[must_use]
    pub const fn capabilities(&self) -> SubsystemCapabilities {
        self.level_options.capabilities
    }

    #[expect(clippy::too_many_lines)]
    async fn load_worlds(prepared: PreparedServer) -> Result<Arc<Self>, WorldInfoError> {
        let PreparedServer {
            config:
                PumpkinConfig {
                    basic: basic_config,
                    advanced: advanced_config,
                    telemetry: telemetry_config,
                },
            paths,
            data: vanilla_data,
            plugin_loaders,
            budget,
            mut level_options,
        } = prepared;
        // The host chooses the missing-chunk policy after preparing the server.
        // Only allocate generation workers once that policy is final.
        let generate = level_options.missing_chunks == MissingChunkPolicy::Generate;
        let (simulation_pool, compute_pool, executors) = executors::build(budget, generate)?;
        level_options.executors = executors;
        let permission_manager = Arc::new(PermissionManager::new());
        // First register the default commands. After that, plugins can put in their own.
        let command_dispatcher = ArcSwap::from_pointee(dispatcher_for(
            &permission_manager,
            &advanced_config.commands,
            &level_options,
            advanced_config.plugins.enabled,
        ));

        let world_path = paths.world.clone();

        let block_registry = super::block::registry::registry_for(level_options.capabilities);

        // A static host supplies an absent upper layer. Keep the actual source
        // exclusively on the read side of the managed region and metadata APIs.
        let metadata = if level_options.static_world.is_some() {
            match level_options.storage.base() {
                Some(base) => AnvilLevelInfo.read_world_info(base),
                None => Ok(LevelData::default_with_preset(
                    basic_config.seed,
                    "minecraft:flat",
                )),
            }
        } else {
            AnvilLevelInfo.read_world_info(&world_path)
        };
        let level_info = match metadata {
            Ok(info) if level_options.static_world.is_some() => info,
            Ok(mut level_info) => {
                DatapackManager::configure_world_packs(&world_path, &mut level_info, false);
                let dat_path = world_path.join(LEVEL_DAT_FILE_NAME);
                if dat_path.exists() {
                    let backup_path = world_path.join(LEVEL_DAT_BACKUP_FILE_NAME);
                    if let Err(err) = fs::copy(&dat_path, &backup_path) {
                        warn!("Failed to create backup {LEVEL_DAT_BACKUP_FILE_NAME}: {err}");
                    }
                }
                level_info
            }
            #[cfg(feature = "worldgen")]
            Err(WorldInfoError::InfoNotFound) if generate => {
                warn!(
                    "No {LEVEL_DAT_FILE_NAME} in {}, creating a new world with seed {}",
                    world_path.display(),
                    basic_config.seed.0 as i64
                );
                let overworld_gen = pumpkin_world::generation::generator::VanillaGenerator::new(
                    basic_config.seed,
                    Dimension::OVERWORLD,
                );
                let mut default_data =
                    LevelData::from_world_generator(basic_config.seed, &overworld_gen);
                if basic_config.hardcore {
                    default_data.difficulty = Difficulty::Hard;
                    default_data.difficulty_locked = true;
                }
                default_data.data_packs = DataPacks {
                    enabled: basic_config.initial_enabled_packs.clone(),
                    disabled: basic_config.initial_disabled_packs.clone(),
                };
                DatapackManager::configure_world_packs(&world_path, &mut default_data, true);
                AnvilLevelInfo.write_world_info(&default_data, &world_path)?;
                default_data
            }
            Err(
                error @ (WorldInfoError::UnsupportedDataVersion(_)
                | WorldInfoError::UnsupportedLevelVersion(_)),
            ) => {
                error!("Failed to load world info!");
                error!("{error}");
                error!("Unsupported world version! See the logs for more info.");
                return Err(error);
            }
            Err(error) => {
                error!("Failed to load the world data in {}!", world_path.display());
                error!("{error}");
                error!(
                    "Refusing to continue: a default world would generate different terrain on top of the existing region files. Restore {LEVEL_DAT_FILE_NAME} from {LEVEL_DAT_BACKUP_FILE_NAME}, which also holds a copy of the world seed, or move the world folder aside to start a new world."
                );
                error!("Failed to load the world data! See the logs for more info.");
                return Err(error);
            }
        };

        let mut level_info = level_info;
        if let Some(settings) = level_options.static_world {
            let [x, y, z] = settings.spawn;
            level_info.spawn_dimension = Dimension::OVERWORLD.minecraft_name.to_string();
            level_info.spawn_x = x;
            level_info.spawn_y = y;
            level_info.spawn_z = z;
            level_info.spawn_yaw = 0.0;
            level_info.spawn_pitch = 0.0;
            level_info.day_time = i64::from(settings.time);
        }
        if basic_config.hardcore {
            level_info.difficulty = Difficulty::Hard;
            level_info.difficulty_locked = true;
            if level_options.static_world.is_none()
                && let Err(err) = AnvilLevelInfo.write_world_info(&level_info, &world_path)
            {
                error!("Failed to persist hardcore difficulty fix: {err}");
            }
        }

        let seed = level_info.world_gen_settings.seed;
        let level_info = Arc::new(ArcSwap::new(Arc::new(level_info)));

        let listing = std::sync::Mutex::new(CachedStatus::new(
            &basic_config,
            &advanced_config.networking.java.motd,
            advanced_config.networking.java.max_players,
        ));
        let defaultgamemode = std::sync::Mutex::new(DefaultGamemode {
            gamemode: basic_config.default_gamemode,
        });
        let players_dir = world_path.join("players");
        let player_data_storage = ServerPlayerData::with_base(
            players_dir.join("data"),
            Duration::from_secs(advanced_config.player_data.save_player_cron_interval),
            advanced_config.player_data.save_player_data,
            level_options
                .storage
                .base()
                .map(|base| base.join("players/data")),
        );
        let advancement_manager = Arc::new(AdvancementManager::new(
            players_dir.clone(),
            advanced_config.advancement.enabled,
            advanced_config.advancement.save_advancements,
        ));
        let white_list = AtomicBool::new(basic_config.white_list);

        let tick_rate_manager = Arc::new(ServerTickRateManager::new(basic_config.tps));

        let dimensions = {
            let mut dimensions = vec![Dimension::OVERWORLD];
            if basic_config.allow_nether {
                dimensions.push(Dimension::THE_NETHER);
            }
            if basic_config.allow_end {
                dimensions.push(Dimension::THE_END);
            }
            dimensions
        };
        info!(
            "Enabled dimensions: {:?}",
            dimensions
                .iter()
                .map(|d| d.minecraft_name)
                .collect::<Vec<_>>()
        );

        let management_settings = Arc::new(crate::net::management::hub::ManagementSettings::new(
            &basic_config,
            &advanced_config,
            &advanced_config.networking.management,
        ));
        let management_hub = Arc::new(crate::net::management::hub::ManagementHub::new(
            management_settings,
        ));

        let server = Self {
            paths,
            world_tick_observer: std::sync::OnceLock::new(),
            level_options,
            ticker_failed: AtomicBool::new(false),
            ticker_done: std::sync::OnceLock::new(),
            pack_channel: std::sync::OnceLock::new(),
            player_access: std::sync::OnceLock::new(),
            expected_observers: std::sync::Mutex::new(std::collections::HashMap::new()),
            item_hook: std::sync::OnceLock::new(),
            basic_config,
            advanced_config,
            telemetry_config,
            telemetry_sessions: crate::telemetry::TelemetrySessionTracker::default(),
            data: vanilla_data,
            plugin_manager: Arc::new(PluginManager::new(plugin_loaders)),
            permission_manager,
            container_id: 0.into(),
            recipe_manager: Arc::new(recipe::RecipeManager::new()),
            datapack_manager: Arc::new(crate::data::datapack::DatapackManager::new()),
            static_configuration: std::sync::OnceLock::new(),
            game_test_state: server_test_manager::GameTestServerState::default(),
            game_test_driver: server_test_manager::GameTestDriver::default(),
            enchantment_manager: Arc::new(enchantment::EnchantmentManager::new()),
            worlds: ArcSwap::from_pointee(vec![]),
            world_creation: std::sync::Mutex::default(),
            metadata_save: std::sync::Mutex::default(),
            dimensions,
            command_dispatcher,
            block_registry: block_registry.clone(),
            item_registry: super::item::items::default_registry(),
            key_store: OnceCell::new(),
            bedrock_oidc_keys: Arc::new(OnceCell::new()),
            listing,
            branding: CachedBranding::new(),
            bossbars: Arc::default(),
            scoreboard: Arc::default(),
            players: ArcSwap::default(),
            map_manager: Arc::new(MapManager::new(
                world_path.clone(),
                level_info.load().map_id,
            )),
            defaultgamemode,
            player_data_storage,
            command_storage: std::sync::Mutex::new(std::collections::HashMap::new()),
            stopwatches: std::sync::Mutex::new(crate::world::stopwatches::Stopwatches::new()),
            random_sequences: std::sync::Mutex::new(
                crate::world::random_sequences::RandomSequences::new(),
            ),
            advancement_manager,
            white_list,
            tick_rate_manager,
            tick_times_nanos: std::sync::Mutex::new([0; 100]),
            aggregated_tick_times_nanos: AtomicI64::new(0),
            tick_count: AtomicI32::new(0),
            debug_profiler: debug_profiler::DebugProfiler::new(),
            perf_profiler: perf_profiler::PerfProfiler::default(),
            tasks: TaskTracker::new(),
            stop_token: crate::STOP_INTERRUPT.child_token(),
            admission_closed: std::sync::RwLock::new(false),
            world_selector: std::sync::OnceLock::new(),
            runtime: tokio::runtime::Handle::current(),
            simulation_pool,
            compute_pool,
            scheduled_functions: Arc::new(crate::server::scheduler::ScheduledFunctionQueue::new()),
            server_guid: rand::random(),
            player_idle_timeout: AtomicI32::new(0),
            mojang_public_keys: ArcSwap::from_pointee(Vec::new()),
            world_info_writer: Arc::new(AnvilLevelInfo),
            level_info,
            management_hub,
            available_update: std::sync::OnceLock::new(),
        };
        let server = Arc::new(server);

        // Fetch / generate keys in background tasks to avoid blocking startup
        if server.advanced_config.networking.java.encryption {
            let server_clone = server.clone();
            server.spawn_task(async move {
                server_clone.get_or_init_key_store().await;
            });
        }

        if server.basic_config.allow_chat_reports {
            let server_clone = server.clone();
            server.spawn_task(async move {
                let auth_config = server_clone
                    .advanced_config
                    .networking
                    .java
                    .authentication
                    .clone();
                let keys = fetch_mojang_public_keys(&auth_config)
                    .await
                    .unwrap_or_else(|e| {
                        error!("Failed to fetch Mojang keys: {e}");
                        Vec::new()
                    });
                server_clone.mojang_public_keys.store(Arc::new(keys));
            });
        }

        if server.advanced_config.networking.bedrock.online_mode
            && server
                .advanced_config
                .networking
                .bedrock
                .authentication
                .enabled
        {
            let server_clone = server.clone();
            server.spawn_task(async move {
                let auth = server_clone
                    .advanced_config
                    .networking
                    .bedrock
                    .authentication
                    .clone();
                let keys = match pumpkin_auth::jwt::fetch_oidc_jwks(
                    auth.url.as_deref(),
                    auth.connect_timeout,
                    auth.read_timeout,
                )
                .await
                {
                    Ok(keys) => keys,
                    Err(error) => {
                        error!("Failed to fetch Bedrock OIDC keys: {error}");
                        (String::new(), pumpkin_auth::jwt::Jwks { keys: Vec::new() })
                    }
                };
                let _ = server_clone.bedrock_oidc_keys.set(keys);
            });
        }

        let level_data = server.level_info.load_full();
        let mut dimension_definitions = std::collections::HashMap::new();
        server.datapack_manager.load_all_with_dimensions(
            &world_path,
            &level_data.data_packs.enabled,
            &server.recipe_manager,
            Some(&mut dimension_definitions),
        );
        let dimensions = DatapackManager::resolve_dimensions(
            level_data.world_gen_settings.dimensions.clone(),
            dimension_definitions,
            &server.dimensions,
        )?;

        if server.level_options.static_world.is_some() {
            // Static hosts pin registries until restart. Finish preparation before
            // admitting clients so the first connection never blocks on a cache fill.
            let config =
                crate::net::java::login::known_packs::StaticConfiguration::prepare(&server)
                    .map_err(|error| WorldInfoError::SerializationError(error.to_string()))?;
            server.static_configuration.get_or_init(|| config);
        }

        let mut worlds_vec: Vec<Arc<World>> = Vec::new();
        for dim in &server.dimensions {
            info!(
                "Loading {}",
                TextComponent::text(dim.minecraft_name.to_string())
                    .color_named(NamedColor::DarkGreen)
                    .to_pretty_console()
            );
            let config = Arc::new(server.advanced_config.world.clone());
            let dim = server
                .datapack_manager
                .with_dimension_type_attributes(dim.clone());
            let generator = dimensions
                .get(dim.minecraft_name)
                .map(|definition| &definition.generator);
            let level = Level::from_root_folder_with_generator_and_options(
                &config,
                world_path.clone(),
                seed,
                dim.clone(),
                generator,
                &server.level_options,
            )
            .map_err(|err| match err {
                pumpkin_world::chunk::io::converter::ChunkConversionError::Read(
                    pumpkin_world::chunk::ChunkReadingError::ParsingError(
                        pumpkin_world::chunk::ChunkParsingError::UnsupportedDataVersion(version),
                    ),
                ) => WorldInfoError::UnsupportedDataVersion(version),
                pumpkin_world::chunk::io::converter::ChunkConversionError::Io(err) => {
                    WorldInfoError::IoError(err)
                }
                other => WorldInfoError::DeserializationError(other.to_string()),
            });
            let level = match level {
                Ok(level) => level,
                Err(error) => {
                    server.stop();
                    for world in worlds_vec {
                        if let Err(error) = world.close_storage().await {
                            error!(%error, "Storage close failed after load error");
                        }
                        world.release_references();
                    }
                    return Err(error);
                }
            };
            let world = Arc::new(World::load(
                level.clone(),
                server.level_info.clone(),
                dim,
                block_registry.clone(),
                Arc::downgrade(&server),
            ));
            let portal: Arc<dyn WorldPortalExt> = Arc::new(WorldPortal(world.clone()));
            level.world_portal.store(Arc::new(Some(portal)));
            world.attach_level_hooks();
            worlds_vec.push(world);
        }

        // TODO: Refactor startup to share the resolved Overworld generator with these callbacks
        // while keeping world publication after them. Until then, Nether and End callbacks can
        // see the saved generator's flatness when a datapack overrides the Overworld.
        for world in &worlds_vec {
            let mut world_init_event =
                crate::plugin::api::events::world::world_init::WorldInitEvent::new(world.clone());
            world_init_event = server.plugin_manager.fire(&server, world_init_event).await;

            let mut world_load_event =
                crate::plugin::api::events::world::world_load::WorldLoadEvent::new(world.clone());
            world_load_event = server.plugin_manager.fire(&server, world_load_event).await;
        }

        server.worlds.store(Arc::new(worlds_vec));

        info!("All worlds loaded successfully.");

        if server.capabilities().commands {
            let source = crate::command::CommandSender::Console.into_source(&server);
            let _ = server
                .datapack_manager
                .execute_function(&server, &source, "#minecraft:load");
        }

        Ok(server)
    }

    /// Spawns a task associated with this server. All tasks spawned with this method are awaited
    /// when the server stops. This means tasks should complete in a reasonable (no looping) amount of time.
    pub fn spawn_task<F>(&self, task: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.tasks.spawn_on(task, &self.runtime)
    }

    /// Lets the next login of `id` within half a minute start as a hidden spectator,
    /// or takes that back. Only the embedding host's observation hook calls this (P074).
    pub fn expect_observer(&self, id: uuid::Uuid, expected: bool) {
        let mut observers = self
            .expected_observers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        observers.retain(|_, since| since.elapsed() < OBSERVER_LOGIN);
        if expected {
            observers.insert(id, std::time::Instant::now());
        } else {
            observers.remove(&id);
        }
    }

    fn take_expected_observer(&self, id: uuid::Uuid) -> bool {
        self.expected_observers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id)
            .is_some_and(|since| since.elapsed() < OBSERVER_LOGIN)
    }

    /// Finds the loaded dimension without falling back to the default world.
    pub fn get_loaded_world(&self, dimension: &Dimension) -> Option<Arc<World>> {
        self.worlds
            .load()
            .iter()
            .find(|world| world.dimension.minecraft_name == dimension.minecraft_name)
            .cloned()
    }

    pub fn get_world_from_dimension(&self, dimension: &Dimension) -> Arc<World> {
        self.world_for_dimension_name(dimension.minecraft_name)
    }

    fn world_for_dimension_name(&self, name: &str) -> Arc<World> {
        let worlds = self.worlds.load();
        worlds
            .iter()
            .find(|w| w.dimension.minecraft_name == name)
            .cloned()
            .or_else(|| worlds.first().cloned())
            .unwrap_or_else(|| {
                error!("No default world exists");
                std::process::exit(1);
            })
    }

    /// Returns the world holding the shared world spawn, falling back to the overworld.
    pub fn find_respawn_dimension(&self) -> Arc<World> {
        let level_info = self.level_info.load();
        self.worlds
            .load()
            .iter()
            .find(|w| w.dimension.minecraft_name == level_info.spawn_dimension)
            .cloned()
            .unwrap_or_else(|| self.get_world_from_dimension(&Dimension::OVERWORLD))
    }

    pub fn create_world(self: &Arc<Self>, name: String, dimension: Dimension) -> Arc<World> {
        self.create_world_with_seed(name, dimension, None)
    }

    pub fn create_world_with_seed(
        self: &Arc<Self>,
        name: String,
        dimension: Dimension,
        seed: Option<i64>,
    ) -> Arc<World> {
        let dimension_name = dimension.minecraft_name;
        self.try_create_world_with_seed(name, dimension, seed)
            .unwrap_or_else(|err| {
                error!("Failed to create world: {err}");
                self.world_for_dimension_name(dimension_name)
            })
    }

    pub fn try_create_world_with_seed(
        self: &Arc<Self>,
        name: String,
        dimension: Dimension,
        seed: Option<i64>,
    ) -> Result<Arc<World>, String> {
        let name = PathBuf::from(name);
        let world = {
            let _creating = self.lock_world_creation();
            let path = world_storage_path(&self.paths.world, &name)
                .ok_or_else(|| format!("invalid world name '{}'", name.display()))?;
            if let Some(world) = self.find_world(&path, &dimension) {
                return Ok(world);
            }
            let info = if let Some(info) = self.level_info_for_root(&path)? {
                let saved = info.load().world_gen_settings.seed;
                if let Some(custom_seed) = seed
                    && saved != custom_seed
                {
                    warn!(
                        "Ignoring conflicting custom seed {custom_seed} for world at {}; keeping persisted seed {saved}",
                        path.display()
                    );
                }
                info
            } else {
                let primary = self.level_info.load();
                let mut info = LevelData::default(Seed(primary.world_gen_settings.seed as u64));
                if let Some(custom_seed) = seed {
                    if std::fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_some()) {
                        warn!(
                            "Ignoring custom seed {custom_seed} for existing world at {}; keeping server seed {}",
                            path.display(),
                            primary.world_gen_settings.seed
                        );
                    } else {
                        info.world_gen_settings
                            .clone_from(&primary.world_gen_settings);
                        info.world_gen_settings.seed = custom_seed;
                        pumpkin_world::world_info::data_files::write_world_gen_settings(
                            &path,
                            &info.world_gen_settings,
                            primary.data_version,
                        )
                        .map_err(|err| {
                            format!(
                                "failed to persist custom seed for {}: {err}",
                                path.display()
                            )
                        })?;
                    }
                }
                Arc::new(ArcSwap::from_pointee(info))
            };
            let seed = info.load().world_gen_settings.seed;
            let dimension = self
                .datapack_manager
                .with_dimension_type_attributes(dimension);
            let level = Level::from_root_folder_with_options(
                &self.advanced_config.world,
                path,
                seed,
                dimension.clone(),
                &self.level_options,
            )
            .map_err(|err| format!("failed to open world storage: {err}"))?;
            self.publish_world(level, dimension, info)
        };
        self.fire_world_init(&world);
        Ok(world)
    }

    /// Creates a world with a worker using the saved generator and seed, if present.
    ///
    /// An explicit seed overrides the saved seed. A loaded world cannot be replaced.
    #[cfg(feature = "worldgen")]
    pub fn create_world_with_generator(
        self: &Arc<Self>,
        name: String,
        dimension: Dimension,
        seed_override: Option<i64>,
        build_generator: impl FnOnce(&WorldGenerator) -> Result<Arc<WorldGenerator>, String>,
    ) -> Result<Arc<World>, String> {
        if self.level_options.missing_chunks != MissingChunkPolicy::Generate {
            return Err("terrain generation is disabled for this server".into());
        }
        let name = PathBuf::from(name);
        let world = {
            let _creating = self.lock_world_creation();
            let path = world_storage_path(&self.paths.world, &name)
                .ok_or_else(|| format!("invalid world name '{}'", name.display()))?;
            if self.find_world(&path, &dimension).is_some() {
                return Err(format!("world '{}' is already loaded", name.display()));
            }
            let dimension = self
                .datapack_manager
                .with_dimension_type_attributes(dimension);
            let existing = self.level_info_for_root(&path)?;
            let saved = existing.as_ref().map(|info| info.load_full());
            let seed = seed_override
                .or_else(|| saved.as_ref().map(|info| info.world_gen_settings.seed))
                .unwrap_or_else(|| self.level_info.load().world_gen_settings.seed);
            let changing_seed = saved
                .as_ref()
                .is_some_and(|info| info.world_gen_settings.seed != seed);
            if changing_seed
                && self
                    .worlds
                    .load()
                    .iter()
                    .any(|world| same_folder(&world.level.level_folder.root_folder, &path))
            {
                return Err("cannot change the seed while another dimension is loaded".into());
            }
            let generator = saved
                .as_ref()
                .and_then(|info| {
                    info.world_gen_settings
                        .dimensions
                        .get(dimension.minecraft_name)
                })
                .map(|settings| &settings.generator);
            let default_generator =
                Level::configured_generator(Seed(seed as u64), dimension.clone(), generator);
            let world_gen = build_generator(&default_generator)?;
            if world_gen.dimension().minecraft_name != dimension.minecraft_name {
                return Err("worker generator dimension mismatch".into());
            }
            let initialize = existing.is_none()
                && (!path.exists()
                    || std::fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_none()));
            let folder = self
                .level_options
                .executors
                .install_io(|| {
                    LevelFolder::open_with_capabilities(
                        path,
                        &dimension,
                        &self.advanced_config.world.chunk,
                        self.capabilities(),
                    )
                })
                .map_err(|err| format!("failed to open world storage: {err}"))?;
            let info = if let Some(info) = existing {
                if changing_seed {
                    let mut updated = (**info.load()).clone();
                    updated.world_gen_settings.seed = seed;
                    AnvilLevelInfo::write_seed(&updated, &folder.root_folder)
                        .map_err(|err| err.to_string())?;
                    info.store(Arc::new(updated));
                }
                info
            } else {
                let mut info = LevelData::default(Seed(seed as u64));
                if initialize {
                    let spawn = world_gen.find_spawn_position();
                    info.spawn_dimension = dimension.minecraft_name.to_string();
                    info.spawn_x = spawn.0.x;
                    info.spawn_y = spawn.0.y;
                    info.spawn_z = spawn.0.z;
                    self.world_info_writer
                        .write_world_info(&info, &folder.root_folder)
                        .map_err(|err| err.to_string())?;
                }
                Arc::new(ArcSwap::from_pointee(info))
            };
            let level = Level::from_folder_with_world_generator_and_options(
                &self.advanced_config.world,
                folder,
                world_gen,
                &self.level_options,
            );
            self.publish_world(level, dimension, info)
        };
        self.fire_world_init(&world);
        Ok(world)
    }

    fn lock_world_creation(&self) -> std::sync::MutexGuard<'_, ()> {
        self.world_creation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // Dimensions share level.dat, but each has its own chunk storage.
    fn level_info_for_root(&self, path: &Path) -> Result<Option<Arc<ArcSwap<LevelData>>>, String> {
        if let Some(world) = self
            .worlds
            .load()
            .iter()
            .find(|world| same_folder(&world.level.level_folder.root_folder, path))
        {
            return Ok(Some(world.level_info.clone()));
        }
        let info = match AnvilLevelInfo.read_world_info(path) {
            Ok(info) => info,
            Err(WorldInfoError::InfoNotFound) => {
                let Some(settings) = read_world_gen_settings(path) else {
                    return Ok(None);
                };
                let mut info = LevelData::default(Seed(settings.seed as u64));
                info.world_gen_settings = settings;
                info
            }
            Err(err) => {
                return Err(format!(
                    "failed to read level.dat in {}: {err}",
                    path.display()
                ));
            }
        };
        Ok(Some(Arc::new(ArcSwap::from_pointee(info))))
    }

    fn find_world(&self, path: &Path, dimension: &Dimension) -> Option<Arc<World>> {
        let folder = Level::dimension_folder(path, dimension);
        self.worlds
            .load()
            .iter()
            .find(|world| same_folder(&world.level.level_folder.dim_folder, &folder))
            .cloned()
    }

    /// Publishes a world under the creation lock. Fire `WorldInitEvent` after releasing it.
    fn publish_world(
        self: &Arc<Self>,
        level: Arc<Level>,
        dimension: Dimension,
        l_info: Arc<ArcSwap<LevelData>>,
    ) -> Arc<World> {
        let world = self.prepare_world(level, dimension, l_info);
        self.register_world(&world);
        world
    }

    fn prepare_world(
        self: &Arc<Self>,
        level: Arc<Level>,
        dimension: Dimension,
        l_info: Arc<ArcSwap<LevelData>>,
    ) -> Arc<World> {
        let registry = self.block_registry.clone();
        let weak = Arc::downgrade(self);
        let mut world = World::load(level, l_info, dimension, registry, weak);
        if let Some(sibling) = self
            .worlds
            .load()
            .iter()
            .find(|other| Arc::ptr_eq(&other.level_info, &world.level_info))
        {
            world.metadata_save = sibling.metadata_save.clone();
        }
        let world = Arc::new(world);
        let portal: Arc<dyn WorldPortalExt> = Arc::new(WorldPortal(world.clone()));
        world.level.world_portal.store(Arc::new(Some(portal)));
        world.attach_level_hooks();
        world
    }

    fn register_world(&self, world: &Arc<World>) {
        self.worlds.rcu(|worlds| {
            let mut new_worlds = (**worlds).clone();
            new_worlds.push(world.clone());
            new_worlds
        });
    }

    fn fire_world_init(self: &Arc<Self>, world: &Arc<World>) {
        let event =
            crate::plugin::api::events::world::world_init::WorldInitEvent::new(world.clone());
        self.plugin_manager.fire_blocking(self, event);
    }

    /// Finds loaded worlds by storage path, dimension, or an unambiguous short name.
    #[must_use]
    pub fn get_world_by_name(&self, name: &str) -> Option<Arc<World>> {
        let worlds = self.worlds.load();
        if let Some(world) = worlds
            .iter()
            .find(|world| world.dimension.minecraft_name == name)
        {
            return Some(Arc::clone(world));
        }
        if let Some(path) = world_storage_path(&self.paths.world, Path::new(name))
            && let Some(world) = worlds
                .iter()
                .find(|world| world.level.level_folder.root_folder == path)
        {
            return Some(Arc::clone(world));
        }
        let mut matching = worlds.iter().filter(|world| world.get_world_name() == name);
        let first = matching.next()?;
        matching
            .all(|world| {
                world.level.level_folder.root_folder == first.level.level_folder.root_folder
            })
            .then(|| Arc::clone(first))
    }

    pub async fn unload_world(&self, name: &str) -> Result<(), String> {
        let world_to_unload = self
            .get_world_by_name(name)
            .ok_or_else(|| format!("World '{name}' not found"))?;
        let worlds = self.worlds.load();

        if let Some(first_world) = worlds.first()
            && Arc::ptr_eq(first_world, &world_to_unload)
        {
            return Err("Cannot unload the primary/default world".to_string());
        }

        let player_count =
            world_to_unload.players.load().len() + world_to_unload.players_in_credits.load().len();
        if player_count > 0 {
            return Err(format!(
                "Cannot unload world '{name}': {player_count} players are still in this world"
            ));
        }

        // A live unload can be requested from inside an arena callback. Leave
        // the world usable if the final snapshot cannot be taken yet.
        world_to_unload
            .save_for_shutdown()
            .await
            .map_err(|err| format!("Cannot unload world '{name}': {err}"))?;
        let mut result = world_to_unload.close_storage().await;
        world_to_unload.unload().await;
        // Unload handlers can reopen regions after shutdown flushed them.
        result = result.and(world_to_unload.level.flush_all_regions().await);
        if !Arc::ptr_eq(&world_to_unload.level_info, &self.level_info)
            && let Err(err) = self.save_world_spawn(&world_to_unload)
        {
            error!("Failed to save level.dat for {name}: {err}");
            result = result.and(Err(err.to_string()));
        }
        // Break the Level-to-World reference after the last unload callback.
        world_to_unload.release_references();

        self.worlds.rcu(|w_list| {
            let mut new_list = (**w_list).clone();
            new_list.retain(|w| !Arc::ptr_eq(w, &world_to_unload));
            new_list
        });

        result
    }

    pub(crate) fn save_world_spawn(&self, world: &World) -> Result<(), WorldInfoError> {
        if Arc::ptr_eq(&world.level_info, &self.level_info) {
            return self.save_world_info();
        }
        let _save = world
            .metadata_save
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        AnvilLevelInfo::write_spawn(
            &world.level_info.load(),
            &world.level.level_folder.root_folder,
        )
    }

    fn save_all_world_info(&self) -> Result<(), WorldInfoError> {
        let mut result = self.save_world_info();
        let mut saved = std::collections::HashSet::new();
        saved.insert(Arc::as_ptr(&self.level_info));
        for world in self.worlds.load().iter() {
            if saved.insert(Arc::as_ptr(&world.level_info)) {
                result = result.and(self.save_world_spawn(world));
            }
        }
        result
    }

    pub fn save_world_info(&self) -> Result<(), WorldInfoError> {
        if self.level_options.static_world.is_some() {
            return Ok(());
        }
        let _save = self
            .metadata_save
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut level_data = (**self.level_info.load()).clone();
        if let Some(world) = self.worlds.load().iter().find(|world| {
            world.dimension == Dimension::OVERWORLD
                && Arc::ptr_eq(&world.level_info, &self.level_info)
        }) {
            level_data.day_time = world.get_time_of_day();
        }
        self.world_info_writer
            .write_world_info(&level_data, &self.paths.world)
    }

    pub fn reload_datapacks(&self, server: &Arc<Self>) {
        let enabled_packs = self.level_info.load().data_packs.enabled.clone();
        let world_path = self.paths.world.clone();
        self.datapack_manager
            .load_all(&world_path, &enabled_packs, &self.recipe_manager);

        if self.capabilities().commands {
            let source = crate::command::CommandSender::Console.into_source(server);
            let _ = self
                .datapack_manager
                .execute_function(server, &source, "#minecraft:load");
        }

        let dynamic_recipes = self.recipe_manager.get_dynamic_recipes_internal();
        for player in self.get_all_players() {
            if let crate::net::ClientPlatform::Java(java_client) = player.client.as_ref() {
                let add_packet = pumpkin_protocol::java::client::play::CRecipeBookAdd::new(
                    true,
                    &dynamic_recipes,
                );
                if let Ok(data) = java_client.serialize_packet(&add_packet) {
                    java_client.try_enqueue_packet(data);
                }
            }
        }
    }

    #[must_use]
    pub fn get_known_packs<'a>(
        &self,
        server_version: &'a str,
        loaded_packs: &'a [crate::data::datapack::LoadedDatapack],
    ) -> Vec<pumpkin_protocol::KnownPack<'a>> {
        self.datapack_manager
            .get_known_packs(self, server_version, loaded_packs)
    }

    #[must_use]
    pub fn get_enabled_features(&self) -> Vec<&'static str> {
        DatapackManager::get_enabled_features(self)
    }

    #[must_use]
    pub fn is_feature_enabled(&self, feature: &str) -> bool {
        DatapackManager::is_feature_enabled(self, feature)
    }

    pub async fn save_all(&self) -> Result<(), String> {
        self.checkpoint(|| Ok(())).await
    }

    /// Keep player writes quiescent through publication. Call between ticks
    /// to keep simulation at the same boundary for all dimensions.
    pub async fn checkpoint<T>(
        &self,
        publish: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        if !cfg!(feature = "world-write") || self.level_options.static_world.is_some() {
            return Err("Persistence is unavailable for this instance".into());
        }
        let _writes = self.player_data_storage.writes.lock().await;
        self.management_hub.broadcast_server_saving();

        let mut result = Ok(());
        if let Err(err) = self.save_all_world_info() {
            error!("Failed to save world info: {err}");
            result = result.and(Err(format!("Failed to save world info: {err}")));
        }

        let map_manager = self.map_manager.clone();
        match tokio::task::spawn_blocking(move || map_manager.save_all()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                error!("Failed to save maps: {err}");
                result = result.and(Err(format!("Failed to save maps: {err}")));
            }
            Err(err) => {
                error!("Failed to join map save task: {err}");
                result = result.and(Err(format!("Failed to join map save task: {err}")));
            }
        }

        if let Err(err) = self.player_data_storage.save_all_players(self) {
            error!("Failed to save player data: {err}");
            result = result.and(Err(format!("Failed to save player data: {err}")));
        }

        if let Err(err) = self
            .advancement_manager
            .save_all_players(&self.get_all_players())
            .await
        {
            error!("Failed to save player advancements: {err}");
            result = result.and(Err(format!("Failed to save player advancements: {err}")));
        }

        let worlds = self.worlds.load_full();
        for world in worlds.iter() {
            if let Err(err) = world.save().await {
                error!("{err}");
                result = result.and(Err(err));
            }
        }

        result?;
        // A scheduler barrier acknowledges only preceding work. An unload
        // can start while another dimension is saving. Sync once more with
        // all later writers excluded, then keep the guards through publish.
        let mut guards = Vec::with_capacity(worlds.len());
        for world in worlds.iter() {
            if world.level.capabilities.chunk_saving {
                guards.push(world.freeze_storage().await?);
            }
        }
        let result = publish();
        drop(guards);
        if result.is_ok() {
            self.management_hub.broadcast_server_saved();
        }

        result
    }

    /// Adds a new player to the server.
    ///
    /// This function takes an `Arc<Client>` representing the connected client and performs the following actions:
    ///
    /// 1. Generates a new entity ID for the player.
    /// 2. Determines the player's gamemode (defaulting to Survival if not specified in configuration).
    /// 3. **(TODO: Select default from config)** Selects the world for the player (currently uses the first world).
    /// 4. Creates a new `Player` instance using the provided information.
    /// 5. Adds the player to the chosen world.
    /// 6. **(TODO: Config if we want increase online)** Optionally updates server listing information based on the player's configuration.
    ///
    /// # Arguments
    ///
    /// * `client`: An `Arc<Client>` representing the connected client.
    ///
    /// # Returns
    ///
    /// A tuple containing:
    ///
    /// - `Arc<Player>`: A reference to the newly created player object.
    /// - `Arc<World>`: A reference to the world the player was added to.
    ///
    /// # Note
    ///
    /// You still have to spawn the `Player` in a `World` to let them join and make them visible.
    fn load_player_world(
        &self,
        id: &uuid::Uuid,
    ) -> Result<(Arc<World>, Option<pumpkin_nbt::compound::NbtCompound>), &'static str> {
        if self.worlds.load().is_empty() {
            return Err(crate::net::UNPLACED_LOGIN);
        }
        if let Some(select) = self.world_selector.get() {
            // Isolated worlds hold no player data. A login without a target is refused.
            return select(*id)
                .and_then(|target| {
                    let worlds = self.worlds.load();
                    worlds.iter().find(|world| world.uuid == target).cloned()
                })
                .map(|world| (world, None))
                .ok_or(crate::net::UNPLACED_LOGIN);
        }
        let respawn_world = self.find_respawn_dimension();
        if self.level_options.static_world.is_some() {
            return Ok((respawn_world, None));
        }
        // The storage names the file in the log.
        let data = self
            .player_data_storage
            .load_data(id)
            .map_err(|_| crate::net::UNREADABLE_LOGIN)?;
        let Some(data) = data else {
            return Ok((respawn_world, None));
        };
        let Some(dimension_key) = data.get_string("Dimension") else {
            return Ok((respawn_world, Some(data)));
        };
        let Some(dimension) = Dimension::from_name(dimension_key) else {
            // Text of the player's file stays out of the log.
            warn!("A player's saved dimension does not exist here. They join in the first one");
            return Ok((respawn_world, Some(data)));
        };
        Ok((self.get_world_from_dimension(dimension), Some(data)))
    }

    /// Waits until the last session of a player is saved and gone. False if that takes
    /// longer than ten seconds, or if this server stops.
    pub(crate) async fn wait_for_session_end(&self, id: &uuid::Uuid) -> bool {
        let ended = async {
            while self.player_data_storage.has_session(id) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            result = tokio::time::timeout(std::time::Duration::from_secs(10), ended) => result.is_ok(),
            () = self.stop_token.cancelled() => false,
        }
    }

    /// What a login is told that waited in vain for the last session of its player. A proxy
    /// sends a player elsewhere if this server stops.
    pub(crate) fn closing_refusal(&self) -> &'static str {
        if self.stop_token.is_cancelled() {
            "Server stopped"
        } else {
            crate::net::CLOSING_LOGIN
        }
    }

    pub fn add_player(
        self: &Arc<Self>,
        client: Arc<ClientPlatform>,
        profile: GameProfile,
        config: Option<PlayerConfig>,
    ) -> Option<(Arc<Player>, Arc<World>)> {
        let gamemode = self
            .defaultgamemode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .gamemode;

        // Taken before the data is read and given back after the last save.
        let Some(session) = self.player_data_storage.open_session(profile.id) else {
            client.try_kick(
                DisconnectReason::Kicked,
                &TextComponent::text(self.closing_refusal()),
            );
            return None;
        };
        let (world, nbt) = match self.load_player_world(&profile.id) {
            Ok(loaded) => loaded,
            Err(refusal) => {
                // The placement can disappear after the login check, for example on a reset.
                client.try_kick(DisconnectReason::Kicked, &TextComponent::text(refusal));
                return None;
            }
        };

        let mut player = Player::new(
            client,
            profile,
            config.clone().unwrap_or_default(),
            &world,
            gamemode,
        );
        player.session = std::sync::Mutex::new(Some(session));

        if let Some(mut nbt_data) = nbt {
            player.read_nbt(&mut nbt_data);
            // The data file itself proves this is a returning player. Older Bedrock
            // sessions could persist HasPlayedBefore as false and mask a valid Pos.
            player.has_played_before.store(true, Ordering::Relaxed);
        }

        // Before the host admits the player, so that a refusal leaves nothing behind.
        if !player.load_advancements() {
            player.client.try_kick(
                DisconnectReason::Kicked,
                &TextComponent::text(crate::net::UNREADABLE_LOGIN),
            );
            return None;
        }

        if let Some(policy) = self.player_access.get()
            && !policy.admit(&player)
        {
            player.client.try_kick(
                DisconnectReason::Kicked,
                &TextComponent::text("Access denied"),
            );
            return None;
        }

        if self.take_expected_observer(player.gameprofile.id) {
            player.join_observing();
        }

        // Wrap in Arc after data is loaded
        let player = Arc::new(player);
        // Joining already sends play packets, which must reach `PacketSentEvent` for translation.
        player.client.set_player(player.clone());
        if self.level_options.static_world.is_none()
            || self.advanced_config.networking.bedrock.enabled
        {
            let player_clone = player.clone();
            self.spawn_task(async move {
                let properties = player_clone.gameprofile.properties.load().clone();
                if let Some(mut skin) = Player::fetch_skin(&properties).await {
                    if skin.skin_id == "Standard_Custom" {
                        let skin_id = format!("pumpkin:{}", player_clone.gameprofile.id);
                        skin.skin_id.clone_from(&skin_id);
                        skin.full_id = skin_id;
                    }
                    player_clone.bedrock_skin.store(Arc::new(skin));
                }
            });
        }
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_player(&player);

        let admitted = self.admit_new_player(player.clone(), world, config);
        if admitted.is_none() {
            // A background task can keep a refused player in memory for a while.
            player.end_session();
        }
        admitted
    }

    fn admit_new_player(
        self: &Arc<Self>,
        player: Arc<Player>,
        world: Arc<World>,
        config: Option<PlayerConfig>,
    ) -> Option<(Arc<Player>, Arc<World>)> {
        send_cancellable_blocking! {{
            self;
            &mut PlayerLoginEvent::new(player.clone(), TextComponent::text("You have been kicked from the server"));
            'after: {
                player.screen_handler_sync_handler.store_player(player.clone());
                if !self.admit_player(&world, &player) {
                    player.kick(DisconnectReason::Shutdown, &TextComponent::text("Server stopped"));
                    player.client.clear_player();
                    return None;
                }
                Some({
                    // Match hosts keep no durable player records.
                    if self.level_options.static_world.is_none()
                        && !self.worlds_isolated()
                        && player.client.should_persist_player_data()
                    {
                        let mut user_cache = self
                            .data
                            .user_cache
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        user_cache.upsert(player.gameprofile.id, player.gameprofile.name.clone());
                    }

                    // TODO: Config if we want increase online
                    if let Some(config) = config {
                        // TODO: Config so we can also just ignore this hehe
                        if config.server_listing {
                            self.listing
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .add_player(&player);
                        }
                    }

                    let player_dto = crate::net::management::dto::PlayerDto::new(
                        Some(player.gameprofile.id),
                        Some(player.gameprofile.name.clone()),
                    );
                    self.management_hub.broadcast_player_joined(&player_dto);
                    if self.telemetry_config.enabled
                        && !matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_))
                    {
                        self.telemetry_sessions.record_join(player.gameprofile.id);
                    }

                    (player, world)
                })
            }

            'cancelled: {
                player.kick(DisconnectReason::Kicked, &event.kick_message);
                player.client.clear_player();
                None
            }
        }}
    }

    /// Admits a simulated player whose profile and state are discarded on disconnect.
    pub async fn spawn_simulated_player(
        self: &Arc<Self>,
        world: &Arc<World>,
        name: &str,
        position: Vector3<f64>,
        gamemode: GameMode,
    ) -> Result<Arc<SimulatedPlayer>, String> {
        self.spawn_simulated_player_with_persistence(world, name, position, gamemode, false)
            .await
    }

    /// Admits a simulated player with optional persistence.
    pub async fn spawn_simulated_player_with_persistence(
        self: &Arc<Self>,
        world: &Arc<World>,
        name: &str,
        position: Vector3<f64>,
        gamemode: GameMode,
        persistent: bool,
    ) -> Result<Arc<SimulatedPlayer>, String> {
        let options = SimulatedPlayerOptions {
            persistent,
            ..SimulatedPlayerOptions::default()
        };
        self.spawn_simulated_player_with_options(world, name, position, gamemode, options)
            .await
    }

    /// Admits a simulated player with the given spawn options.
    pub async fn spawn_simulated_player_with_options(
        self: &Arc<Self>,
        world: &Arc<World>,
        name: &str,
        position: Vector3<f64>,
        gamemode: GameMode,
        options: SimulatedPlayerOptions,
    ) -> Result<Arc<SimulatedPlayer>, String> {
        let SimulatedPlayerOptions {
            persistent,
            counts_toward_sleep,
        } = options;
        if name.is_empty() || name.len() > 16 || name.chars().any(char::is_control) {
            return Err("Invalid simulated player name".to_string());
        }
        if !position.x.is_finite() || !position.y.is_finite() || !position.z.is_finite() {
            return Err("Invalid simulated player position".to_string());
        }
        if !self
            .worlds
            .load()
            .iter()
            .any(|candidate| Arc::ptr_eq(candidate, world))
        {
            return Err("Simulated player world is not loaded by this server".to_string());
        }
        let id = if persistent {
            uuid::Uuid::new_v3(
                &uuid::Uuid::NAMESPACE_OID,
                format!("pumpkin:simulated_player:{}", name.to_ascii_lowercase()).as_bytes(),
            )
        } else {
            uuid::Uuid::new_v4()
        };
        let profile = GameProfile {
            id,
            name: name.to_string(),
            properties: ArcSwap::new(Arc::new(Vec::new())),
            profile_actions: None,
        };
        let config = PlayerConfig {
            server_listing: false,
            ..PlayerConfig::default()
        };
        let mut player = Player::new(
            Arc::new(ClientPlatform::simulated_player(persistent)),
            profile,
            config.clone(),
            world,
            gamemode,
        );
        if persistent {
            let Some(session) = self.player_data_storage.open_session(id) else {
                return Err(if self.get_player_by_name(name).is_some() {
                    format!("Player '{name}' is already online")
                } else {
                    crate::net::CLOSING_LOGIN.to_string()
                });
            };
            player.session = std::sync::Mutex::new(Some(session));
            let server = self.clone();
            player = self
                .runtime
                .spawn_blocking(move || {
                    let data = server.player_data_storage.load_data(&id);
                    if let Some(mut data) = data.map_err(|_| crate::net::UNREADABLE_LOGIN)? {
                        player.read_nbt(&mut data);
                    }
                    if !player.load_advancements() {
                        return Err(crate::net::UNREADABLE_LOGIN);
                    }
                    Ok(player)
                })
                .await
                .map_err(|error| format!("Failed to load simulated player: {error}"))??;
        }
        if self.get_player_by_name(name).is_some() {
            return Err(format!("Player '{name}' is already online"));
        }
        let player = Arc::new(player);
        player.tab_list_listed.store(false, Ordering::Relaxed);
        player
            .sleeping_ignored
            .store(!counts_toward_sleep, Ordering::Relaxed);
        player.living_entity.entity.set_pos(position);
        player.has_played_before.store(true, Ordering::Relaxed);
        player.on_screen_handler_opened(&player.player_screen_handler);
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .player = Arc::downgrade(&player);

        let Some((player, world)) =
            self.admit_new_player(player.clone(), world.clone(), Some(config))
        else {
            player.end_session();
            return Err("Simulated player login was cancelled".to_string());
        };
        world.announce_player_join(&player, self).await;
        Ok(Arc::new(SimulatedPlayer::new(player, Arc::downgrade(self))))
    }

    pub fn remove_player(&self, player: &Player) {
        if self.telemetry_config.enabled {
            self.telemetry_sessions.record_leave(player);
        }
        let player_dto = crate::net::management::dto::PlayerDto::new(
            Some(player.gameprofile.id),
            Some(player.gameprofile.name.clone()),
        );
        self.management_hub.broadcast_player_left(&player_dto);

        player.increment_stat(
            pumpkin_data::statistic::StatisticCategory::Custom,
            pumpkin_data::statistic::CustomStatistic::LeaveGame as i32,
            1,
        );
        // TODO: Config if we want decrease online
        self.listing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_player(player);
        self.forget_player(player);
        player.end_session();
        // Break the Arc cycle between the player and its client.
        player.client.clear_player();
    }

    /// Adds the player to `world` unless shutdown already closed admission.
    pub(crate) fn admit_player(&self, world: &World, player: &Arc<Player>) -> bool {
        let closed = self
            .admission_closed
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !*closed
            && self.world_selector.get().is_none_or(|select| {
                select(player.gameprofile.id) == Some(world.uuid)
                    && self.worlds.load().iter().any(|w| w.uuid == world.uuid)
            })
            && world.add_player(player).is_ok()
    }

    pub(crate) fn has_scoreboard_recipient(&self, player: &Player) -> bool {
        self.players
            .load()
            .iter()
            .any(|other| std::ptr::eq(other.as_ref(), player))
    }

    /// Enqueues the first scoreboard snapshot once the client can receive play packets.
    pub(crate) fn initialize_scoreboard(&self, player: &Arc<Player>) {
        let world = player.world();
        let shared = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let custom = player
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if player.client.closed() || self.has_scoreboard_recipient(player) {
            return;
        }

        match (player.client.as_ref(), custom.as_ref()) {
            (ClientPlatform::Java(_), Some(CustomScoreboard::Java(board))) => {
                board.send_to_player(player);
            }
            (ClientPlatform::Bedrock(_), Some(CustomScoreboard::Bedrock(board))) => {
                board.send_to_player(player);
            }
            _ => shared.send_to_player(player),
        }
        // Subscribe before releasing either lock, so a change is in the snapshot or follows it.
        self.track_scoreboard_player(player);
    }

    fn track_scoreboard_player(&self, player: &Arc<Player>) {
        self.players.rcu(|players| {
            let mut players = (**players).clone();
            if !player.client.closed() {
                players.push(player.clone());
            }
            players
        });
    }

    /// Takes `player` out of the server's players.
    pub(crate) fn forget_player(&self, player: &Player) {
        self.players.rcu(|players| {
            players
                .iter()
                .filter(|other| !std::ptr::eq(other.as_ref(), player))
                .cloned()
                .collect::<Vec<_>>()
        });
    }

    /// Refuses all later joins. Returns once every join in progress is in a world
    pub fn close_admission(&self) {
        *self
            .admission_closed
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    }

    /// Asks this server to stop: the ticker ends and a standalone server stops accepting
    /// connections and shuts down.
    pub fn stop(&self) {
        self.stop_token.cancel();
    }

    /// A stop request can arrive in a command or an event handler. Let the
    /// current tick finish before saving players or unloading plugins.
    pub(crate) async fn stop_ticker(&self) {
        self.stop();
        if let Some(done) = self.ticker_done.get() {
            done.cancelled().await;
        }
        // Joining players may still be waiting for terrain. They exit before world shutdown.
        for world in self.worlds.load().iter() {
            world.level.stop_fetches.cancel();
        }
    }

    pub async fn shutdown(&self) {
        if let Err(error) = self.shutdown_result().await {
            error!(%error, "Server shutdown failed");
        }
    }

    /// Continue teardown after an error so other worlds and pools are released.
    pub async fn shutdown_result(&self) -> Result<(), ShutdownError> {
        self.stop_ticker().await;
        self.management_hub.broadcast_server_stopping();

        server_test_manager::stop_game_tests(self);
        self.game_test_driver.shutdown().await;

        self.tasks.close();
        debug!("Awaiting tasks for server");
        self.tasks.wait().await;
        debug!("Done awaiting tasks for server");

        let mut result = if self.ticker_failed.load(Ordering::Acquire) {
            Err(ShutdownError::Ticker)
        } else {
            Ok(())
        };
        info!("Stopping worlds");
        for world in self.worlds.load().iter() {
            if let Err(err) = world.shutdown().await {
                error!("Failed to save dimension during shutdown: {err}");
                result = result.and(Err(ShutdownError::save("dimension", err)));
            }
            world.release_references();
        }
        if !cfg!(feature = "world-write") || self.level_options.static_world.is_some() {
            return result;
        }
        let map_manager = self.map_manager.clone();
        match tokio::task::spawn_blocking(move || map_manager.save_all()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => result = result.and(Err(ShutdownError::save("maps", err))),
            Err(err) => result = result.and(Err(ShutdownError::save("map task", err))),
        }
        if let Err(err) = self.save_all_world_info() {
            error!("Failed to save level.dat: {err}");
            result = result.and(Err(ShutdownError::save("level.dat", err)));
        }
        result
    }

    /// Broadcasts a packet to all players in all worlds.
    ///
    /// This function sends the specified packet to every connected player in every world managed by the server.
    ///
    /// # Arguments
    ///
    /// * `packet`: A reference to the packet to be broadcast. The packet must implement the `ClientPacket` trait.
    pub fn broadcast_packet_all<P: ClientPacket>(&self, packet: &P) {
        for world in self.worlds.load().iter() {
            World::broadcast_java_players(
                packet,
                world
                    .players
                    .load()
                    .iter()
                    .chain(world.players_in_credits.load().iter()),
            );
        }
    }

    pub(crate) fn broadcast_player_info(&self, subject: &Player, packet: &CPlayerInfoUpdate<'_>) {
        World::broadcast_java_players(packet, self.audience_for(subject).iter());
    }

    pub(crate) fn broadcast_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        java: &J,
        bedrock: &B,
    ) {
        World::broadcast_editioned_to(java, bedrock, self.player_list().iter());
    }

    /// Broadcasts custom server links to all players on the server.
    pub fn broadcast_server_links(&self, links: &[pumpkin_protocol::Link<'_>]) {
        let packet = pumpkin_protocol::java::client::play::CPlayServerLinks::new(links);
        self.broadcast_packet_all(&packet);
    }

    pub fn broadcast_tab_list_header_footer(&self, header: &TextComponent, footer: &TextComponent) {
        let packet = CTabList::new(header, footer);
        self.for_each_player(|player| {
            *player
                .tab_list_header
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = header.clone();
            *player
                .tab_list_footer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = footer.clone();
        });
        self.broadcast_packet_all(&packet);
    }

    /// Broadcasts a message to all worlds.
    ///
    /// Returns the message and sender that plugins accepted, or [`None`] if a
    /// plugin cancelled the broadcast through [`ServerBroadcastEvent`].
    pub fn broadcast_message(
        self: &Arc<Self>,
        message: &TextComponent,
        sender_name: &TextComponent,
        chat_type: u8,
        target_name: Option<&TextComponent>,
    ) -> Option<(TextComponent, TextComponent)> {
        let mut event = ServerBroadcastEvent::new(message.clone(), sender_name.clone());
        event = self.plugin_manager.fire_blocking(self, event);
        if event.cancelled {
            return None;
        }
        for world in self.worlds.load().iter() {
            world.broadcast_message(&event.message, &event.sender, chat_type, target_name);
        }
        Some((event.message, event.sender))
    }

    pub fn broadcast_chat_message(
        self: &Arc<Self>,
        message: &crate::net::chat::PlayerChatMessage,
        is_filtered: impl Fn(&crate::entity::player::Player) -> bool,
        sender_player: Option<&Arc<crate::entity::player::Player>>,
        chat_type: pumpkin_protocol::codec::var_int::VarInt,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        let recipients =
            sender_player.map_or_else(|| self.player_list(), |sender| self.audience_for(sender));
        World::send_chat_message_to(
            recipients.iter(),
            message,
            is_filtered,
            sender_player,
            chat_type,
            sender_name,
            target_name,
        );
    }

    /// Gets the current difficulty of the server.
    pub fn get_difficulty(&self) -> Difficulty {
        self.level_info.load().difficulty
    }

    /// Sets the difficulty of the server.
    ///
    /// This function updates the difficulty level of the server and broadcasts the change to all players.
    /// It also iterates through all worlds to ensure the difficulty is applied consistently.
    /// If `force_update` is `Some(true)`, the difficulty will be set regardless of the current state.
    /// If `force_update` is `Some(false)` or `None`, the difficulty will only be updated if it is not locked.
    ///
    /// # Arguments
    ///
    /// * `difficulty`: The new difficulty level to set. This should be one of the variants of the `Difficulty` enum.
    /// * `force_update`: An optional boolean that, if set to `Some(true)`, forces the difficulty to be updated even if it is currently locked.
    ///
    /// # Note
    ///
    /// This function does not handle the actual mob spawn options update, which is a TODO item for future implementation.
    pub fn set_difficulty(&self, difficulty: Difficulty, force_update: bool) {
        let current_info = self.level_info.load();
        if current_info.difficulty_locked && !force_update {
            return;
        }

        let new_difficulty = if self.basic_config.hardcore {
            Difficulty::Hard
        } else {
            difficulty
        };

        let mut new_info = (**current_info).clone();

        new_info.difficulty = new_difficulty;
        let locked = new_info.difficulty_locked;
        self.level_info.store(Arc::new(new_info));

        for world in self.worlds.load().iter() {
            world.set_difficulty(new_difficulty);
            world.broadcast_editioned(
                &CChangeDifficulty::new(new_difficulty as u8, locked),
                &pumpkin_protocol::bedrock::client::CSetDifficulty {
                    difficulty: (new_difficulty as u32).into(),
                },
            );
        }
    }

    /// Sets the difficulty lock status of the server and broadcasts the update to all players.
    pub fn set_difficulty_locked(&self, locked: bool) {
        let current_info = self.level_info.load();
        let mut new_info = (**current_info).clone();
        new_info.difficulty_locked = locked;
        let difficulty = new_info.difficulty;
        self.level_info.store(Arc::new(new_info));

        for world in self.worlds.load().iter() {
            world.broadcast_editioned(
                &CChangeDifficulty::new(difficulty as u8, locked),
                &pumpkin_protocol::bedrock::client::CSetDifficulty {
                    difficulty: (difficulty as u32).into(),
                },
            );
        }
    }

    /// Searches for a player by their username across all worlds.
    ///
    /// This function iterates through each world managed by the server and attempts to find a player with the specified username.
    /// If a player is found in any world, it returns an `Arc<Player>` reference to that player. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `name`: The username of the player to search for.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<Player>>` containing the player if found, or `None` if not found.
    pub fn get_player_by_name(&self, name: &str) -> Option<Arc<Player>> {
        for world in self.worlds.load().iter() {
            if let Some(player) = world.get_player_by_name(name) {
                return Some(player);
            }
        }
        self.players_in_credits()
            .find(|player| player.gameprofile.name.eq_ignore_ascii_case(name))
    }

    pub fn get_players_by_ip(&self, ip: IpAddr) -> Vec<Arc<Player>> {
        let mut players = Vec::<Arc<Player>>::new();

        for world in self.worlds.load().iter() {
            for player in world.players.load().iter() {
                if player.client.remote_ip() == Some(ip) {
                    players.push(player.clone());
                }
            }
        }
        players.extend(
            self.players_in_credits()
                .filter(|player| player.client.remote_ip() == Some(ip)),
        );

        players
    }

    /// Returns all players from all worlds, also those watching the end credits.
    pub fn get_all_players(&self) -> Vec<Arc<Player>> {
        let mut players = Vec::<Arc<Player>>::new();

        for world in self.worlds.load().iter() {
            players.extend(world.players.load().iter().cloned());
        }
        players.extend(self.players_in_credits());

        players
    }

    pub(crate) fn player_list(&self) -> Vec<Arc<Player>> {
        let mut players = self.get_all_players();
        let mut seen = FxHashSet::default();
        // Scoreboard recipients remain registered while a dimension change detaches them.
        players.extend(self.players.load().iter().cloned());
        players.retain(|player| !player.client.closed() && seen.insert(player.gameprofile.id));
        players
    }

    /// Recipients of a player's tab list entry, join and leave messages and chat.
    /// With isolated worlds, only players in the same world.
    pub(crate) fn audience_for(&self, player: &Player) -> Vec<Arc<Player>> {
        let mut players = self.player_list();
        if self.world_selector.get().is_some() {
            let world = player.world().uuid;
            players.retain(|other| other.world().uuid == world);
        }
        players
    }

    /// Isolates worlds from each other and places each login with `select`,
    /// which maps a player UUID to the UUID of a loaded world. A login without
    /// a loaded target world is refused. Returns false if already isolated.
    pub fn isolate_worlds(&self, select: WorldSelector) -> bool {
        self.world_selector.set(select).is_ok()
    }

    /// Whether [`Self::isolate_worlds`] is in effect.
    pub fn worlds_isolated(&self) -> bool {
        self.world_selector.get().is_some()
    }

    /// False only when worlds are isolated and the host has not placed this player.
    pub(crate) fn has_placement(&self, player: uuid::Uuid) -> bool {
        self.world_selector
            .get()
            .is_none_or(|select| select(player).is_some())
    }

    pub fn match_needs_terrain_index(&self) -> bool {
        self.level_options.capabilities.dynamic_light
            || self.level_options.missing_chunks == MissingChunkPolicy::Reject
    }

    /// Opens a private overworld for one match. Publish it only after
    /// applying the rules and preparing the pinned terrain and light.
    ///
    /// Terrain, entities and POIs come from the immutable `base` on demand, or
    /// from initialized air without one. Changes stay in this world's memory and
    /// are never written: the host must have chunk saving disabled. Changed
    /// chunks and entity records outlive their unload until the world closes.
    /// `root` is a private, otherwise unused directory for the empty storage
    /// folders.
    pub fn open_match_world(
        self: &Arc<Self>,
        root: PathBuf,
        base: Option<PathBuf>,
        terrain: MatchTerrain,
    ) -> Result<PreparingMatchWorld, String> {
        if self.level_options.capabilities.chunk_saving || self.level_options.static_world.is_some()
        {
            return Err("match worlds need a mutable host without chunk saving".into());
        }
        let mut options = self.level_options.clone();
        options.storage = pumpkin_world::level::StoragePolicy::Managed { base: base.clone() };
        options.keep_changes = true;
        // Only a bounded, pinned map can keep light across chunk borders.
        options.capabilities.dynamic_light &= base.is_some() && terrain == MatchTerrain::Lit;
        if base.is_none() || terrain == MatchTerrain::Empty {
            options.missing_chunks = MissingChunkPolicy::Empty;
        }
        let info = match &base {
            Some(base) => AnvilLevelInfo
                .read_world_info(base)
                .map_err(|err| format!("failed to read the match snapshot: {err}"))?,
            None => (**self.level_info.load()).clone(),
        };
        let dimension = self
            .datapack_manager
            .with_dimension_type_attributes(Dimension::OVERWORLD);
        let generator = info
            .world_gen_settings
            .dimensions
            .get(dimension.minecraft_name)
            .map(|settings| &settings.generator);
        let level = Level::from_root_folder_with_generator_and_options(
            &self.advanced_config.world,
            root,
            info.world_gen_settings.seed,
            dimension.clone(),
            generator,
            &options,
        )
        .map_err(|err| format!("failed to open match storage: {err}"))?;
        let world = {
            let _creating = self.lock_world_creation();
            self.prepare_world(level, dimension, Arc::new(ArcSwap::from_pointee(info)))
        };
        Ok(PreparingMatchWorld {
            server: self.clone(),
            world,
            published: false,
        })
    }

    /// Unpublishes a match world and disconnects its players. Returns false for
    /// the primary world, a saving world or one that is no longer published.
    /// Finish with [`Self::close_match_world`].
    pub fn unpublish_match_world(&self, world: &Arc<World>, reason: &TextComponent) -> bool {
        if world.level.capabilities.chunk_saving
            || self
                .worlds
                .load()
                .first()
                .is_some_and(|first| Arc::ptr_eq(first, world))
        {
            return false;
        }
        // An admission is either visible to the kick pass or sees the
        // removal and fails before inserting a player into the stale world.
        let admission = self
            .admission_closed
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut found = false;
        self.worlds.rcu(|worlds| {
            let mut remaining = (**worlds).clone();
            let before = remaining.len();
            remaining.retain(|other| !Arc::ptr_eq(other, world));
            found = remaining.len() != before;
            remaining
        });
        drop(admission);
        for player in world.players.load().iter() {
            player.kick(DisconnectReason::Kicked, reason);
        }
        found
    }

    /// Finishes [`Self::unpublish_match_world`]: waits for the chunk workers and
    /// releases the world's references. Nothing is saved.
    pub async fn close_match_world(&self, world: &Arc<World>) -> Result<(), String> {
        if world.level.capabilities.chunk_saving {
            return Err("refusing to discard a saved world".into());
        }
        world.unload().await;
        let result = world.level.shutdown_result().await;
        world.release_references();
        result
    }

    pub(crate) fn is_player_list_entry_current(&self, player: &Player) -> bool {
        !player.client.closed()
            && (self.has_scoreboard_recipient(player)
                || player
                    .world()
                    .get_online_player_by_uuid(player.gameprofile.id)
                    .is_some_and(|online| std::ptr::eq(online.as_ref(), player)))
    }

    /// Players out of every level while they watch the end credits, but still online
    /// (vanilla `PlayerList`).
    fn players_in_credits(&self) -> impl Iterator<Item = Arc<Player>> {
        let mut players = Vec::new();
        for world in self.worlds.load().iter() {
            players.extend(world.players_in_credits.load().iter().cloned());
        }
        players.into_iter()
    }

    pub fn for_each_player<F>(&self, mut f: F)
    where
        F: FnMut(&Arc<Player>),
    {
        let worlds = self.worlds.load();

        for world in worlds.iter() {
            let players = world.players.load();
            for player in players.iter() {
                f(player);
            }
        }
        for player in self.players_in_credits() {
            f(&player);
        }
    }

    /// Returns a random player from any of the worlds, or `None` if all worlds are empty.
    pub fn get_random_player(&self) -> Option<Arc<Player>> {
        let players = self.get_all_players();
        players.choose(&mut rand::rng()).map(Arc::<_>::clone)
    }

    /// Searches for a player by their UUID across all worlds.
    ///
    /// This function iterates through each world managed by the server and attempts to find a player with the specified UUID.
    /// If a player is found in any world, it returns an `Arc<Player>` reference to that player. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `id`: The UUID of the player to search for.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<Player>>` containing the player if found, or `None` if not found.
    pub fn get_player_by_uuid(&self, id: uuid::Uuid) -> Option<Arc<Player>> {
        for world in self.worlds.load().iter() {
            if let Some(player) = world.get_online_player_by_uuid(id) {
                return Some(player);
            }
        }
        None
    }

    /// Counts connected players across all worlds, excluding simulated players.
    ///
    /// This function iterates through each world and counts connected network players.
    ///
    /// # Returns
    ///
    /// The number of connected network players.
    pub fn get_player_count(&self) -> usize {
        let mut count = 0;
        for world in self.worlds.load().iter() {
            count += world
                .players
                .load()
                .iter()
                .filter(|player| {
                    !matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_))
                })
                .count();
        }
        count + self.players_in_credits().count()
    }

    /// Similar to [`Server::get_player_count`] >= n, but may be more efficient since it stops its iteration through all worlds as soon as n players were found.
    pub fn has_n_players(&self, n: usize) -> bool {
        let mut count = 0;
        for world in self.worlds.load().iter() {
            count += world
                .players
                .load()
                .iter()
                .filter(|player| {
                    !matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_))
                })
                .count();
            if count >= n {
                return true;
            }
        }
        count + self.players_in_credits().count() >= n
    }

    /// Returns the maximum number of players allowed on the server.
    #[must_use]
    pub const fn max_players(&self) -> u32 {
        self.advanced_config.networking.java.max_players
    }

    /// Starts the background telemetry task if enabled in configuration.
    pub fn start_telemetry(self: &Arc<Self>) {
        crate::telemetry::start_telemetry(self.clone());
    }

    /// Starts the background update checker task if enabled in configuration.
    pub fn start_update_checker(self: &Arc<Self>) {
        crate::update_checker::start_update_checker(self);
    }

    /// Notifies a joining player in chat if they are an operator and a Pumpkin update is available.
    pub fn notify_update_if_op(&self, player: &Player) {
        crate::update_checker::notify_update_if_op(self, player);
    }

    /// Generates a new container id.
    pub fn new_container_id(&self) -> u32 {
        self.container_id.fetch_add(1, Ordering::SeqCst)
    }

    /// Generates a new map id.
    pub fn next_map_id(&self) -> i32 {
        self.map_manager.next_map_id()
    }

    pub const fn get_branding(&self) -> CPluginMessage<'_> {
        self.branding.get_branding()
    }

    pub const fn get_status(&self) -> &std::sync::Mutex<CachedStatus> {
        &self.listing
    }

    async fn get_or_init_key_store(&self) -> &Arc<KeyStore> {
        self.key_store
            .get_or_init(|| async {
                let (tx, rx) = tokio::sync::oneshot::channel();
                self.compute_pool.spawn(move || {
                    let _ = tx.send(Arc::new(KeyStore::new()));
                });
                rx.await.unwrap_or_else(|_| Arc::new(KeyStore::new()))
            })
            .await
    }

    pub async fn encryption_request<'a>(
        &'a self,
        verification_token: &'a [u8; 4],
        should_authenticate: bool,
    ) -> CEncryptionRequest<'a> {
        self.get_or_init_key_store().await.encryption_request(
            "",
            verification_token,
            should_authenticate,
        )
    }

    pub async fn decrypt(&self, data: &[u8]) -> Result<Vec<u8>, EncryptionError> {
        let key_store = self.get_or_init_key_store().await.clone();
        let data = data.to_vec();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.compute_pool.spawn(move || {
            let _ = tx.send(key_store.decrypt(&data));
        });
        rx.await.map_err(|_| EncryptionError::FailedDecrypt)?
    }

    pub fn digest_secret(&self, secret: &[u8]) -> String {
        self.key_store.get().map_or_else(
            || KeyStore::new().get_digest(secret),
            |key_store| key_store.get_digest(secret),
        )
    }

    /// Vanilla `ServerCommonPacketListenerImpl.suspendFlushing`. Returns the suspended players.
    fn suspend_player_flushes(&self) -> Vec<Arc<Player>> {
        let mut suspended = Vec::new();
        self.for_each_player(|player| {
            if let Some(java) = player.client.java() {
                java.suspend_flushing();
                suspended.push(player.clone());
            }
        });
        suspended
    }

    /// Vanilla `resumeFlushing` / `Connection.flushChannel` at tick end (~50ms).
    /// Resumes the suspended set, not a fresh world scan
    /// off-tick respawn or world change can leave a player in no world's list at tick end.
    fn resume_player_flushes(suspended: &[Arc<Player>]) {
        for player in suspended {
            if let Some(java) = player.client.java() {
                java.resume_flushing();
            }
        }
    }

    /// Main server tick method. This now handles both player/network ticking (which always runs)
    /// and world/game logic ticking (which is affected by freeze state).
    pub fn tick(self: &Arc<Self>) {
        self.simulation_pool.install(|| {
            // Do not flush mid-tick; `Flush` is `flushChannel`.
            let suspended = self.suspend_player_flushes();
            if self.tick_rate_manager.runs_game_elements() {
                self.tick_worlds();
                // Always run player and network ticking, even when game is frozen
            } else {
                self.sync_game_time();
                self.tick_players_and_network();
            }
            self.flush_pending_block_updates();
            Self::resume_player_flushes(&suspended);
        });
    }

    fn flush_pending_block_updates(&self) {
        for world in self.worlds.load().iter() {
            world.flush_block_updates();
        }
    }

    /// Ticks essential server functions that must run even when the game is frozen.
    /// This includes player ticking (network, keep-alives) and flushing world updates to clients.
    pub fn tick_players_and_network(self: &Arc<Self>) {
        let worlds = self.worlds.load();

        for world in worlds.iter() {
            world.flush_block_updates();

            let players = world.players.load();
            players.par_iter().for_each(|player| {
                player.process_inbound_packets();
            });
            for player in world.players_in_credits.load().iter() {
                player.process_inbound_packets();
            }
            players.par_iter().for_each(|player| {
                player.tick(self);
            });
        }
    }

    /// Ticks the game logic for all worlds. This is the part that is affected by `/tick freeze`.
    pub fn tick_worlds(self: &Arc<Self>) {
        if self.capabilities().commands {
            let source = crate::command::CommandSender::Console
                .into_source(self)
                .with_silent();
            let _ = self
                .datapack_manager
                .execute_function(self, &source, "#minecraft:tick");
        }
        if self.advanced_config.plugins.enabled {
            self.plugin_manager.tick_loaders(self);
        }
        if self.capabilities().commands {
            self.scheduled_functions.tick(
                self,
                self.tick_count.load(std::sync::atomic::Ordering::Relaxed) as u64,
            );
        }

        self.sync_game_time();

        let worlds = self.worlds.load();
        worlds.par_iter().for_each(|world| {
            world.tick(self);
        });

        // Global tasks
        self.player_data_storage.tick(self);
    }

    /// Vanilla `tickChildren` "timeSync": every 20 ticks, also while frozen.
    /// Sync before `tickTime()`. `tick_count + 1` is this vanilla tick.
    fn sync_game_time(&self) {
        if self.tick_count.load(Ordering::Relaxed).wrapping_add(1) % 20 == 0
            && let Some(overworld) =
                self.worlds.load().iter().find(|world| {
                    world.dimension.minecraft_name == Dimension::OVERWORLD.minecraft_name
                })
        {
            overworld.force_game_time_synchronization(self);
        }
    }

    /// Updates the tick time statistics with the duration of the last tick.
    pub fn update_tick_times(&self, tick_duration_nanos: i64) {
        let tick_count = self.tick_count.fetch_add(1, Ordering::Relaxed);
        let index = (tick_count % 100) as usize;

        let mut tick_times = self
            .tick_times_nanos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old_time = tick_times[index];
        tick_times[index] = tick_duration_nanos;
        drop(tick_times);

        self.aggregated_tick_times_nanos
            .fetch_add(tick_duration_nanos - old_time, Ordering::Relaxed);

        let target_tick_nanos = self.tick_rate_manager.nanoseconds_per_tick();
        let idle_nanos = target_tick_nanos.saturating_sub(tick_duration_nanos);

        let sample_slice = [
            tick_duration_nanos.max(target_tick_nanos),
            tick_duration_nanos,
            0,
            idle_nanos,
        ];
        let packet = pumpkin_protocol::java::client::play::CDebugSample::new(
            &sample_slice,
            pumpkin_protocol::codec::var_int::VarInt(0),
        );
        for world in self.worlds.load().iter() {
            let players = world.players.load();
            let recipients = players
                .iter()
                .filter(|player| {
                    player.subscribed_debug_sample.load(Ordering::Relaxed)
                        && player.permission_lvl.load() >= pumpkin_util::PermissionLvl::Two
                })
                .filter_map(|player| player.client.java());
            World::broadcast_java_clients(&packet, recipients);
        }
    }

    /// Gets the rolling average tick time over the last 100 ticks, in nanoseconds.
    pub fn get_average_tick_time_nanos(&self) -> i64 {
        let tick_count = self.tick_count.load(Ordering::Relaxed);
        let sample_size = (tick_count as usize).min(100);
        if sample_size == 0 {
            return 0;
        }
        self.aggregated_tick_times_nanos.load(Ordering::Relaxed) / sample_size as i64
    }

    /// Returns the average Milliseconds Per Tick (MSPT).
    pub fn get_mspt(&self) -> f64 {
        let avg_nanos = self.get_average_tick_time_nanos();
        // Convert nanoseconds to decimal milliseconds
        avg_nanos as f64 / 1_000_000.0
    }

    /// Returns the Ticks Per Second (TPS).
    pub fn get_tps(&self) -> f64 {
        let mspt = self.get_mspt();
        if mspt <= 0.0 {
            return 0.0;
        }
        1000.0 / mspt
    }

    /// Returns a copy of the last 100 tick times.
    pub fn get_tick_times_nanos_copy(&self) -> [i64; 100] {
        *self
            .tick_times_nanos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub async fn register_service(self: &Arc<Self>, service_name: String) {
        let service_event =
            crate::plugin::api::events::server::service_register::ServiceRegisterEvent::new(
                service_name,
            );
        self.plugin_manager.fire(self, service_event).await;
    }

    pub async fn unregister_service(self: &Arc<Self>, service_name: String) {
        let service_event =
            crate::plugin::api::events::server::service_unregister::ServiceUnregisterEvent::new(
                service_name,
            );
        self.plugin_manager.fire(self, service_event).await;
    }

    pub async fn tab_complete(self: &Arc<Self>, buffer: String, completions: Vec<String>) {
        let tab_event = crate::plugin::api::events::server::tab_complete::TabCompleteEvent::new(
            buffer,
            completions,
        );
        self.plugin_manager.fire(self, tab_event).await;
    }

    pub async fn enable_plugin(self: &Arc<Self>, plugin_name: String) {
        let enable_event =
            crate::plugin::api::events::server::plugin_enable::PluginEnableEvent::new(plugin_name);
        self.plugin_manager.fire(self, enable_event).await;
    }

    pub async fn disable_plugin(self: &Arc<Self>, plugin_name: String) {
        let disable_event =
            crate::plugin::api::events::server::plugin_disable::PluginDisableEvent::new(
                plugin_name,
            );
        self.plugin_manager.fire(self, disable_event).await;
    }
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Resolves a portable world name below `root`. The primary world also accepts its own name.
/// Returns `None` for empty or dot-only names (e.g. `""`, `"."`, `".."`).
fn world_storage_path(root: &Path, name: &Path) -> Option<PathBuf> {
    let folder = world_folder(name);
    if folder.as_os_str().is_empty() {
        return None;
    }
    if root
        .file_name()
        .is_some_and(|name| folder == Path::new(name))
    {
        Some(root.to_path_buf())
    } else {
        Some(root.join(folder))
    }
}

/// `name` as a folder below the world path. `.` and `..` are resolved so every spelling of a
/// folder gives the same path, and the result can't leave the world path.
fn world_folder(name: &Path) -> PathBuf {
    let mut folder = PathBuf::new();
    for component in name.components() {
        match component {
            Component::Normal(part) => folder.push(part),
            Component::ParentDir => {
                folder.pop();
            }
            _ => {}
        }
    }
    folder
}

#[cfg(all(test, feature = "worldgen"))]
mod worldgen_tests {
    use super::{Path, world_folder};

    #[tokio::test]
    async fn worker_world_creation_uses_storage_identity_and_saved_generator()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::{dimension::Dimension, noise_settings::NoiseSettings};
        use pumpkin_util::world_seed::Seed;
        use pumpkin_world::world_info::{
            GeneratorSettings, MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, WorldGenSettings,
            data_files::write_world_gen_settings,
        };
        use std::sync::Arc;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let dimension = Dimension::OVERWORLD;
        let seed = Seed(125);
        let mut settings = WorldGenSettings::new(seed);
        settings
            .dimensions
            .get_mut(dimension.minecraft_name)
            .ok_or("missing saved Overworld generator")?
            .generator
            .settings = Some(GeneratorSettings::Reference(
            "minecraft:floating_islands".into(),
        ));
        let nested_path = folder.path().join("maps/arena");
        write_world_gen_settings(
            &nested_path,
            &settings,
            MAXIMUM_SUPPORTED_WORLD_DATA_VERSION,
        )?;

        let (nested, top) = tokio::task::spawn_blocking({
            let server = server.clone();
            move || {
                assert!(
                    server
                        .create_world_with_generator("bad".into(), dimension.clone(), None, |_| {
                            Err("worker failed to compile".to_string())
                        })
                        .is_err()
                );

                let nested = server.create_world_with_generator(
                    "maps/arena".into(),
                    dimension.clone(),
                    None,
                    |generator| {
                        let noise = generator.vanilla().ok_or("missing saved noise generator")?;
                        assert_eq!(noise.settings, &NoiseSettings::FLOATING_ISLANDS);
                        assert_eq!(generator.seed(), seed.0);
                        Ok(Arc::new(
                            pumpkin_world::generation::generator::WorldGenerator::Noise(
                                noise.clone(),
                            ),
                        ))
                    },
                )?;
                let alias = "maps/arena/dimensions/minecraft/overworld";
                let existing = server.create_world(alias.into(), dimension.clone());
                assert!(Arc::ptr_eq(&existing, &nested));
                let mut built = false;
                assert!(
                    server
                        .create_world_with_generator(alias.into(), dimension.clone(), None, |_| {
                            built = true;
                            Err("unexpected generator construction".into())
                        })
                        .is_err()
                );
                assert!(!built);
                let top = server.create_world("./arena".into(), dimension.clone());
                let same = server.create_world("maps/../maps/arena".into(), dimension);
                assert!(Arc::ptr_eq(&same, &nested));
                Ok::<_, String>((nested, top))
            }
        })
        .await??;

        assert_eq!(nested.level.level_folder.root_folder, nested_path);
        assert_eq!(
            top.level.level_folder.root_folder,
            folder.path().join("arena")
        );
        assert_eq!(nested.level.seed.0, seed.0);
        let found = server
            .get_world_by_name("maps/arena")
            .ok_or("missing nested world")?;
        assert!(Arc::ptr_eq(&found, &nested));
        let found = server
            .get_world_by_name("arena")
            .ok_or("missing top-level world")?;
        assert!(Arc::ptr_eq(&found, &top));
        assert!(!folder.path().join("bad").exists());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn worker_seed_override_preserves_imported_settings()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::world_seed::Seed;
        use pumpkin_world::generation::generator::WorldGenerator;
        use pumpkin_world::world_info::{
            MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, WorldGenSettings,
            data_files::{read_world_gen_settings, write_world_gen_settings},
        };
        use std::sync::Arc;

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let path = folder.path().join("imported");
        let original = WorldGenSettings::new(Seed(125));
        write_world_gen_settings(&path, &original, MAXIMUM_SUPPORTED_WORLD_DATA_VERSION)?;
        let reopened = tokio::task::spawn_blocking({
            let server = server.clone();
            move || {
                server.create_world_with_generator(
                    "imported".into(),
                    Dimension::OVERWORLD,
                    Some(1234),
                    |generator| {
                        let noise = generator.vanilla().ok_or("missing saved noise generator")?;
                        Ok(Arc::new(WorldGenerator::Noise(noise.clone())))
                    },
                )
            }
        })
        .await??;
        assert_eq!(reopened.level.seed.0, 1234);
        assert_eq!(reopened.level_info.load().world_gen_settings.seed, 1234);
        let settings = read_world_gen_settings(&path).ok_or("missing settings")?;
        assert_eq!(settings.seed, 1234);
        assert_eq!(settings.dimensions, original.dimensions);
        let blocked_root = folder.path().join("blocked");
        write_world_gen_settings(
            &blocked_root,
            &original,
            MAXIMUM_SUPPORTED_WORLD_DATA_VERSION,
        )?;
        let blocked = blocked_root.join("dimensions/minecraft/overworld");
        std::fs::create_dir_all(&blocked)?;
        std::fs::write(blocked.join("poi"), b"not a directory")?;
        assert!(
            server
                .try_create_world_with_seed("blocked".into(), Dimension::OVERWORLD, None)
                .is_err()
        );
        assert!(
            server
                .create_world_with_generator(
                    "blocked".into(),
                    Dimension::OVERWORLD,
                    Some(1234),
                    |generator| {
                        let noise = generator.vanilla().ok_or("missing saved noise generator")?;
                        Ok(Arc::new(WorldGenerator::Noise(noise.clone())))
                    },
                )
                .is_err()
        );
        assert_eq!(
            read_world_gen_settings(&blocked_root)
                .ok_or("missing settings")?
                .seed,
            125
        );
        assert!(server.get_world_by_name("blocked").is_none());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn worker_world_has_its_own_saved_seed_and_spawn()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::generation::generator::{CustomChunkGenerator, WorldGenerator};
        use pumpkin_world::world_info::{
            WorldInfoReader, anvil::AnvilLevelInfo, data_files::read_world_gen_settings,
        };
        use std::sync::Arc;

        struct Worker;
        impl CustomChunkGenerator for Worker {
            fn dimension(&self) -> &Dimension {
                &Dimension::THE_NETHER
            }
            fn seed(&self) -> u64 {
                1234
            }
            fn find_spawn_position(&self) -> Option<BlockPos> {
                Some(BlockPos::new(42, 80, -10))
            }
        }
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let primary = server.level_info.load_full();
        let world = tokio::task::spawn_blocking({
            let server = server.clone();
            move || {
                server.create_world_with_generator(
                    "worker".into(),
                    Dimension::THE_NETHER,
                    Some(1234),
                    |_| Ok(Arc::new(WorldGenerator::Custom(Arc::new(Worker)))),
                )
            }
        })
        .await??;
        assert_eq!(world.get_spawn_location().0, BlockPos::new(42, 80, -10));
        assert!(Arc::ptr_eq(&primary, &server.level_info.load_full()));
        let path = folder.path().join("worker");
        assert_eq!(
            read_world_gen_settings(&path).ok_or("missing seed")?.seed,
            1234
        );
        let saved = AnvilLevelInfo.read_world_info(&path)?;
        assert_eq!((saved.spawn_x, saved.spawn_y, saved.spawn_z), (42, 80, -10));
        assert_eq!(saved.spawn_dimension, Dimension::THE_NETHER.minecraft_name);
        let overworld = tokio::task::spawn_blocking({
            let server = server.clone();
            move || server.create_world("worker".into(), Dimension::OVERWORLD)
        })
        .await?;
        assert!(Arc::ptr_eq(&overworld.level_info, &world.level_info));
        let conflict = server.create_world_with_generator(
            "worker".into(),
            Dimension::THE_END,
            Some(125),
            |_| Err("unexpected generator construction".into()),
        );
        assert_eq!(
            conflict.err().as_deref(),
            Some("cannot change the seed while another dimension is loaded")
        );
        assert_eq!(
            AnvilLevelInfo
                .read_world_info(&path)?
                .world_gen_settings
                .seed,
            1234
        );
        let mut changed = (*world.level_info.load_full()).clone();
        changed.spawn_x = 100;
        changed.game_rules.mob_griefing = false;
        world.level_info.store(Arc::new(changed));
        server.save_all_world_info()?;
        assert_eq!(AnvilLevelInfo.read_world_info(&path)?.spawn_x, 100);
        let mut changed = (*world.level_info.load_full()).clone();
        changed.spawn_x = 101;
        changed.spawn_dimension = Dimension::OVERWORLD.minecraft_name.to_string();
        world.level_info.store(Arc::new(changed));
        server.unload_world("worker").await?;
        let saved = AnvilLevelInfo.read_world_info(&path)?;
        assert_eq!(saved.spawn_x, 101);
        assert_eq!(saved.spawn_dimension, Dimension::OVERWORLD.minecraft_name);
        assert!(!saved.game_rules.mob_griefing);
        assert_eq!(server.level_info.load().spawn_x, primary.spawn_x);
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn aliases_resolve_to_one_folder_inside_the_world_path() {
        assert_eq!(
            world_folder(Path::new("maps/../maps/arena")),
            world_folder(Path::new("maps/arena"))
        );
        assert_eq!(
            world_folder(Path::new("./maps//arena/")),
            world_folder(Path::new("maps/arena"))
        );
        assert_eq!(
            world_folder(Path::new("../../etc")),
            world_folder(Path::new("etc"))
        );
        assert_eq!(
            world_folder(Path::new("/abs/arena")),
            world_folder(Path::new("abs/arena"))
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{
        AdvancedConfiguration, BasicConfiguration, Dimension, Server, TelemetryConfig, VanillaData,
    };
    use crate::plugin::{
        BoxFuture, EventRoHandler,
        api::events::{EventPriority, world::world_load::WorldUnloadEvent},
    };
    use pumpkin_config::chunk::{AnvilChunkConfig, ChunkConfig};
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::{ChunkData, io::Dirtiable};
    use std::{
        fs,
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    #[tokio::test]
    async fn disconnect_releases_player_and_inventory() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::{java_sound_recipient, server};

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing overworld")?;
        let (player, _peer) = java_sound_recipient(&server, &world, "disconnect")?;
        player
            .screen_handler_sync_handler
            .store_player(player.clone());
        let weak = Arc::downgrade(&player);
        let client = player.client.java().ok_or("expected Java client")?;
        client.close();
        client.await_tasks().await;
        player.remove().await;
        server.remove_player(&player);
        drop(player);
        assert!(weak.upgrade().is_none());
        for world in server.worlds.load().iter() {
            world.shutdown().await?;
        }
        Ok(())
    }

    struct ReopenRegionOnUnload {
        pos: Vector2<i32>,
        ran: AtomicBool,
    }

    impl EventRoHandler<WorldUnloadEvent> for ReopenRegionOnUnload {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a WorldUnloadEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let level = &event.world.level;
                let root = &level.level_folder.root_folder;
                assert_eq!(open_regions(root), 0);
                assert!(!level.is_chunk_loaded(&self.pos));
                assert!(level.is_chunk_generated(self.pos).await);
                assert_eq!(open_regions(root), 1);
                self.ran.store(true, Ordering::Relaxed);
            })
        }
    }

    fn open_regions(world: &Path) -> usize {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
            .filter(|path| {
                path.starts_with(world) && path.extension().is_some_and(|ext| ext == "mca")
            })
            .count()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unloading_world_closes_anvil_regions() {
        let folder = tempfile::tempdir().unwrap();
        let basic = BasicConfiguration {
            default_level_name: folder.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.world.chunk = ChunkConfig::Anvil(AnvilChunkConfig::default());
        let server = Server::new(
            basic,
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await
        .unwrap();

        let pos = Vector2::new(64, 64);
        let reopen = Arc::new(ReopenRegionOnUnload {
            pos,
            ran: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_nonblocking::<WorldUnloadEvent, _>(
                reopen.clone(),
                EventPriority::Normal,
                None,
            );

        for retain_world in [false, true] {
            let world = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
            let root = world.level.level_folder.root_folder.clone();
            let chunk = ChunkData::empty_sync(pos.x, pos.y);
            chunk.mark_dirty(true);
            world.level.write_chunks(vec![(pos, chunk)]).await;

            let entities = world.level.get_entity_chunk(pos).await;
            entities.mark_dirty(true);
            world.level.write_entity_chunks(vec![(pos, entities)]).await;

            assert_eq!(open_regions(&root), 2);
            let weak = Arc::downgrade(&world);
            let retained = retain_world.then_some(world);
            server.unload_world("arena").await.unwrap();

            assert!(reopen.ran.swap(false, Ordering::Relaxed));
            assert_eq!(open_regions(&root), 0);
            drop(retained);
            assert!(weak.upgrade().is_none());
            fs::remove_dir_all(&root).unwrap();
        }
        server.shutdown().await;
    }
}
