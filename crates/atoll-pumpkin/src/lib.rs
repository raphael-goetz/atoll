//! Independently hosted Pumpkin instances with tick-boundary commands and telemetry.

pub mod actors;
mod arena;
mod arrival;
mod blocks;
mod build;
mod capabilities;
mod chat;
mod checkpoint;
mod config;
mod console;
mod distro;
mod edits;
mod figures;
pub mod furniture;
mod hud;
mod instance;
pub mod items;
mod lighting;
mod lobby;
mod menus;
pub mod mobs;
mod packs;
mod scenes;
mod settings;
mod sounds;
mod storage;
#[cfg(all(test, feature = "full"))]
mod survival_tests;
mod tick;
#[cfg(test)]
mod tracking_tests;
mod transport;
mod wand;
mod world;

use std::{
    io,
    net::SocketAddr,
    path,
    sync::{Arc, Weak, atomic::AtomicU64},
    time::Duration,
};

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

pub use arena::{
    ArenaConfig, ArenaError, MAX_MATCHES, MatchId, MatchInfo, MatchSlots, MatchState, MatchTemplate,
};
pub use arrival::{ArrivalError, Redemption, ReservedSeat};
pub use blocks::{BlockContent, BlockEditError, CarrierStates, PlacedBlock};
pub use build::{BuildAccess, BuildChunk, BuildRole};
pub use capabilities::SubsystemCapabilities;
pub use chat::{ChatConfig, FORWARDED_REFUSAL};
pub use checkpoint::SaveOutcome;
pub use config::{EngineConfig, ExecutorBudget, ForwardingConfig, WorldKind};
pub use distro::{Distro, compiled_capabilities};
pub use edits::{
    BlockWrite, DisplayWrite, EditBatch, EditBlock, EditDisplay, EditOptions, EditSkipped,
    EditWriteError, UnknownBlock, block_name, block_of_state, canonical_entity, export_display,
    import_display, same_block, same_display, state_from_name, state_name, state_with, states_with,
    turn_state,
};
pub use figures::{
    Body, Dialogue, DialogueToken, FigureContent, FigureError, FigureEvent, FigureId, FigureSpec,
    FigureStats, Figures, MAX_CHOICES, MAX_FIGURES,
};
pub use hud::{HudContent, HudDeliveryError, HudScope, Huds, ShownHud};
pub use lobby::{ChunkCacheStats, LobbyConfig, SubsystemWork};
pub use menus::{
    EMIT_PERMISSION, KIT_PERMISSION, MenuError, MenuEvent, MenuEventKind, MenuStack, MenuView,
    MenuViewer, Menus, OPEN_PERMISSION, OPERATION_PERMISSION, TRANSFER_PERMISSION,
};
pub use packs::PackGate;
pub use scenes::{SCENE_PERMISSION, SceneContent, SceneEnd, SceneError, SceneEvent};
pub use settings::{RestartReason, SettingsReport};
pub use sounds::{SoundClock, SoundContent, SoundDeliveryError, SoundWorld, Sounds};
pub use storage::{MissingChunkPolicy, StorageConfig, StorageMode};
pub use tick::{CommandError, CommandQueue, CommandReceipt, MatchPlayer, TickContext, TickMetrics};
pub use transport::{AdmissionGate, ManagedArrival};
pub use wand::{BuilderPose, WandClick, WandListener};

