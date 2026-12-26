//! Host-owned paths and construction before any dimension is opened.

use super::{Server, executors::ExecutorBudget};
use crate::{data::VanillaData, logging::GzipRollingLogger, plugin::loader::PluginLoader};
use pumpkin_config::{LoadConfiguration, PumpkinConfig};
use pumpkin_world::{
    level::{LevelOptions, MissingChunkPolicy, StoragePolicy, SubsystemCapabilities},
    world_info::WorldInfoError,
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use tracing_subscriber::filter::LevelFilter;

impl Server {
    /// Radius used for simulation, chunk tickets and Java login.
    #[must_use]
    pub fn simulation_distance(&self) -> u8 {
        self.management_hub
            .settings
            .simulation_distance
            .load(std::sync::atomic::Ordering::Relaxed)
            .clamp(1, u32::from(pumpkin_config::MAX_VIEW_DISTANCE)) as u8
    }

    /// Apply on the simulation thread before the next tick. Stationary players
    /// already hold tickets, so moving them cannot be required for a change.
    pub fn set_simulation_distance(&self, distance: u8) {
        use pumpkin_protocol::java::client::play::CSetSimulationDistance;
        use pumpkin_world::chunk_system::ChunkLoading;

        let distance = distance.clamp(1, pumpkin_config::MAX_VIEW_DISTANCE);
        let previous = self
            .management_hub
            .settings
            .simulation_distance
            .swap(u32::from(distance), std::sync::atomic::Ordering::Relaxed);
        if previous == u32::from(distance) {
            return;
        }
        let packet = CSetSimulationDistance::new(i32::from(distance).into());
        let ticket = ChunkLoading::get_level_from_simulation_distance(distance);
        for world in self.worlds.load().iter() {
            for player in world.players.load().iter() {
                if let Some(client) = player.client.java() {
                    client.try_send_packet(&packet);
                }
                let mut held = player
                    .held_chunk_tickets
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some((_, _, pos, Some(old))) = held.as_mut() {
                    let mut loading = world
                        .level
                        .chunk_loading
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    loading.add_ticket(*pos, ticket);
                    loading.remove_ticket(*pos, *old);
                    *old = ticket;
                    loading.send_change();
                }
            }
        }
    }
}

/// Paths are independent so the host can mount each directory separately.
#[derive(Clone, Debug)]
pub struct ServerPaths {
    pub data: PathBuf,
    pub world: PathBuf,
    pub config: PathBuf,
    pub logs: PathBuf,
}

impl ServerPaths {
    #[must_use]
    pub fn under(root: &Path) -> Self {
        Self {
            data: root.join("data"),
            world: root.join("world"),
            config: root.to_owned(),
            logs: root.join("logs"),
        }
    }

    /// Hosts supplying configuration in memory can skip reading pumpkin.toml.
    #[must_use]
    pub fn load_config(&self) -> PumpkinConfig {
        PumpkinConfig::load(&self.config)
    }

    /// The host owns tracing dispatch. Never install a process-wide subscriber here.
    pub fn file_logger(
        &self,
        level: LevelFilter,
        filename: String,
    ) -> Result<GzipRollingLogger, Box<dyn std::error::Error>> {
        GzipRollingLogger::in_directory(level, filename, &self.logs)
    }
}

/// A server with a worker budget and access lists, before world I/O or ticking.
pub struct PreparedServer {
    pub(super) config: PumpkinConfig,
    pub(super) paths: ServerPaths,
    pub(super) data: VanillaData,
    pub(super) plugin_loaders: Vec<Arc<dyn PluginLoader>>,
    pub(super) budget: Option<ExecutorBudget>,
    pub(super) level_options: LevelOptions,
}

impl PreparedServer {
    /// Prepare a read-only host without creating access lists or a user cache.
    pub fn new_read_only(
        config: PumpkinConfig,
        paths: ServerPaths,
        budget: Option<ExecutorBudget>,
        capabilities: SubsystemCapabilities,
        plugin_loaders: Vec<Arc<dyn PluginLoader>>,
    ) -> io::Result<Self> {
        let data = VanillaData::read_only(&paths.data)?;
        Ok(Self::with_data(
            config,
            paths,
            data,
            budget,
            capabilities,
            plugin_loaders,
        ))
    }

    pub fn new(
        config: PumpkinConfig,
        paths: ServerPaths,
        budget: Option<ExecutorBudget>,
        capabilities: SubsystemCapabilities,
        plugin_loaders: Vec<Arc<dyn PluginLoader>>,
    ) -> io::Result<Self> {
        std::fs::create_dir_all(&paths.data)?;
        let data = VanillaData::load_from(&paths.data);
        Ok(Self::with_data(
            config,
            paths,
            data,
            budget,
            capabilities,
            plugin_loaders,
        ))
    }

    pub(super) fn with_data(
        config: PumpkinConfig,
        paths: ServerPaths,
        data: VanillaData,
        budget: Option<ExecutorBudget>,
        mut capabilities: SubsystemCapabilities,
        plugin_loaders: Vec<Arc<dyn PluginLoader>>,
    ) -> Self {
        capabilities.mob_ai &= cfg!(feature = "mob-ai");
        capabilities.natural_spawning &= cfg!(feature = "natural-spawning");
        capabilities.redstone &= cfg!(feature = "redstone");
        capabilities.block_ticks &= cfg!(feature = "block-ticks");
        capabilities.fluids &= cfg!(feature = "fluids");
        capabilities.chunk_saving &= cfg!(feature = "world-write");
        capabilities.dynamic_light &= cfg!(feature = "dynamic-light");
        Self {
            config,
            paths,
            data,
            plugin_loaders,
            budget,
            level_options: LevelOptions {
                capabilities,
                ..LevelOptions::default()
            },
        }
    }

    /// Select storage before opening metadata, player data or regions.
    #[must_use]
    pub fn with_storage(
        mut self,
        storage: StoragePolicy,
        missing_chunks: MissingChunkPolicy,
    ) -> Self {
        self.level_options.storage = storage;
        self.level_options.missing_chunks = missing_chunks;
        self
    }

    /// Enforce static terrain and a fixed player environment from the first chunk load.
    #[must_use]
    pub fn with_static_world(mut self, settings: pumpkin_world::level::StaticWorld) -> Self {
        self.level_options.static_world = Some(settings);
        self
    }

    /// Consume the preparation so worlds cannot be loaded twice.
    pub async fn load_worlds(self) -> Result<Arc<Server>, WorldInfoError> {
        Server::load_worlds(self).await
    }
}
