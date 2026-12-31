//! Headless Java and [Bedrock](bedrock) clients for testing Atoll servers and proxies.
//!
//! [`Bot::connect`] waits for play login and the first confirmed position.
//! [`Bot::connect_encrypted`] also performs the online key exchange with a
//! test session service. Neither path contacts an external account service.
//! While a bot is idle it keeps reading the socket and answering the server.
//! [`Bot::wait_for`] consumes events in order, including events queued during
//! login. Offline chat may include the server's formatting and player name.
//! Use [`BotOptions::pack_responses`] to script resource pack replies during
//! login, switches and play. Bots never fetch or execute the advertised assets.
//!
//! ```no_run
//! use atoll_testkit::{Bot, BotEvent, BotOptions, run_scenario};
//! use std::time::Duration;
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! run_scenario(async |server| {
//!     let addr = server.local_addr();
//!     let mut walker = Bot::connect(addr, BotOptions::named("Walker")).await?;
//!     let mut viewer = Bot::connect(addr, BotOptions::named("Viewer")).await?;
//!     walker.chat("hello atoll").await?;
//!     viewer.wait_for(
//!         |e| matches!(e, BotEvent::Chat { text, .. } if text.contains("hello atoll")),
//!         Duration::from_secs(3),
//!     ).await?;
//!     let [x, y, z] = walker.position();
//!     walker.move_to(x + 10.0, y, z).await?;
//!     walker.disconnect().await?;
//!     viewer.disconnect().await?;
//!     Ok(())
//! }).await
//! # }
//! ```

pub mod bedrock;
mod interactions;
mod items;
pub mod navigation;
mod session;
mod terrain;
mod test_player;

use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use atoll_pumpkin::{Engine, EngineConfig, EngineError, RunningEngine, WorldKind};
use atoll_wire::{WireError, packs, serverbound};
use session::{Action, Change};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{sleep, timeout},
};
use uuid::Uuid;

pub use atoll_wire::{PROTOCOL_VERSION, blocks::LightSample, serverbound::ChatMode};
pub use interactions::InteractionChange;
pub use terrain::Terrain;
pub use test_player::TestPlayer;

/// Packs a player has on disk. A Minecraft client keeps a server's pack under
/// its ID and hash, so the same file under a new ID is downloaded again.
#[derive(Clone, Debug, Default)]
pub struct PackStore(std::sync::Arc<std::sync::Mutex<std::collections::HashSet<(Uuid, String)>>>);

impl PackStore {
    /// Whether this pack was missing. It is present afterwards.
    fn fetch(&self, uuid: Uuid, hash: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((uuid, hash.to_owned()))
    }
}

/// Player identity and connection settings.
#[derive(Clone, Debug)]
pub struct BotOptions {
    /// Player name sent at login.
    pub name: String,
    /// Language of the client, such as `de_de`.
    pub locale: String,
    /// Address that the client says it connects to, by which a proxy chooses
    /// where to send it. `None` names the IP address of the connection.
    pub host: Option<String>,
    /// Handshake protocol. Override the pin to test a server's version rejection.
    pub protocol: i32,
    /// Report effects and absolute entity moves, including camera targets.
    /// Off for load tests, where crowds produce many of them.
    pub observe_effects: bool,
    /// Deadline for initial connection and for each subsequent reconfiguration.
    pub connect_timeout: Duration,
    /// Include terrain, light, clock, weather, border and motion packets.
    /// Read light levels with [`BotEvent::light_at`].
    /// Off for load tests so idle bots do not retain terrain.
    pub observe_chunks: bool,
    /// Include block changes in the event stream without the terrain packets.
    pub observe_blocks: bool,
    /// Report every sound packet as [`BotEvent::Heard`]. Off by default
    /// because worlds with mobs send many.
    pub observe_sounds: bool,
    /// One sequence of replies per resource pack push, in wire order across
    /// all phases and switches. Empty or exhausted scripts leave pushes
    /// unanswered. For a cached pack use `vec![vec![Status::Loaded]]`.
    pub pack_responses: Vec<Vec<packs::Status>>,
    /// Time between the first reply to a pack and the rest, which a Minecraft
    /// client spends on download and reload. Zero sends all replies at once.
    /// Keep [`BotOptions::connect_timeout`] above it: a move to a server with
    /// a required pack ends only after the last reply.
    pub pack_delay: Duration,
    /// Time between the first position in a world and the report that the
    /// world is loaded, which a Minecraft client spends on its loading screen.
    pub load_delay: Duration,
    /// Remember accepted packs as a Minecraft client does on disk and report
    /// each new one as [`BotEvent::PackDownload`]. Share one store between
    /// connections to see what a player who comes back downloads again.
    pub pack_store: Option<PackStore>,
    /// Treat play packets that fail to decode as unobserved instead of
    /// closing the connection. Load runs against other servers use this and
    /// watch [`Reception::undecoded`].
    pub lenient: bool,
    /// View radius in chunks that the client asks for. The server sends the
    /// smaller one of this and its own.
    pub view_distance: i8,
    /// Respawn as soon as the bot dies. Without it a dead bot stays on the
    /// death screen until [`Bot::respawn`].
    pub auto_respawn: bool,
    /// Ask servers for filtered text, as a client does whose Microsoft account
    /// has the profanity filter on. Off by default.
    pub text_filtering: bool,
    /// Chat visibility the client reports. The bot still prints what a server
    /// sends in spite of it.
    pub chat_mode: ChatMode,
}

impl Default for BotOptions {
    fn default() -> Self {
        Self {
            name: "AtollBot".into(),
            locale: "en_us".into(),
            host: None,
            protocol: PROTOCOL_VERSION,
            observe_effects: false,
            connect_timeout: Duration::from_secs(10),
            observe_chunks: false,
            observe_blocks: false,
            observe_sounds: false,
            pack_responses: Vec::new(),
            pack_delay: Duration::ZERO,
            load_delay: Duration::ZERO,
            pack_store: None,
            lenient: false,
            view_distance: 4,
            auto_respawn: true,
            text_filtering: false,
            chat_mode: ChatMode::Enabled,
        }
    }
}

impl BotOptions {
    /// Use the pinned protocol with a custom player name.
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }
}

