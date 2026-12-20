//! Independently hosted Pumpkin instances with tick-boundary commands and telemetry.

mod capabilities;
mod config;
mod instance;
mod tick;
mod world;

use std::{io, net::SocketAddr, path, sync::Arc};

use pumpkin_config::{PumpkinConfig, TelemetryConfig};
use pumpkin_core::{
    PumpkinServer,
    server::{
        Server,
        host::{PreparedServer, ServerPaths},
    },
};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};
use uuid::Uuid;

pub use capabilities::SubsystemCapabilities;
pub use config::{EngineConfig, ExecutorBudget, WorldKind};
pub use tick::{CommandError, CommandQueue, CommandReceipt, TickContext, TickMetrics};

/// Configuration, initialization or shutdown failure.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// A running instance already has this writable data directory open.
    #[error("another engine is using this data directory")]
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
    /// A ticker or final save failed. Cleanup still ran for the remaining worlds.
    #[error("embedded server shutdown failed: {0}")]
    Shutdown(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The server task panicked or was cancelled.
    #[error("embedded server task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

/// Entry point for the embedded Java server.
pub struct Engine;

impl Engine {
    /// Return after world loading and the first complete tick, before accepting joins.
    ///
    /// Run on a Tokio runtime with I/O and timers enabled. Use a separate writable
    /// directory per engine. Existing region files can be converted on open.
    pub async fn start(config: EngineConfig) -> Result<RunningEngine, EngineError> {
        let (basic, mut advanced) = config.settings()?;
        // Pumpkin normally binds after opening and potentially converting the world.
        // Reserve the port first so a conflict leaves the data directory untouched.
        let listener = TcpListener::bind(advanced.networking.java.address).await?;
        let address = listener.local_addr()?;
        advanced.networking.java.address = address;
        let root = path::absolute(&config.data_dir)?;
        let directory = instance::lock(&root)?;
        let paths = ServerPaths::under(&root);
        let (ticks, hooks) = tick::Ticks::new(config.command_capacity)?;
        world::prepare(&paths.world, &basic, config.world)?;
        let prepared = PreparedServer::new(
            PumpkinConfig {
                basic,
                advanced,
                telemetry: TelemetryConfig {
                    enabled: false,
                    ..Default::default()
                },
            },
            paths,
            Some(config.workers.for_server()),
            config.capabilities.for_level(),
            Vec::new(),
        )?;
        let server = prepared.load_worlds().await.map_err(setup_error)?;
        let mut pumpkin = PumpkinServer::bind(Arc::clone(&server), false)
            .await
            .map_err(setup_error)?;
        pumpkin.tcp_listener = Some(listener);

        // A cancelled start drops the handle, signalling stop. The task retains
        // the directory lock until the ticker and storage have been shut down.
        let (ready, started) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _directory = directory;
            let startup = match pumpkin.start_ticker(hooks) {
                Ok(first_tick) => first_tick.wait().await,
                Err(error) => Err(error),
            };
            if let Err(error) = startup {
                pumpkin.server.shutdown().await;
                return Err(setup_error(error));
            }
            if ready.send(()).is_err() {
                pumpkin.server.stop();
            }
            pumpkin
                .serve()
                .await
                .map_err(|error| EngineError::Shutdown(Box::new(error)))
        });
        let mut engine = RunningEngine {
            address,
            server,
            ticks,
            task: Some(task),
        };
        if started.await.is_err() {
            engine.wait().await?;
            return Err(EngineError::Io(io::Error::other(
                "server stopped before readiness",
            )));
        }
        Ok(engine)
    }
}

fn setup_error(error: impl std::error::Error + Send + Sync + 'static) -> EngineError {
    EngineError::Setup(Box::new(error))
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
    ticks: tick::Ticks,
    task: Option<JoinHandle<Result<(), EngineError>>>,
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