/// Configuration, initialization or shutdown failure.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// A running instance already has this writable data directory open.
    #[error("another engine is using this data directory")]
    AlreadyRunning,
    /// A previous owner cannot reuse an old or revoked generation.
    #[error("stale world writer generation")]
    StaleWriter,
    /// A published source needs an explicit conversion into a separate world.
    #[error(
        "world requires conversion: set convert = true with a source and an empty writable directory"
    )]
    ConversionRequired,
    /// The save did not produce a verified checkpoint.
    #[error("world checkpoint failed: {0}")]
    Checkpoint(String),
    /// The pre-tick checkpoint request was not accepted or completed.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// An explicit generation request conflicts with the missing-chunk policy.
    #[error("terrain generation is disabled for this world")]
    GenerationDisabled,
    /// A requested chunk was refused or could not be loaded.
    #[error("terrain chunk unavailable")]
    ChunkUnavailable,
    /// Invalid host configuration.
    #[error("invalid server configuration: {0}")]
    InvalidConfig(&'static str),
    /// The artifact omits one or more requested implementations.
    #[error("capabilities unavailable in this binary: {0}")]
    UnavailableCapabilities(String),
    /// A filesystem or listener operation failed.
    #[error("server I/O failed: {0}")]
    Io(#[from] io::Error),
    /// Saved records are damaged or were written by a newer version. Nothing
    /// replaces the file.
    #[error("cannot read {}, which is damaged or from a newer version: {source}", path.display())]
    Records {
        /// The file to restore or to open with the newer version.
        path: std::path::PathBuf,
        /// What did not fit.
        source: serde_json::Error,
    },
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
    /// instance directory per engine. Conversion requires an explicit import.
    pub async fn start(config: EngineConfig) -> Result<RunningEngine, EngineError> {
        Self::start_inner(config, None, None).await
    }

    /// Require a reservation on each trusted TCP connection before Velocity
    /// login. The runtime host supplies the authenticated handoff protocol.
    pub async fn start_managed(
        config: EngineConfig,
        gate: Arc<AdmissionGate>,
    ) -> Result<RunningEngine, EngineError> {
        if config.forwarding.is_none() {
            return Err(EngineError::InvalidConfig(
                "managed admission requires forwarding",
            ));
        }
        Self::start_inner(config, Some(gate), None).await
    }

    async fn start_inner(
        mut config: EngineConfig,
        gate: Option<Arc<AdmissionGate>>,
        build: Option<Arc<BuildAccess>>,
    ) -> Result<RunningEngine, EngineError> {
        config.normalize_legacy();
        config.validate()?;
        let chat = chat::Chat::prepare(&config)?;
        let applied = settings::Applied::new(config.clone());
        let (mut basic, mut advanced) = config.settings()?;
        if build.is_some() {
            // Admission and interaction privileges come from the project.
            basic.spawn_protection = 0;
        }
        let trusted_proxies = if let Some(forwarding) = config.forwarding {
            let (secret, peers) = tokio::task::spawn_blocking(move || forwarding.load()).await??;
            advanced.networking.proxy.velocity.secret = secret;
            Some(peers)
        } else {
            None
        };
        // Reserve the port first so a conflict leaves the data directory untouched.
        let listener = TcpListener::bind(advanced.networking.java.address).await?;
        let address = listener.local_addr()?;
        advanced.networking.java.address = address;
        let root = path::absolute(&config.data_dir)?;
        let mut paths = ServerPaths::under(&root);
        let storage_config = config.storage.clone();
        let lobby = config.lobby;
        let seed = basic.seed;
        let storage = Arc::new(
            tokio::task::spawn_blocking(move || {
                if let Some(policy) = lobby {
                    storage_config.open_static(&root, policy.spawn, seed)
                } else {
                    storage_config.open(&root)
                }
            })
            .await??,
        );
        paths.world.clone_from(&storage.root);
        let capabilities = config.capabilities.for_level();
        let (ticks, hooks) = tick::Ticks::new(config.command_capacity)?;
        let prepare = if lobby.is_some() {
            PreparedServer::new_read_only
        } else {
            world::prepare(&paths.world, &basic, config.world)?;
            PreparedServer::new
        };
        let mut prepared = prepare(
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
            capabilities,
            Vec::new(),
        )?
        .with_storage(storage.policy.clone(), config.storage.missing_chunks.into());
        if let Some(policy) = lobby {
            prepared = prepared.with_static_world(policy.for_level());
        }
        let server = prepared.load_worlds().await.map_err(setup_error)?;
        let items = items::install(&server);
        if let Some(policy) = lobby {
            lobby::install_rescue(&server, policy);
        }
        if config.distro == Some(Distro::Build) {
            build::install(&server, build)?;
        }
        // Placement must be in effect before the listener admits anyone.
        let arena = config.arena.map(|arena| {
            arena::Arena::install(&server, arena, storage.root.join(".atoll-matches"))
        });
        if trusted_proxies.is_some() {
            packs::install(&server)?;
        }
        let mut pumpkin = PumpkinServer::bind(Arc::clone(&server), false)
            .await
            .map_err(setup_error)?;
        if let Some(chat) = &chat {
            chat.install(&server);
        } else if trusted_proxies.is_some() {
            chat::refuse_command_chat(&server);
        }
        let managed = if let (Some(gate), Some(peers)) = (gate, trusted_proxies.as_ref()) {
            Some((listener, peers.clone(), gate, arena.clone()))
        } else {
            pumpkin.tcp_listener = Some(listener);
            pumpkin.trusted_velocity_proxies = trusted_proxies;
            None
        };

        // A cancelled start drops the handle, signalling stop. The task retains
        // the directory lock until the ticker and storage have been shut down.
        let (ready, started) = oneshot::channel();
        let active_storage = Arc::downgrade(&storage);
        let blocks = Arc::new(blocks::Slot::default());
        let saved_blocks = Arc::clone(&blocks);
        let furniture = Arc::new(furniture::Slot::default());
        let saved_furniture = Arc::clone(&furniture);
        let mobs = Arc::new(mobs::Slot::default());
        let saved_mobs = Arc::clone(&mobs);
        let next_local_client = Arc::new(AtomicU64::new(u64::MAX));
        let local_clients = Arc::clone(&next_local_client);
        let task = tokio::spawn(async move {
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
            if let Some((listener, peers, gate, arena)) = managed {
                drop(pumpkin.server.spawn_task(transport::listen(
                    Arc::clone(&pumpkin.server),
                    listener,
                    peers,
                    gate,
                    arena,
                    Arc::clone(&local_clients),
                )));
            }
            pumpkin
                .serve()
                .await
                .map_err(|error| EngineError::Shutdown(Box::new(error)))?;
            transport::verify_disconnects(&pumpkin.server, &local_clients)?;
            saved_blocks.save()?;
            if let Some(records) = saved_furniture.hold() {
                records.close()?;
            }
            saved_mobs.close()?;
            tokio::task::spawn_blocking(move || {
                Arc::try_unwrap(storage)
                    .map_err(|_| {
                        EngineError::Checkpoint("world still in use during shutdown".into())
                    })?
                    .finish(capabilities.chunk_saving)
            })
            .await?
        });
        let mut engine = RunningEngine {
            applied,
            chat,
            address,
            server,
            next_local_client,
            ticks,
            storage: active_storage,
            blocks,
            furniture,
            mobs,
            scenes: std::sync::OnceLock::new(),
            arena,
            items,
            outcome: None,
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
    applied: Arc<std::sync::Mutex<settings::Applied>>,
    chat: Option<Arc<chat::Chat>>,
    address: SocketAddr,
    server: Arc<Server>,
    next_local_client: Arc<AtomicU64>,
    ticks: tick::Ticks,
    storage: Weak<storage::Storage>,
    blocks: Arc<blocks::Slot>,
    furniture: Arc<furniture::Slot>,
    mobs: Arc<mobs::Slot>,
    scenes: std::sync::OnceLock<Arc<scenes::Runtime>>,
    arena: Option<Arc<arena::Arena>>,
    items: Arc<items::ItemRuntime>,
    outcome: Option<SaveOutcome>,
    task: Option<JoinHandle<Result<SaveOutcome, EngineError>>>,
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
            self.outcome = Some(result??);
        }
        Ok(())
    }

    /// Save a single tick boundary. Publication runs under the player save
    /// guard after all region writers have acknowledged their flushes.
    pub async fn checkpoint(&self) -> Result<SaveOutcome, EngineError> {
        let storage = self.storage.upgrade().ok_or(CommandError::Closed)?;
        if storage.writer.is_some() && !self.capabilities().chunk_saving {
            return Err(EngineError::Checkpoint(
                "chunk saving is disabled for this world".into(),
            ));
        }
        let server = Arc::clone(&self.server);
        let blocks = Arc::clone(&self.blocks);
        let furniture = Arc::clone(&self.furniture);
        let mobs = Arc::clone(&self.mobs);
        let receipt = self.commands().try_enqueue(move |_| {
            let Some(writer) = &storage.writer else {
                return Ok(SaveOutcome::Discarded);
            };
            writer.check()?;
            // A piece and the player who pays for it belong to one save.
            let records = furniture.hold();
            server
                .runtime
                .block_on(server.checkpoint(|| {
                    blocks.save().map_err(|e| e.to_string())?;
                    if let Some(records) = &records {
                        records.save().map_err(|e| e.to_string())?;
                    }
                    mobs.save().map_err(|e| e.to_string())?;
                    storage.publish().map_err(|e| e.to_string())
                }))
                .map_err(EngineError::Checkpoint)
        })?;
        receipt.wait().await?.1
    }

    /// Load terrain according to the profile, or explicitly request generation.
    /// Explicit generation is refused for both empty and reject policies.
    pub async fn load_chunk(&self, x: i32, z: i32, generate: bool) -> Result<(), EngineError> {
        use pumpkin_world::{chunk_system::ChunkPos, level::ChunkRequestError};
        let worlds = self.server.worlds.load_full();
        let level = &worlds.first().ok_or(EngineError::ChunkUnavailable)?.level;
        let pos = ChunkPos::new(x, z);
        if generate {
            level
                .request_generation(pos)
                .await
                .map_err(|error| match error {
                    ChunkRequestError::GenerationDisabled => EngineError::GenerationDisabled,
                    ChunkRequestError::Unavailable => EngineError::ChunkUnavailable,
                })?;
            Ok(())
        } else {
            level
                .try_get_or_fetch_chunk(pos, |_| ())
                .await
                .ok_or(EngineError::ChunkUnavailable)
        }
    }

    /// Close this instance's admission gate. Concurrent joins are either
    /// already in a world or refused when this method returns.
    pub fn close_admission(&self) {
        self.server.close_admission();
    }

    /// Request immediate shutdown of just this instance. Repeated requests are
    /// safe. Await [`Self::wait`] to check the final save and release storage.
    pub fn request_stop(&self) {
        self.close_admission();
        self.server.stop();
    }

    /// Wait for current players to leave after closing admission. Idempotent
    /// and safe to cancel. The instance continues ticking until stopped.
    pub async fn wait_for_departures(&self, grace: Duration) {
        self.close_admission();
        let _ = tokio::time::timeout(grace, async {
            while self.server.get_player_count() > 0 && !self.server.stop_token.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    /// Reject new sessions, allow existing players to leave, then force a stop
    /// at the deadline and wait for a verified final save or discard.
    pub async fn drain(mut self, grace: Duration) -> Result<SaveOutcome, EngineError> {
        self.wait_for_departures(grace).await;
        self.server.stop();
        self.wait().await?;
        self.outcome
            .take()
            .ok_or_else(|| EngineError::Checkpoint("no final save result".into()))
    }

    /// Stop immediately and wait for the final save or discard.
    pub async fn shutdown(self) -> Result<(), EngineError> {
        self.drain(Duration::ZERO).await.map(|_| ())
    }
}

impl Drop for RunningEngine {
    fn drop(&mut self) {
        self.server.stop();
    }
}