/// A connection, action or observation failed.
#[derive(Debug, thiserror::Error)]
pub enum BotError {
    /// The embedded engine declined the in-memory transport.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// A frame could not be sent or decoded.
    #[error(transparent)]
    Wire(#[from] WireError),
    /// The server ended the session or rejected the login.
    #[error("disconnected: {0}")]
    Disconnected(String),
    /// The server requested encryption during offline login.
    #[error("this bot requires an offline server without encryption")]
    EncryptionRequired,
    /// The connection or event wait exceeded its deadline.
    #[error("bot timed out after {0:?}")]
    Timeout(Duration),
    /// The socket task stopped before an action could be written.
    #[error("bot connection closed")]
    Closed,
    /// A position correction invalidated an in-progress walk.
    #[error("server changed position during movement")]
    MovementInterrupted,
    /// The observer lagged behind the event buffer or the stream ended.
    #[error("bot event stream: {0}")]
    Events(#[from] broadcast::error::RecvError),
    /// The background socket task failed to join.
    #[error("bot task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

/// What one connection received in play so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reception {
    /// Play packets of any kind.
    pub packets: u64,
    /// Packets that a [`BotOptions::lenient`] bot could not decode.
    pub undecoded: u64,
    /// Undecoded packets that carried a position. The bot could not confirm it,
    /// so the server ignores its movement from then on.
    pub undecoded_positions: u64,
}

/// Client observations in wire order. Positions are absolute X, Y, Z in blocks.
#[derive(Clone, Debug, PartialEq)]
pub enum BotEvent {
    /// An opaque edge handoff was stored by the proxy.
    Handoff(atoll_wire::migration::Cookie),
    /// The listener requested a new, authenticated transfer connection.
    Transfer {
        /// Allowlisted host advertised on the wire.
        host: String,
        /// Allowlisted Java port.
        port: u16,
    },
    /// A resource pack was offered, before sending any scripted responses.
    PackPush {
        /// True in play, false during configuration.
        in_play: bool,
        /// Offer metadata as sent by the server.
        pack: std::sync::Arc<packs::Push>,
    },
    /// A resource pack was withdrawn.
    PackPop {
        /// True in play, false during configuration.
        in_play: bool,
        /// Absent when the server withdraws the whole stack.
        uuid: Option<Uuid>,
    },
    /// An accepted pack was not in the bot's [`PackStore`]. A Minecraft client
    /// downloads it at this point; the bot only remembers it.
    PackDownload {
        /// ID of the offer.
        uuid: Uuid,
        /// SHA-1 of the archive as sent by the server.
        hash: String,
    },
    /// A new play login and first position were confirmed on this connection.
    Reconfigured {
        /// World-local ID assigned by the destination.
        entity_id: i32,
    },
    /// A play keep-alive was received and answered.
    KeepAlive,
    /// Chat received from the server.
    Chat {
        /// Profile ID if provided. Unsigned, decorated chat can omit it.
        sender: Option<Uuid>,
        /// The message as plain text.
        text: String,
    },
    /// An NPC, a text display or a dialog screen.
    Figure(atoll_wire::figures::FigurePacket),
    /// A system message or overlay.
    SystemMessage(String),
    /// What the server offers to complete a line with.
    Completions(Vec<String>),
    /// The commands this player can type, as the tree of the packet.
    Commands(Vec<u8>),
    /// A boss bar appeared with this identifier.
    BossbarAdded(Uuid),
    /// A boss bar with this identifier was hidden or removed.
    BossbarRemoved(Uuid),
    /// The client finished receiving and acknowledged a batch of terrain.
    ChunkBatchFinished,
    /// A complete terrain and lighting packet, when requested in the bot options.
    Chunk {
        /// Chunk coordinates in the dimension.
        position: [i32; 2],
        /// Packet ID and payload, without framing or compression.
        packet: std::sync::Arc<[u8]>,
    },
    /// The client must discard this chunk and subsequent local changes to it.
    ChunkForgotten([i32; 2]),
    /// Offline profile names from the player list, when observing the world.
    /// A missing name removes this profile from the list.
    PlayerNames(Vec<(Uuid, Option<String>)>),
    /// Changed light layers, when chunk observation is enabled.
    LightUpdate {
        /// Chunk coordinates in the dimension.
        position: [i32; 2],
        /// Packet ID and payload, without framing or compression.
        packet: std::sync::Arc<[u8]>,
    },
    /// The server processed block actions up through this sequence number.
    BlockAck(i32),
    /// Block states as sent, when chunk or block observation is enabled.
    BlocksChanged {
        /// True for a section update, false for a single block update.
        section: bool,
        /// Absolute positions and protocol state IDs.
        states: Vec<([i32; 3], u16)>,
    },
    /// A positioned sound, when chunk observation is enabled.
    Sound {
        /// Inline sound identifier, or `#` and the registry index.
        name: String,
        /// Source position in blocks.
        position: [f64; 3],
    },
    /// The bot died and asked to respawn. The next position is its respawn.
    Died,
    /// Initial spawn or a server-initiated position correction.
    PositionSync {
        /// Position after applying relative coordinates.
        position: [f64; 3],
        /// Horizontal view angle in degrees.
        yaw: f32,
        /// Vertical view angle in degrees.
        pitch: f32,
    },
    /// Another player entered view.
    EntitySpawned {
        /// Entity ID within this world.
        entity_id: i32,
        /// Player profile ID.
        uuid: Uuid,
        /// Spawn coordinates.
        position: [f64; 3],
    },
    /// A tracked player moved.
    EntityMoved {
        /// Entity ID within this world.
        entity_id: i32,
        /// Player profile ID.
        uuid: Uuid,
        /// Position after applying the movement.
        position: [f64; 3],
    },
    /// An absolute movement target, including displays and other non-players,
    /// when effect observation is enabled.
    EntityPosition {
        /// Entity ID within this world.
        entity_id: i32,
        /// The endpoint the client should interpolate towards, in blocks.
        position: [f64; 3],
    },
    /// An inventory slot, window or item cooldown update.
    Item(atoll_wire::items::ItemPacket),
    /// Something this client sees or hears, when effect observation is enabled.
    Effect(atoll_wire::effects::Effect),
    /// An item display entered view, such as one bone of a rigged actor.
    DisplaySpawned {
        /// Entity ID within this world.
        entity_id: i32,
        /// Entity UUID.
        uuid: Uuid,
        /// Anchor coordinates.
        position: [f64; 3],
    },
    /// An entity other than a player or an item display entered view, such as
    /// a mob, a dropped item or a projectile.
    OtherSpawned {
        /// Entity ID within this world.
        entity_id: i32,
        /// Vanilla entity key without namespace, such as `slime`.
        kind: &'static str,
    },
    /// Item display fields changed.
    DisplayData {
        /// Entity ID within this world.
        entity_id: i32,
        /// Fields present in the update.
        data: atoll_wire::DisplayData,
    },
    /// A clickable box of an actor entered view, changed its size or moved.
    Interaction(InteractionChange),
    /// The server released these entity IDs.
    EntitiesRemoved(Vec<i32>),
    /// The server changed this client's game mode (0 survival, 1 creative,
    /// 2 adventure, 3 spectator).
    GameMode(u8),
    /// Overworld clock in ticks, when observing chunks.
    DayTime(i64),
    /// Target world border diameter in blocks, when observing chunks.
    BorderDiameter(f64),
    /// Weather intensity in the range from zero to one, when observing chunks.
    Weather {
        /// Thunder intensity if true, otherwise rain.
        thunder: bool,
        /// Strength at the time of this packet.
        level: f32,
    },
    /// Server-assigned motion when observing chunks.
    Motion {
        /// Entity receiving the motion.
        entity_id: i32,
        /// Blocks per tick.
        velocity: [f64; 3],
    },
    /// The server attached the camera to this entity ID. The bot's own ID
    /// means its own view.
    Camera(i32),
    /// Who rides an entity from now on, by entity ID.
    Passengers {
        /// What they ride or sit on.
        vehicle: i32,
        /// Everybody on it. Empty once the last one has left.
        riders: Vec<i32>,
    },
    /// An action bar, title, boss bar or sidebar packet as a stock client gets it.
    Hud(atoll_wire::hud::HudPacket),
    /// A sound started or stopped, with [`BotOptions::observe_sounds`].
    Heard(atoll_wire::sounds::SoundPacket),
    /// The bot entered a world, its health changed, or the server opened the
    /// death screen or showed text above its hotbar. That text follows as a
    /// system message too. Health of zero or less means the bot died.
    Player(atoll_wire::player::PlayerPacket),
    /// An inventory window opened, changed or closed.
    Window(atoll_wire::menus::WindowPacket),
    /// The server disconnected the bot or the transport failed.
    Disconnect {
        /// Server-supplied plain text or a transport diagnostic.
        reason: String,
    },
}

/// A connected player with a background task servicing the Java connection.
#[must_use = "dropping the bot closes its connection"]
pub struct Bot {
    uuid: Uuid,
    compression: Option<usize>,
    entity_id: watch::Receiver<i32>,
    position: watch::Receiver<[f64; 3]>,
    first_batch: watch::Receiver<Option<std::time::Instant>>,
    /// The sneak key of the last [`Bot::input`].
    sneaking: AtomicBool,
    actions: mpsc::Sender<Action>,
    events: broadcast::Receiver<BotEvent>,
    received: std::sync::Arc<session::Received>,
    task: JoinHandle<Result<(), BotError>>,
}

impl Bot {
    /// Connect to an offline Java listener and enter play.
    pub async fn connect(addr: SocketAddr, options: BotOptions) -> Result<Self, BotError> {
        Self::connect_inner(addr, options, None::<fn(&str)>, None).await
    }

    /// Log in over a bounded duplex stream on an embedded offline engine.
    pub async fn connect_embedded(
        engine: &RunningEngine,
        options: BotOptions,
    ) -> Result<Self, BotError> {
        Self::connect_inner(
            engine.local_addr(),
            options,
            None::<fn(&str)>,
            Some(engine.connect_java()?),
        )
        .await
    }

    /// Require the pinned encrypted login and enter play. The callback registers
    /// the session digest with an in-process verifier before the client sends
    /// its key response. This simulates the client's session join without credentials.
    pub async fn connect_encrypted(
        addr: SocketAddr,
        options: BotOptions,
        join: impl FnOnce(&str),
    ) -> Result<Self, BotError> {
        Self::connect_inner(addr, options, Some(join), None).await
    }

    /// Authenticate on a new socket with Transfer intent. Present only the
    /// reserved cookie when requested, or explicitly report its absence.
    pub async fn connect_transferred(
        addr: SocketAddr,
        options: BotOptions,
        host: &str,
        cookie: Option<atoll_wire::migration::Cookie>,
        join: impl FnOnce(&str),
    ) -> Result<Self, BotError> {
        let limit = options.connect_timeout;
        let transfer = session::Transfer { host, cookie };
        timeout(
            limit,
            session::connect(addr, options, Some(join), None, Some(transfer)),
        )
        .await
        .map_err(|_| BotError::Timeout(limit))?
    }

    async fn connect_inner(
        addr: SocketAddr,
        options: BotOptions,
        join: Option<impl FnOnce(&str)>,
        embedded: Option<tokio::io::DuplexStream>,
    ) -> Result<Self, BotError> {
        let limit = options.connect_timeout;
        timeout(limit, session::connect(addr, options, join, embedded, None))
            .await
            .map_err(|_| BotError::Timeout(limit))?
    }

    /// Negotiated compression threshold in bytes, or `None` if disabled.
    pub fn compression_threshold(&self) -> Option<usize> {
        self.compression
    }

    /// The server-assigned profile ID.
    pub fn uuid(&self) -> Uuid {
        self.uuid
    }

    /// World-local ID from the last fully joined backend or limbo.
    pub fn entity_id(&self) -> i32 {
        *self.entity_id.borrow()
    }

    /// Most recent local move or server correction. Use the engine for authoritative checks.
    pub fn position(&self) -> [f64; 3] {
        *self.position.borrow()
    }

    /// Packet and teleport counts, including those of the login and every switch.
    pub fn reception(&self) -> Reception {
        self.received.read()
    }

    /// Packets that a [`BotOptions::lenient`] bot could not decode since the last
    /// call, by their name in the packet table.
    pub fn take_undecoded(&self) -> std::collections::BTreeMap<&'static str, u64> {
        self.received.take_undecoded()
    }

    /// Read the buffered event stream directly. A slow reader receives a lag error.
    pub fn events(&mut self) -> &mut broadcast::Receiver<BotEvent> {
        &mut self.events
    }

    /// Socket task timestamp of the first batch, even when it preceded the login teleport.
    pub async fn first_batch_at(
        &mut self,
        limit: Duration,
    ) -> Result<std::time::Instant, BotError> {
        timeout(limit, async {
            let observed = self
                .first_batch
                .wait_for(Option::is_some)
                .await
                .map_err(|_| BotError::Closed)?;
            observed.ok_or(BotError::Closed)
        })
        .await
        .map_err(|_| BotError::Timeout(limit))?
    }

    /// Consume events through the first match, using a single deadline for the whole wait.
    /// An unmatched disconnect returns its reason immediately.
    pub async fn wait_for(
        &mut self,
        mut predicate: impl FnMut(&BotEvent) -> bool,
        limit: Duration,
    ) -> Result<BotEvent, BotError> {
        timeout(limit, async {
            loop {
                let event = self.events.recv().await?;
                if predicate(&event) {
                    return Ok(event);
                }
                if let BotEvent::Disconnect { reason } = event {
                    return Err(BotError::Disconnected(reason));
                }
            }
        })
        .await
        .map_err(|_| BotError::Timeout(limit))?
    }

    async fn send(&self, packet: Vec<u8>, change: Change) -> Result<(), BotError> {
        let (sent, written) = oneshot::channel();
        self.actions
            .send(Action {
                packet,
                change,
                sent,
            })
            .await
            .map_err(|_| BotError::Closed)?;
        written.await.map_err(|_| BotError::Closed)?
    }

    /// Send an unsigned chat message.
    pub async fn chat(&self, text: &str) -> Result<(), BotError> {
        self.send(serverbound::chat(text)?, Change::None).await
    }

    /// Exercise the signed packet layout with synthetic bytes on an offline
    /// listener. This does not authenticate a chat session or a message.
    pub async fn chat_fixture(&self, text: &str, signature: &[u8; 256]) -> Result<(), BotError> {
        let packet = serverbound::chat_fixture(text, Some(signature))?;
        self.send(packet, Change::None).await
    }

    /// Send an unsigned command, with or without its initial slash.
    pub async fn command(&self, text: &str) -> Result<(), BotError> {
        self.send(serverbound::command(text)?, Change::None).await
    }

    /// Ask the server to complete a line in the chat field, with its slash.
    pub async fn complete(&self, line: &str) -> Result<(), BotError> {
        self.send(serverbound::completion(0, line)?, Change::None)
            .await
    }

    /// Change the chat visibility, as in the client's options screen. The
    /// text filtering setting stays as it is.
    pub async fn set_chat_mode(&self, mode: ChatMode) -> Result<(), BotError> {
        // The socket task knows the other settings and builds the packet.
        self.send(Vec::new(), Change::ChatMode(mode)).await
    }

    /// Send a play-phase resource pack response. The UUID can be stale or
    /// unknown to test correlation, or from an earlier configuration offer.
    pub async fn respond_pack(&self, uuid: Uuid, status: packs::Status) -> Result<(), BotError> {
        self.send(packs::response(uuid, status, true)?, Change::None)
            .await
    }

    /// Turn to the given yaw and pitch in degrees.
    pub async fn look(&mut self, yaw: f32, pitch: f32) -> Result<(), BotError> {
        self.send(
            serverbound::look(yaw, pitch, true)?,
            Change::Look(yaw, pitch),
        )
        .await
    }

    /// Send one client tick of movement: absolute position, view and ground state.
    /// A server correction since the last step returns [`BotError::MovementInterrupted`].
    pub async fn step(
        &mut self,
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> Result<(), BotError> {
        self.step_from(self.position(), position, yaw, pitch, on_ground)
            .await
    }

    /// Send a planned step only if the socket task still has the position
    /// the planner used. A teleport during planning returns
    /// [`BotError::MovementInterrupted`] without sending stale movement.
    pub async fn step_from(
        &self,
        from: [f64; 3],
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> Result<(), BotError> {
        self.send(
            serverbound::move_look(position, yaw, pitch, on_ground)?,
            Change::Step {
                from,
                to: position,
                yaw,
                pitch,
            },
        )
        .await
    }

    /// Report held movement keys, see [`atoll_wire::serverbound::input`]. Later
    /// uses of entities carry the sneak key.
    pub async fn input(&self, flags: i8) -> Result<(), BotError> {
        self.send(serverbound::input(flags)?, Change::None).await?;
        self.sneaking
            .store(flags & serverbound::SNEAK != 0, Ordering::Relaxed);
        Ok(())
    }

    /// Whether the bot holds the sneak key.
    pub fn sneaking(&self) -> bool {
        self.sneaking.load(Ordering::Relaxed)
    }

    /// Start or stop sprinting.
    pub async fn sprint(&self, start: bool) -> Result<(), BotError> {
        self.send(serverbound::sprint(self.entity_id(), start)?, Change::None)
            .await
    }

    /// Swing the main hand without an entity target.
    pub async fn swing(&self) -> Result<(), BotError> {
        self.send(serverbound::swing()?, Change::None).await
    }

    /// Swing the main hand and attack an entity in the current world.
    pub async fn attack(&self, entity_id: i32) -> Result<(), BotError> {
        self.swing().await?;
        self.send(serverbound::attack(entity_id)?, Change::None)
            .await
    }

    /// Leave the death screen, see [`BotOptions::auto_respawn`].
    pub async fn respawn(&self) -> Result<(), BotError> {
        self.send(serverbound::respawn()?, Change::Respawn).await
    }

    /// Press a button of a dialog screen, by its custom click ID.
    pub async fn answer_dialog(&self, id: &str) -> Result<(), BotError> {
        self.send(atoll_wire::figures::answer(id)?, Change::None)
            .await
    }

    /// Close an open window, as the client does on Escape.
    pub async fn close_window(&self, window: i32) -> Result<(), BotError> {
        self.send(atoll_wire::menus::close(window)?, Change::None)
            .await
    }

    /// Press a button of an open window, see [`atoll_wire::menus::press`].
    pub async fn press_button(&self, window: i32, button: i32) -> Result<(), BotError> {
        self.send(atoll_wire::menus::press(window, button)?, Change::None)
            .await
    }

    /// Click a slot of an open window against a state ID, see
    /// [`atoll_wire::menus::click`].
    pub async fn click_window(
        &self,
        window: i32,
        state: i32,
        slot: i16,
        button: i8,
        mode: atoll_wire::menus::ClickMode,
    ) -> Result<(), BotError> {
        let packet = atoll_wire::menus::click(window, state, slot, button, mode)?;
        self.send(packet, Change::None).await
    }

    /// End the client tick, as real clients do every 50 ms.
    pub async fn tick_end(&self) -> Result<(), BotError> {
        self.send(serverbound::client_tick_end()?, Change::None)
            .await
    }

    /// Walk a straight line in steps of at most a quarter block per 50 ms tick.
    /// This sends ground movement and does not pathfind around obstacles.
    /// A server correction that changes the path interrupts the walk.
    pub async fn move_to(&mut self, x: f64, y: f64, z: f64) -> Result<(), BotError> {
        let start = self.position();
        let target = [x, y, z];
        let steps = test_player::walk_steps(start, target)
            .ok_or(WireError::Invalid("movement target out of bounds"))?;
        let mut previous = start;
        for position in steps {
            sleep(Duration::from_millis(50)).await;
            self.send(
                serverbound::move_player(position, true)?,
                Change::Move {
                    from: previous,
                    to: position,
                },
            )
            .await?;
            previous = position;
        }
        Ok(())
    }

    /// Finish queued writes, close the TCP connection and join the socket task.
    pub async fn disconnect(self) -> Result<(), BotError> {
        drop(self.actions);
        self.task.await?
    }
}

/// Run a test against the same embedded engine as `atoll-server` in a fresh
/// offline void world on an ephemeral IPv4 loopback port.
///
/// Each scenario has an independent directory and can run in parallel. Shutdown
/// finishes before the directory is removed, including on a returned error.
pub async fn run_scenario<T, E: From<EngineError>>(
    test: impl AsyncFnOnce(&RunningEngine) -> Result<T, E>,
) -> Result<T, E> {
    let dir = tempfile::tempdir().map_err(EngineError::Io)?;
    let server = Engine::start(EngineConfig {
        data_dir: dir.path().to_owned(),
        bind_address: Ipv4Addr::LOCALHOST.into(),
        port: 0,
        online_mode: false,
        april_fools: false,
        world: WorldKind::Void,
        view_distance: 3,
        simulation_distance: 2,
        ..EngineConfig::default()
    })
    .await?;
    let result = test(&server).await;
    server.shutdown().await?;
    dir.close().map_err(EngineError::Io)?;
    result
}
