//! Host-owned paths and construction before any dimension is opened.

use super::{
    Server,
    executors::{self, ExecutorBudget},
};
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

/// A server with private executors and access lists, before world I/O or ticking.
pub struct PreparedServer {
    pub(super) config: PumpkinConfig,
    pub(super) paths: ServerPaths,
    pub(super) data: VanillaData,
    pub(super) plugin_loaders: Vec<Arc<dyn PluginLoader>>,
    pub(super) simulation_pool: Arc<rayon::ThreadPool>,
    pub(super) compute_pool: Arc<rayon::ThreadPool>,
    pub(super) level_options: LevelOptions,
}

impl PreparedServer {
    pub fn new(
        config: PumpkinConfig,
        paths: ServerPaths,
        budget: Option<ExecutorBudget>,
        capabilities: SubsystemCapabilities,
        plugin_loaders: Vec<Arc<dyn PluginLoader>>,
    ) -> io::Result<Self> {
        std::fs::create_dir_all(&paths.data)?;
        let data = VanillaData::load_from(&paths.data);
        Self::with_data(config, paths, data, budget, capabilities, plugin_loaders)
    }

    pub(super) fn with_data(
        config: PumpkinConfig,
        paths: ServerPaths,
        data: VanillaData,
        budget: Option<ExecutorBudget>,
        capabilities: SubsystemCapabilities,
        plugin_loaders: Vec<Arc<dyn PluginLoader>>,
    ) -> io::Result<Self> {
        let (simulation_pool, compute_pool, executors) = executors::build(budget)?;
        Ok(Self {
            config,
            paths,
            data,
            plugin_loaders,
            simulation_pool,
            compute_pool,
            level_options: LevelOptions {
                capabilities,
                executors,
                ..LevelOptions::default()
            },
        })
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

    /// Consume the preparation so worlds cannot be loaded twice.
    pub async fn load_worlds(self) -> Result<Arc<Server>, WorldInfoError> {
        Server::load_worlds(self).await
    }
}
