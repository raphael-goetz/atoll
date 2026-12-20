//! Embedded Pumpkin lifecycle for a dedicated Atoll server process.
//!
//! Until Pumpkin supports per-instance player data paths, the engine owns the
//! process working directory. Use absolute paths in other tasks while it runs.

mod config;
mod instance;
mod world;

use std::{io, net::SocketAddr, sync::Arc};

use pumpkin_config::TelemetryConfig;
use pumpkin_core::{PumpkinServer, data::VanillaData, server::Server};
use tokio::{net::TcpListener, task::JoinHandle};
use uuid::Uuid;

pub use config::{EngineConfig, WorldKind};
use instance::InstanceDirectory;

/// Configuration, initialization or shutdown failure.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// An instance already owns this process's working directory.
    #[error("another embedded engine is active in this process")]
    AlreadyRunning,
    /// Invalid host configuration.
    #[error("invalid server configuration: {0}")]
    InvalidConfig(&'static str),
    /// A filesystem or listener operation failed.
    #[error("server I/O failed: {0}")]
    Io(#[from] io::Error),
    /// The new world could not be initialized with the requested terrain.
    #[error("could not load or persist the selected world preset")]
    Preset,
    /// The embedded server could not initialize its world or services.
    #[error("could not initialize Pumpkin: {0}")]
    Setup(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The server task panicked or was cancelled.
    #[error("embedded server task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

/// Entry point for the embedded Java server.
pub struct Engine;

impl Engine {
    /// Bind the listener, open the writable instance directory and initialize the world.
    ///
    /// Run on a Tokio runtime with I/O and timers enabled. This temporarily changes
    /// the process working directory. Only one engine may run per process. Pumpkin
    /// may convert existing region files on open, so use a writable copy.
    pub async fn start(config: EngineConfig) -> Result<RunningEngine, EngineError> {
        let (basic, mut advanced) = config.settings()?;
        // Pumpkin normally binds after opening and potentially converting the world.
        // Reserve the port first so a conflict leaves the data directory untouched.
        let listener = TcpListener::bind(advanced.networking.java.address).await?;
        let address = listener.local_addr()?;
        advanced.networking.java.address = address;
        let mut directory = InstanceDirectory::enter(&config.data_dir)?;
        world::prepare(&basic.get_world_path(), &basic, config.world)?;
        let telemetry = TelemetryConfig {
            enabled: false,
            ..Default::default()
        };
        let mut pumpkin = PumpkinServer::new(
            basic,
            advanced,
            telemetry,
            VanillaData::load(),
            Vec::new(),
            false,
        )
        .await
        .map_err(|error| EngineError::Setup(Box::new(error)))?;

        pumpkin.tcp_listener = Some(listener);
        let server = Arc::clone(&pumpkin.server);
        let task = tokio::spawn(async move {
            pumpkin.start().await;
            drop(pumpkin);
            directory.restore()
        });
        Ok(RunningEngine {
            address,
            server,
            task: Some(task),
        })
    }
}

/// A player's identity and server-side position at the time of observation.
#[derive(Clone, Debug, PartialEq)]
pub struct OnlinePlayer {
    /// UUID assigned to this profile at login.
    pub uuid: Uuid,
    /// Current profile name.
    pub name: String,
    /// East-west coordinate in blocks.
    pub x: f64,
    /// Height of the player's feet in blocks.
    pub y: f64,
    /// North-south coordinate in blocks.
    pub z: f64,
}

/// A bound server. Dropping the handle requests a stop without waiting for saves.
#[must_use = "keep the handle and await shutdown to finish saving the world"]
pub struct RunningEngine {
    address: SocketAddr,
    server: Arc<Server>,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl RunningEngine {
    /// Actual Java listener address, including the OS-assigned port for port zero.
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// Snapshot players across all worlds in unspecified order.
    ///
    /// Positions are sampled independently while the server keeps ticking.
    pub fn online_players(&self) -> Vec<OnlinePlayer> {
        let mut players = Vec::new();
        self.server.for_each_player(|player| {
            let position = player.position();
            players.push(OnlinePlayer {
                uuid: player.gameprofile.id,
                name: player.gameprofile.name.clone(),
                x: position.x,
                y: position.y,
                z: position.z,
            });
        });
        players
    }

    /// Wait for a server-initiated stop. Safe to cancel in a Tokio select.
    /// Subsequent calls return immediately once the task has been joined.
    pub async fn wait(&mut self) -> Result<(), EngineError> {
        if let Some(task) = &mut self.task {
            let result = task.await;
            self.task = None;
            result??;
        }
        Ok(())
    }

    /// Stop this instance and wait for connections and world saves to finish.
    /// Pumpkin currently reports some individual save failures only through logs.
    pub async fn shutdown(mut self) -> Result<(), EngineError> {
        self.server.stop();
        self.wait().await
    }
}

impl Drop for RunningEngine {
    fn drop(&mut self) {
        self.server.stop();
    }
}
