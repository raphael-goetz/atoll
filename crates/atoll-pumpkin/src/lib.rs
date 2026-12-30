//! Independently hosted Pumpkin instances with tick-boundary commands and telemetry.

pub mod actors;
mod arena;
mod arrival;
mod bedrock_resources;
mod blocks;
mod build;
mod capabilities;
mod chat;
mod checkpoint;
mod config;
mod console;
mod dev;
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
    time::{Duration, Instant},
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

pub use arena::presentation::game_prop_slot;
pub use arena::{
    ArenaConfig, ArenaError, MAX_MATCHES, MatchActions, MatchId, MatchInfo, MatchSlots, MatchState,
    MatchTemplate,
};
pub use arrival::{ArrivalError, Redemption, ReservedSeat};
pub use blocks::{BlockContent, BlockEditError, CarrierStates, PlacedBlock};
pub use build::{BuildAccess, BuildChunk, BuildRole};
pub use capabilities::SubsystemCapabilities;
pub use chat::{ChatConfig, FORWARDED_REFUSAL};
pub use checkpoint::{BackgroundSave, SaveOutcome, Stalls};
pub use config::{EngineConfig, ExecutorBudget, ForwardingConfig, WorldKind};
pub use dev::DebugRegion;
pub use distro::{Distro, compiled_capabilities};
pub use edits::{
    BlockWrite, DisplayWrite, EditBatch, EditBlock, EditDisplay, EditOptions, EditSkipped,
    EditWriteError, SliceReport, UnknownBlock, block_name, block_of_state, canonical_entity,
    export_display, import_display, same_block, same_display, state_from_name, state_name,
    state_with, states_with, turn_state,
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
pub use scenes::{
    PreparedScenes, SceneContent, SceneEnd, SceneError, SceneEvent, SceneVisit, SceneVisitDecision,
};
pub use settings::{RestartReason, SettingsReport};
pub use sounds::{SoundClock, SoundContent, SoundDeliveryError, SoundWorld, Sounds, game_sound};
pub use storage::{MissingChunkPolicy, StorageConfig, StorageMode, copy_build_world};
pub use tick::{
    CommandError, CommandQueue, CommandReceipt, MatchPlayer, TickContext, TickMetrics,
    game_block_state, game_kit_item, game_passable, game_sight_through,
};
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
    /// Too much changed in the last seconds to copy it while the game waits.
    #[error(
        "world checkpoint given up: {bytes} bytes to copy between two ticks, {limit} bytes allowed"
    )]
    CheckpointTooLarge {
        /// Bytes that were still to copy.
        bytes: u64,
        /// Most bytes one tick may wait for.
        limit: u64,
    },
    /// Copying what changed in the last seconds kept the game waiting too long.
    #[error(
        "world checkpoint exceeded {budget:?} after copying {copied} bytes ({bytes} bytes found)"
    )]
    CheckpointTooSlow {
        /// Bytes copied until then.
        copied: u64,
        /// Bytes found to copy before the scan finished or timed out.
        bytes: u64,
        /// Longest time one tick may wait for the copy.
        budget: Duration,
    },
    /// A copy of the world could fill the disk the running world writes to.
    #[error("no room for a world checkpoint: {needed} bytes needed, {available} bytes free")]
    CheckpointSpace {
        /// Size of the world with a reserve for what it writes meanwhile.
        needed: u64,
        /// Free bytes on its disk.
        available: u64,
    },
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
    /// Expected primary and water layer IDs for a Java state in a mixed test.
    /// The test client still reads both layers independently from the network.
    #[cfg(feature = "bedrock-test")]
    pub fn bedrock_test_layers(state: u16) -> Option<[u32; 2]> {
        let state = pumpkin_data::BlockStateId::new(state)?;
        let water = pumpkin_world::chunk::palette::bedrock_water_state(state);
        Some([state, water].map(pumpkin_data::BlockState::to_be_network_id))
    }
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
        config: EngineConfig,
        gate: Option<Arc<AdmissionGate>>,
        build: Option<Arc<BuildAccess>>,
    ) -> Result<RunningEngine, EngineError> {
        Self::start_listeners(config, gate, build, false)
            .await
            .map(|(engine, _)| engine)
    }

    /// Start a disposable offline test world with a second loopback listener.
    /// Never available through server configuration or managed admission.
    #[cfg(feature = "bedrock-test")]
    pub async fn start_bedrock_test(
        config: EngineConfig,
    ) -> Result<(RunningEngine, SocketAddr), EngineError> {
        if config.online_mode || config.forwarding.is_some() || !config.bind_address.is_loopback() {
            return Err(EngineError::InvalidConfig(
                "Bedrock tests require an offline loopback server without forwarding",
            ));
        }
        let (engine, address) = Self::start_listeners(config, None, None, true).await?;
        if let Some(address) = address {
            return Ok((engine, address));
        }
        engine.shutdown().await?;
        Err(EngineError::InvalidConfig(
            "Bedrock test listener did not start",
        ))
    }

    async fn start_listeners(
        mut config: EngineConfig,
        gate: Option<Arc<AdmissionGate>>,
        build: Option<Arc<BuildAccess>>,
        bedrock_test: bool,
    ) -> Result<(RunningEngine, Option<SocketAddr>), EngineError> {
        config.normalize_legacy();
        config.validate()?;
        let chat = chat::Chat::prepare(&config)?;
        let applied = settings::Applied::new(config.clone());
        let (mut basic, mut advanced) = config.settings()?;
        if bedrock_test {
            let bedrock = &mut advanced.networking.bedrock;
            bedrock.enabled = true;
            bedrock.nethernet.enabled = true;
            bedrock.nethernet.address = SocketAddr::from(([127, 0, 0, 1], 0));
            bedrock.nethernet.identity_key = config.data_dir.join("test-nethernet.der");
            bedrock.view_distance = advanced.networking.java.view_distance;
            bedrock.simulation_distance = advanced.networking.java.simulation_distance;
            bedrock.max_players = config.max_players;
        }
        if build.is_some() {
            // Admission and interaction privileges come from the project.
            basic.spawn_protection = 0;
            // A hosted project always starts from a fresh private copy. Its
            // checkpoint needs the Java terrain document for review and play.
            if config.storage.writer_generation.is_some() {
                advanced.world.chunk = storage::build_format();
            }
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
        let format = advanced.world.chunk.clone();
        let lobby = config.lobby;
        let seed = basic.seed;
        let storage = Arc::new(
            tokio::task::spawn_blocking(move || {
                if let Some(policy) = lobby {
                    storage_config.open_static(&root, policy.spawn, seed)
                } else {
                    storage_config.open_with_format(&root, &format)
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
        let rescue = lobby.map(|policy| lobby::install_rescue(&server, policy));
        if config.distro == Some(Distro::Build) {
            build::install(&server, build)?;
        }
        // Placement must be in effect before the listener admits anyone.
        let arena = config.arena.map(|arena| {
            arena::Arena::install(&server, arena, storage.root.join(".atoll-matches"))
        });
        if let Some(arena) = &arena {
            arena.presentation.set_items(Arc::downgrade(&items));
        }
        if trusted_proxies.is_some() {
            packs::install(&server)?;
        }
        let mut pumpkin = PumpkinServer::bind(Arc::clone(&server), false)
            .await
            .map_err(setup_error)?;
        let bedrock_address = pumpkin
            .nethernet_listener
            .as_ref()
            .map(|listener| listener.local_addr());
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
        let visits = Arc::new(transport::Visits::default());
        let managed_visits = Arc::clone(&visits);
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
                    managed_visits,
                )));
            }
            let stopped = pumpkin
                .serve()
                .await
                .map_err(|error| EngineError::Shutdown(Box::new(error)));
            // Pumpkin returns only the first failure. Even a player save error
            // can mask a failed overworld write. Keep the previous block index
            // unless the terrain save is known to have succeeded.
            let players = transport::verify_disconnects(&pumpkin.server, &local_clients);
            let blocks = if stopped.is_ok() {
                saved_blocks.save()
            } else {
                Ok(())
            };
            let furniture = saved_furniture
                .hold()
                .map_or(Ok(()), |records| records.close(stopped.is_ok()));
            let mobs = saved_mobs.close();
            stopped.and(players).and(blocks).and(furniture).and(mobs)?;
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
            rescue,
            overlays: (config.distro == Some(Distro::Dev)).then(dev::Overlays::default),
            chat,
            address,
            server,
            next_local_client,
            visits,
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
        Ok((engine, bedrock_address))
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
    rescue: Option<Arc<lobby::Rescue>>,
    overlays: Option<dev::Overlays>,
    chat: Option<Arc<chat::Chat>>,
    address: SocketAddr,
    server: Arc<Server>,
    next_local_client: Arc<AtomicU64>,
    visits: Arc<transport::Visits>,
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

/// What Atoll keeps beside the engine's own files in a world folder.
#[derive(Clone)]
struct Records {
    blocks: Arc<blocks::Slot>,
    furniture: Arc<furniture::Slot>,
    mobs: Arc<mobs::Slot>,
}

impl Records {
    /// Save the world, its players and these records in one tick. `copy` runs
    /// while nothing can write to the world folder.
    fn save<T>(
        &self,
        server: &Server,
        copy: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        // A piece and the player who pays for it belong to one save.
        let furniture = self.furniture.hold();
        server.runtime.block_on(server.checkpoint(|| {
            self.blocks.save().map_err(|e| e.to_string())?;
            if let Some(furniture) = &furniture {
                furniture.save().map_err(|e| e.to_string())?;
            }
            self.mobs.save().map_err(|e| e.to_string())?;
            copy()
        }))
    }
}

/// The steps of [`RunningEngine::background_checkpoint`]. The draft is deleted
/// on a blocking thread whatever ends them.
async fn save_beside(
    background: Arc<storage::Background>,
    limit: u64,
    budget: Duration,
    server: Arc<Server>,
    records: Records,
    commands: &CommandQueue,
    stalls: &mut Stalls,
) -> Result<SaveOutcome, EngineError> {
    let source = Arc::clone(&background);
    let draft = tokio::task::spawn_blocking(move || source.draft()).await??;
    let flushed = flush(&server, commands, stalls).await;
    if let Err(error) = flushed {
        discard(draft).await;
        return Err(error);
    }
    tokio::time::sleep(checkpoint::FLUSH_REST).await;
    let source = Arc::clone(&background);
    let mut draft = tokio::task::spawn_blocking(move || {
        let mut draft = draft;
        match source.refresh(&mut draft) {
            Ok(()) => Ok(draft),
            Err(error) => {
                draft.remove();
                Err(error)
            }
        }
    })
    .await??;
    let live = Arc::clone(&background);
    // The command hands the draft back in every case. Deleting it here would
    // stop the game for as long as that takes.
    let receipt = commands.try_enqueue(move |_| {
        let started = Instant::now();
        let mut copy = Duration::ZERO;
        let mut bytes = 0;
        // The save itself is done by then, so a checkpoint that is given up is
        // not reported as a failed save.
        let settled = records.save(&server, || {
            let started = Instant::now();
            let copied = live.settle(&mut draft, limit, budget);
            copy = started.elapsed();
            bytes = draft.copied;
            Ok(copied)
        });
        let settled = settled.map_err(EngineError::Checkpoint).flatten();
        (draft, settled, started.elapsed(), copy, bytes)
    })?;
    let (draft, settled, settle, copy, bytes) = receipt.wait().await?.1;
    stalls.settle = settle;
    stalls.copy = copy;
    stalls.copied_bytes = bytes;
    if let Err(error) = settled {
        discard(draft).await;
        return Err(error);
    }
    tokio::task::spawn_blocking(move || background.seal(draft)).await?
}

/// One tick that writes what the game holds in memory and copies nothing.
async fn flush(
    server: &Arc<Server>,
    commands: &CommandQueue,
    stalls: &mut Stalls,
) -> Result<(), EngineError> {
    let server = Arc::clone(server);
    let receipt = commands.try_enqueue(move |_| {
        let started = Instant::now();
        let flushed = server.runtime.block_on(server.checkpoint(|| Ok(())));
        (flushed, started.elapsed())
    })?;
    let (flushed, elapsed) = receipt.wait().await?.1;
    stalls.flush = elapsed;
    flushed.map_err(EngineError::Checkpoint)
}

/// Delete a draft on a blocking thread and wait for that.
async fn discard(draft: checkpoint::Draft) {
    if tokio::task::spawn_blocking(move || draft.remove())
        .await
        .is_err()
    {
        tracing::warn!("the removal of a checkpoint copy did not finish");
    }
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
        let records = self.records();
        let receipt = self.commands().try_enqueue(move |_| {
            let Some(writer) = &storage.writer else {
                return Ok(SaveOutcome::Discarded);
            };
            writer.check()?;
            records
                .save(&server, || storage.publish().map_err(|e| e.to_string()))
                .map_err(EngineError::Checkpoint)
        })?;
        receipt.wait().await?.1
    }

    fn records(&self) -> Records {
        Records {
            blocks: Arc::clone(&self.blocks),
            furniture: Arc::clone(&self.furniture),
            mobs: Arc::clone(&self.mobs),
        }
    }

    /// Whether this world has a published checkpoint, from this or an earlier
    /// run.
    pub fn has_checkpoint(&self) -> bool {
        self.storage
            .upgrade()
            .is_some_and(|storage| storage.root.join(".atoll/CURRENT").is_file())
    }

    /// [`Self::checkpoint`] for a server that keeps playing. The world is
    /// copied while it is live. One tick then only flushes, what that wrote is
    /// copied again beside the game, and a later tick copies just the files
    /// that changed in those few seconds. Verification follows after it.
    /// Too much left to copy gives the checkpoint up with
    /// [`EngineError::CheckpointTooLarge`], and a copy that takes too long with
    /// [`EngineError::CheckpointTooSlow`]. A failed required write fails the
    /// checkpoint. Each leaves the previous one current. A shutdown supersedes
    /// a checkpoint in progress.
    ///
    /// The returned future does not borrow the engine.
    pub fn background_checkpoint(
        &self,
    ) -> impl Future<Output = BackgroundSave> + Send + 'static + use<> {
        self.background_checkpoint_within(checkpoint::SETTLE_LIMIT, checkpoint::SETTLE_BUDGET)
    }

    /// [`Self::background_checkpoint`] that copies at most `limit` bytes and for
    /// about `budget` at most while the game waits. Tests pass small ones.
    fn background_checkpoint_within(
        &self,
        limit: u64,
        budget: Duration,
    ) -> impl Future<Output = BackgroundSave> + Send + 'static + use<> {
        let background = self
            .storage
            .upgrade()
            .filter(|_| self.capabilities().chunk_saving)
            .and_then(|storage| storage.background());
        let server = Arc::clone(&self.server);
        let records = self.records();
        let commands = self.commands();
        async move {
            let mut stalls = Stalls::default();
            let outcome = match background {
                Some(background) => {
                    save_beside(
                        Arc::new(background),
                        limit,
                        budget,
                        server,
                        records,
                        &commands,
                        &mut stalls,
                    )
                    .await
                }
                None => Ok(SaveOutcome::Discarded),
            };
            BackgroundSave { outcome, stalls }
        }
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
