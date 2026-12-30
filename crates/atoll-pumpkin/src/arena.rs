//! Several disposable matches in one arena process.
//!
//! Each match is a separate Pumpkin world on an immutable published snapshot.
//! Terrain, entities and POIs are read from the snapshot on demand. Every change
//! stays in that world's memory and is never written. With map lighting, the
//! whole map stays loaded so light can cross its borders. Otherwise unchanged
//! chunks unload and changed chunks return on the next load. The match pins its
//! spawn area so players spawn without waiting for terrain. A reset opens a
//! fresh world from the same snapshot and discards the old one with its changed
//! chunks, entities, scheduled ticks, scoreboard and players. Unplaced players
//! wait in the primary world, which is isolated as well.
//!
//! A match plays by the same rules on every profile that hosts one: its players
//! arrive in Survival, and its world changes only through players and the game.

mod motion;
mod players;
pub(crate) mod presentation;
mod round_blocks;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File},
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

use pumpkin_core::{
    entity::player::Player,
    plugin::{BoxFuture, EventPriority, EventRwHandler, player::player_login::PlayerLoginEvent},
    server::{MatchTerrain, Server},
    world::World,
};
use pumpkin_data::{Block, BlockStateId, entity::EntityType};
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
    text::TextComponent,
};
use pumpkin_world::{chunk_system::ChunkPos, tick::TickPriority, world::BlockFlags};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{CommandError, EngineError, RunningEngine, storage};

/// Match slots for the arena profile, also accepted as `[server.arena]`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ArenaConfig {
    /// Concurrent matches. Free slots are advertised to the control plane.
    pub matches: NonZeroU16,
    /// Chunk radius around each match spawn that stays loaded while the match
    /// exists, so a reset match is ready to play at once. Changes outside it
    /// stay in memory when their chunk unloads.
    pub pinned_radius: u8,
}

impl Default for ArenaConfig {
    fn default() -> Self {
        Self {
            matches: NonZeroU16::new(4).unwrap_or(NonZeroU16::MIN),
            pinned_radius: 2,
        }
    }
}

/// Upper bound on slots. Each match adds a line to the runtime report frame.
pub const MAX_MATCHES: u16 = 32;

impl ArenaConfig {
    pub(crate) fn validate(&self) -> Result<(), EngineError> {
        if self.matches.get() > MAX_MATCHES {
            return Err(EngineError::InvalidConfig(
                "arena.matches must be between 1 and 32",
            ));
        }
        if self.pinned_radius > 8 {
            return Err(EngineError::InvalidConfig(
                "arena.pinned_radius must be between 0 and 8",
            ));
        }
        Ok(())
    }
}

/// Process-local match number, unique for the lifetime of one arena instance.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[serde(transparent)]
pub struct MatchId(pub u32);

impl std::fmt::Display for MatchId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Published map revision a match is created from.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct MatchTemplate {
    /// Published map name.
    pub map: String,
    /// Permanent identity that all revisions of a published map share. Sounds
    /// placed on a map use it, or the name when there is none.
    #[serde(default)]
    pub map_id: Option<String>,
    /// Immutable revision of that map.
    pub revision: u64,
    /// Complete native snapshot exported for that revision. Its bytes are never
    /// changed. Without one, the match starts on initialized air.
    pub snapshot: Option<PathBuf>,
}

/// Lifecycle of one match slot. A closed match is removed from the list.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum MatchState {
    /// The base state is loaded and players can be placed.
    Ready,
    /// The host started the round.
    Running,
    /// A fresh world is being prepared. Placed players join it once ready.
    Resetting,
}

impl MatchState {
    /// Lowercase name used in reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Resetting => "resetting",
        }
    }
}

/// Observed state of one match. Contains no player identities.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MatchInfo {
    /// Process-local number.
    pub id: MatchId,
    /// Template the match was created from.
    pub map: String,
    /// Template revision.
    pub revision: u64,
    /// Current lifecycle state.
    pub state: MatchState,
    /// Completed resets since creation.
    pub resets: u64,
    /// Players currently in the match world.
    pub players: usize,
    /// Players placed in this match, online or not.
    pub placed: usize,
    /// Loaded entities other than players, including those from the snapshot.
    pub entities: usize,
    /// Changed chunks kept in memory after they unloaded. Each holds a decoded
    /// chunk until the match resets or closes.
    pub kept_chunks: usize,
}

/// Free and used slots of an arena instance.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct MatchSlots {
    /// Configured concurrent matches.
    pub capacity: u16,
    /// Matches that currently exist.
    pub used: u16,
}

impl MatchSlots {
    /// Slots that can still take a new match.
    pub fn free(self) -> u16 {
        self.capacity.saturating_sub(self.used)
    }
}

/// A match operation failed. The other matches are unaffected.
#[derive(Debug, thiserror::Error)]
pub enum ArenaError {
    /// The instance runs another profile.
    #[error("this instance does not host matches")]
    NotArena,
    /// Every configured slot holds a match.
    #[error("all match slots are in use")]
    Full,
    /// No match with this number exists.
    #[error("unknown match")]
    UnknownMatch,
    /// Another reset of this match is still in progress.
    #[error("match is resetting")]
    Busy,
    /// The assigned game could not start a round.
    #[error("the match game could not start a round")]
    StartRefused,
    /// A signed admission owns this player's placement until the socket closes.
    #[error("player has a managed placement")]
    Managed,
    /// The snapshot is not a complete native map.
    #[error("invalid match template: {0}")]
    Template(&'static str),
    /// The engine could not open, change or close the match world.
    #[error("match world failed: {0}")]
    World(String),
    /// The base area did not load in time.
    #[error("match did not become ready within {0:?}")]
    NotReady(Duration),
    /// The engine stopped or rejected the request.
    #[error(transparent)]
    Engine(#[from] EngineError),
}

impl From<CommandError> for ArenaError {
    fn from(error: CommandError) -> Self {
        Self::Engine(error.into())
    }
}

const READY_TIMEOUT: Duration = Duration::from_secs(10);

struct Entry {
    // The index owns the only strong reference. Samples never pin a generation.
    lifetime: Arc<()>,
    players: Arc<players::GamePlayers>,
    presentation: Arc<presentation::GamePresentation>,
    template: MatchTemplate,
    world: Arc<World>,
    root: PathBuf,
    state: MatchState,
    resets: u64,
    generation: u32,
    _lease: Option<File>,
}

/// A cancelled open leaves the current round playable. A later reset
/// owns a different generation even if this caller is still retiring a world.
struct ResetRollback<'a>(&'a Arena, MatchId, u32, MatchState);

impl Drop for ResetRollback<'_> {
    fn drop(&mut self) {
        let Self(arena, id, generation, previous) = *self;
        if let Some(entry) = lock(&arena.matches).get_mut(&id)
            && entry.generation == generation
            && entry.state == MatchState::Resetting
        {
            entry.state = previous;
        }
    }
}

/// Private recipients must be checked on the actual Arc used for delivery.
/// Public cues deliberately include newly arrived players.
pub(crate) struct Audience<'a> {
    world: &'a World,
    sessions: Option<&'a BTreeMap<Uuid, i32>>,
    delivery: Option<&'a std::sync::Weak<()>>,
}

impl<'a> From<&'a Arc<World>> for Audience<'a> {
    fn from(world: &'a Arc<World>) -> Self {
        Self {
            world,
            sessions: None,
            delivery: None,
        }
    }
}

impl std::ops::Deref for Audience<'_> {
    type Target = World;
    fn deref(&self) -> &World {
        self.world
    }
}

impl Audience<'_> {
    fn public(&self) -> Vec<Arc<Player>> {
        self.world
            .players
            .load()
            .iter()
            .filter(|player| {
                !player.is_observing()
                    && player.world().uuid == self.world.uuid
                    && crate::scenes::connected(player)
            })
            .cloned()
            .collect()
    }

    fn member(&self, id: Uuid) -> Option<Arc<Player>> {
        self.world.get_player_by_uuid(id).filter(|p| {
            !p.is_observing()
                && p.world().uuid == self.world.uuid
                && crate::scenes::connected(p)
                && self
                    .sessions
                    .is_none_or(|sessions| sessions.get(&id) == Some(&p.entity_id()))
        })
    }
}

/// One world incarnation, borrowed during a tick. The arena index is never
/// locked while a cue is sent or a release service is consulted.
#[derive(Clone)]
pub struct MatchActions<'tick> {
    pub(crate) generation: u64,
    pub(crate) lifetime: std::sync::Weak<()>,
    pub(crate) sessions: Option<Arc<BTreeMap<Uuid, i32>>>,
    pub(crate) delivery: Option<std::sync::Weak<()>>,
    players: Arc<players::GamePlayers>,
    pub(crate) world: Arc<World>,
    presentation: Arc<presentation::GamePresentation>,
    boundary: std::marker::PhantomData<&'tick ()>,
}

impl MatchActions<'_> {
    pub(crate) fn begin_tick(&self, tick: u64) {
        self.presentation.rules.blocks.retry(&self.world);
        self.presentation.begin_tick(tick);
    }

    /// Identity of this world. A successful reset always changes it.
    pub fn world(&self) -> Uuid {
        self.world.uuid
    }

    pub(crate) fn items(&self) -> Option<Arc<crate::items::Installed>> {
        self.presentation.items()
    }

    /// Reject a command captured on another connection, including a fast reconnect.
    pub fn current(&self, player: Uuid, entity: i32) -> bool {
        self.world.get_player_by_uuid(player).is_some_and(|p| {
            !p.is_observing() && p.entity_id() == entity && p.world().uuid == self.world.uuid
        })
    }

    /// The slots and audiences that actually survived the previous delivery.
    pub fn props(&self) -> BTreeMap<u8, Option<Uuid>> {
        self.presentation.props()
    }

    fn audience(&self) -> Audience<'_> {
        Audience {
            world: &self.world,
            sessions: self.sessions.as_deref(),
            delivery: self.delivery.as_ref(),
        }
    }

    /// Whether this world and the batch's guest round are both still live.
    pub fn live(&self) -> bool {
        self.lifetime.strong_count() != 0
            && self
                .delivery
                .as_ref()
                .is_none_or(|lease| lease.strong_count() != 0)
    }

    pub(crate) fn message(&self, id: Uuid, text: &str) -> bool {
        let Some(player) = self.audience().member(id) else {
            return false;
        };
        if !self.presentation.reserve(1) {
            return false;
        }
        player.send_system_message(&TextComponent::text(text.to_owned()));
        true
    }

    /// Send a single public message, returning None when it would exhaust
    /// this boundary's delivery budget.
    pub fn broadcast(&self, text: String) -> Option<usize> {
        let text = TextComponent::text(text);
        let recipients = self.audience().public();
        if !self.presentation.reserve(recipients.len()) {
            return None;
        }
        let mut sent = 0;
        for player in recipients {
            if crate::scenes::connected(&player) {
                player.send_system_message(&text);
                sent += 1;
            }
        }
        Some(sent)
    }

    /// Reserve one change to an entry of the release for this audience.
    pub fn reserve_figure(&self) -> bool {
        self.presentation.figure(self.audience().public().len())
    }

    /// Is this recipient still on the sampled connection?
    pub fn recipient(&self, player: Uuid) -> bool {
        self.audience().member(player).is_some()
    }

    /// Send a scoped cue or change the match environment.
    pub fn present(&self, cue: atoll_types::play::Presentation) -> bool {
        if let atoll_types::play::Presentation::Restrict(limits) = &cue
            && self.delivery.is_some()
            && self.live()
        {
            self.presentation
                .rules
                .blocks
                .protect(&self.world, limits.no_placing && limits.no_breaking);
        }
        self.presentation.apply(self.audience(), cue)
    }

    /// Advance once at the game boundary. Only deliver observations captured
    /// for the same (round, build generation). None disables capture.
    pub fn tick(&self, owner: Option<(u32, u32)>) -> Vec<atoll_types::play::MatchInput> {
        let inputs = self.players.tick(&self.world, owner);
        self.presentation.tick(&self.world);
        inputs
    }

    /// Drain inputs with the connection identities recorded by their hooks.
    pub fn capture(
        &self,
        owner: Option<(u32, u32)>,
    ) -> (Vec<atoll_types::play::MatchInput>, BTreeMap<Uuid, i32>) {
        let captured = self.players.capture(&self.world, owner, true);
        // Pair late viewers after pending equipment and moves have been charged.
        self.presentation.tick(&self.world);
        captured
    }

    /// Advance the same clocks without draining another batch. Observations
    /// stay with the same round and build until the guest catches up.
    pub fn tick_deferred(&self, owner: Option<(u32, u32)>) {
        self.players.poll(&self.world, owner, false);
        self.presentation.tick(&self.world);
    }

    /// Connections actually seated as watchers by this game.
    pub fn watchers(&self) -> BTreeSet<(Uuid, i32)> {
        self.players.watchers()
    }

    /// Connections still immobilised by an intercepted death. A real death
    /// uses the client's respawn handshake and is never in this sample.
    pub fn pending_downs(&self) -> BTreeMap<Uuid, i32> {
        self.players.pending_downs()
    }

    /// Position a participant, including one still completing a real respawn.
    pub fn teleport(&self, player: Uuid, at: [f64; 3]) -> bool {
        self.players.teleport(self.audience(), player, at)
    }

    pub(crate) fn equip(
        &self,
        player: Uuid,
        kit: Vec<(usize, pumpkin_data::item_stack::ItemStack)>,
    ) -> bool {
        self.players.equip(self.audience(), player, kit)
    }

    /// Apply a player change or update the damage table synchronously.
    pub fn player(&self, action: atoll_types::play::PlayerAction) -> bool {
        self.players.apply(self.audience(), action)
    }

    /// Return controls and the environment immediately. Timed displays finish
    /// on the presentation clock, which keeps advancing between rounds.
    pub fn end_round(&self) {
        self.players.clear(&self.world, None);
        self.presentation.end_round(&self.world);
        self.presentation.rules.blocks.restore(&self.world);
    }

    /// Release everything the game owns, including any closing cues.
    pub fn clear(&self, player: Option<Uuid>) {
        self.players.clear(&self.world, player);
        self.presentation.clear(&self.world, player);
        if player.is_none() {
            self.presentation.rules.blocks.restore(&self.world);
        }
    }

    /// A departing player can still be in the world during a configuration
    /// switch. Removal from the world already releases the original socket.
    pub fn clear_departed(&self, id: Uuid, entity: i32) {
        if let Some(viewer) = self.world.get_player_by_uuid(id)
            && viewer.entity_id() == entity
        {
            self.players.clear_connection(&self.world, &viewer);
            self.presentation.departed(&viewer);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Destination {
    slot: MatchId,
    // Local placement follows resets. A managed socket names one incarnation.
    resets: Option<u64>,
}

pub(crate) struct Arena {
    pub(crate) presentation: presentation::Services,
    config: ArenaConfig,
    root: PathBuf,
    staging: Option<Uuid>,
    next: Mutex<u32>,
    matches: Mutex<BTreeMap<MatchId, Entry>>,
    placements: Mutex<HashMap<Uuid, Destination>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Held through the complete managed connection. A stale socket cannot
/// remove a placement on another match, or join staging after a reset.
pub(crate) struct Placement {
    owner: Arc<Arena>,
    player: Uuid,
    destination: Destination,
    world: Uuid,
}

impl Placement {
    pub(crate) fn current(&self) -> bool {
        lock(&self.owner.matches)
            .get(&self.destination.slot)
            .is_some_and(|entry| {
                entry.world.uuid == self.world
                    && Some(entry.resets) == self.destination.resets
                    && entry.state != MatchState::Resetting
                    && entry.world.get_online_player_by_uuid(self.player).is_some()
                    && lock(&self.owner.placements).get(&self.player) == Some(&self.destination)
            })
    }
}

impl Drop for Placement {
    fn drop(&mut self) {
        let mut entries = lock(&self.owner.placements);
        if entries.get(&self.player) == Some(&self.destination) {
            entries.remove(&self.player);
        }
    }
}

impl Arena {
    fn game_state(
        &self,
        world: &World,
    ) -> (
        Arc<players::GamePlayers>,
        Arc<presentation::GamePresentation>,
    ) {
        let presentation = Arc::new(presentation::GamePresentation::new(&self.presentation));
        let players = Arc::new(players::GamePlayers::default());
        players.install(world, Arc::clone(&presentation));
        (players, presentation)
    }

    pub(crate) fn game_actions(&self, id: MatchId) -> Option<MatchActions<'_>> {
        let matches = lock(&self.matches);
        Some(Self::actions(matches.get(&id)?))
    }

    fn actions<'tick>(entry: &Entry) -> MatchActions<'tick> {
        MatchActions {
            generation: entry.resets,
            lifetime: Arc::downgrade(&entry.lifetime),
            sessions: None,
            delivery: None,
            players: Arc::clone(&entry.players),
            world: Arc::clone(&entry.world),
            presentation: Arc::clone(&entry.presentation),
            boundary: std::marker::PhantomData,
        }
    }

    pub(crate) fn place_managed(
        self: &Arc<Self>,
        player: Uuid,
        slot: MatchId,
        resets: u64,
    ) -> Option<Placement> {
        let matches = lock(&self.matches);
        let entry = matches.get(&slot)?;
        if entry.state == MatchState::Resetting || entry.resets != resets {
            return None;
        }
        let mut placements = lock(&self.placements);
        if placements.contains_key(&player) {
            return None;
        }
        let destination = Destination {
            slot,
            resets: Some(resets),
        };
        placements.insert(player, destination);
        Some(Placement {
            owner: self.clone(),
            player,
            destination,
            world: entry.world.uuid,
        })
    }
}

/// Mode of every match participant, whatever the hosting profile's default is.
pub(crate) const PARTICIPANT_MODE: GameMode = GameMode::Survival;

/// Gives placed players the participant mode once per login. Later changes, such
/// as an operator's `/gamemode`, stay until the player connects again.
struct EntryMode(Weak<Arena>);

impl EventRwHandler<PlayerLoginEvent> for EntryMode {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerLoginEvent,
    ) -> BoxFuture<'a, ()> {
        let player = &event.player;
        let placed = self
            .0
            .upgrade()
            .is_some_and(|arena| lock(&arena.placements).contains_key(&player.gameprofile.id));
        // A staff observer stays hidden. A spectator seat changes on arrival.
        if placed && !player.is_observing() {
            enter_as_participant(player);
        }
        Box::pin(std::future::ready(()))
    }
}

/// The client has not received its play login yet, which carries the mode. So
/// this sets the state without the packets of a mode change.
fn enter_as_participant(player: &Player) {
    player.gamemode.store(PARTICIPANT_MODE);
    lock(&player.abilities).set_for_gamemode(PARTICIPANT_MODE);
    let entity = &player.living_entity.entity;
    entity.invulnerable.store(false, Relaxed);
    entity.no_physics.store(false, Relaxed);
}

impl Arena {
    /// Install match placement before the listener accepts players.
    pub(crate) fn install(server: &Server, config: ArenaConfig, root: PathBuf) -> Arc<Self> {
        let arena = Arc::new(Self {
            presentation: presentation::Services::default(),
            config,
            root,
            staging: server.worlds.load().first().map(|world| world.uuid),
            next: Mutex::new(0),
            matches: Mutex::default(),
            placements: Mutex::default(),
        });
        let weak: Weak<Self> = Arc::downgrade(&arena);
        arena.presentation.listen_for_preferences(server);
        motion::listen(server, &arena);
        server.isolate_worlds(Box::new(move |player| {
            let arena = weak.upgrade()?;
            let Some(destination) = lock(&arena.placements).get(&player).copied() else {
                return arena.staging;
            };
            // A placed player waits for a reset instead of entering staging.
            lock(&arena.matches)
                .get(&destination.slot)
                .filter(|entry| {
                    entry.state != MatchState::Resetting
                        && destination.resets.is_none_or(|r| r == entry.resets)
                })
                .map(|entry| entry.world.uuid)
        }));
        server.plugin_manager.register_blocking(
            Arc::new(EntryMode(Arc::downgrade(&arena))),
            EventPriority::Highest,
            None,
        );
        arena
    }

    pub(crate) fn world(&self, id: MatchId) -> Result<Arc<World>, ArenaError> {
        self.world_generation(id).map(|(_, world)| world)
    }

    pub(crate) fn world_generation(&self, id: MatchId) -> Result<(u64, Arc<World>), ArenaError> {
        lock(&self.matches)
            .get(&id)
            .map(|entry| (entry.resets, Arc::clone(&entry.world)))
            .ok_or(ArenaError::UnknownMatch)
    }

    pub(crate) fn match_of(&self, world: Uuid) -> Option<MatchId> {
        lock(&self.matches)
            .iter()
            .find_map(|(&id, entry)| (entry.world.uuid == world).then_some(id))
    }

    pub(crate) fn match_round(&self, world: Uuid) -> Option<(MatchId, u64)> {
        lock(&self.matches)
            .iter()
            .find(|(_, entry)| entry.world.uuid == world && entry.state != MatchState::Resetting)
            .map(|(id, entry)| (*id, entry.resets))
    }

    /// Map name of the match that runs in this world.
    pub(crate) fn map_of(&self, world: Uuid) -> Option<String> {
        lock(&self.matches)
            .values()
            .find(|entry| entry.world.uuid == world)
            .map(|entry| {
                let template = &entry.template;
                template.map_id.as_ref().unwrap_or(&template.map).clone()
            })
    }

    fn info(&self, id: MatchId, entry: &Entry) -> MatchInfo {
        let placed = lock(&self.placements)
            .values()
            .filter(|placed| placed.slot == id && placed.resets.is_none_or(|r| r == entry.resets))
            .count();
        MatchInfo {
            id,
            map: entry.template.map.clone(),
            revision: entry.template.revision,
            state: entry.state,
            resets: entry.resets,
            players: entry.world.players.load().len(),
            placed,
            entities: entry.world.entities.load().len(),
            kept_chunks: entry.world.level.kept_chunk_count(),
        }
    }
}

/// Check the snapshot like a lobby source and hold a shared lock that
/// excludes a writer for as long as a match uses it.
fn lease(template: &MatchTemplate) -> Result<Option<File>, ArenaError> {
    let map = &template.map;
    if map.is_empty()
        || map.len() > 64
        || !map
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
    {
        return Err(ArenaError::Template(
            "map names use 1 to 64 lowercase letters, digits, '.', '_' or '-'",
        ));
    }
    let Some(source) = &template.snapshot else {
        return Ok(None);
    };
    let source = fs::canonicalize(source).map_err(EngineError::from)?;
    #[cfg(unix)]
    let lease = Some(crate::instance::lock_world(&source, true)?);
    #[cfg(not(unix))]
    let lease = None;
    storage::validate_tree(&source, true).map_err(EngineError::from)?;
    if !source.join("level.dat").is_file()
        || source
            .join(".atoll-base")
            .try_exists()
            .map_err(EngineError::from)?
    {
        return Err(ArenaError::Template(
            "a match requires a complete native map snapshot",
        ));
    }
    storage::check_format(&source)?;
    Ok(lease)
}

fn spawn_area(world: &World, radius: u8) -> Vec<ChunkPos> {
    let info = world.level_info.load();
    let (cx, cz) = (info.spawn_x >> 4, info.spawn_z >> 4);
    let radius = i32::from(radius);
    let mut area = Vec::new();
    for x in -radius..=radius {
        for z in -radius..=radius {
            area.push(ChunkPos::new(cx + x, cz + z));
        }
    }
    area
}

/// Stop everything that would change a match without its players or its game.
/// The arena profile lacks these subsystems. Dev has them for its own overworld.
fn apply_match_rules(world: &World) {
    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        let rules = &mut info.game_rules;
        rules.spawn_mobs = false;
        rules.spawner_blocks_work = false;
        rules.raids = false;
        rules.advance_weather = false;
        rules.advance_time = false;
        rules.random_tick_speed = 0;
        info
    });
}

/// Pin the spawn and, for lit matches, the complete terrain before admission.
async fn open(
    server: &Arc<Server>,
    root: PathBuf,
    template: &MatchTemplate,
    radius: u8,
) -> Result<Arc<World>, ArenaError> {
    let opener = Arc::clone(server);
    let snapshot = template.snapshot.clone();
    let (preparing, terrain) = tokio::task::spawn_blocking(move || {
        let (kind, terrain) = match snapshot.as_deref() {
            Some(source) if opener.match_needs_terrain_index() => {
                crate::lighting::match_terrain(source, opener.capabilities().dynamic_light)?
            }
            Some(_) => (MatchTerrain::Stored, Vec::new()),
            None => (MatchTerrain::Empty, Vec::new()),
        };
        let world = opener
            .open_match_world(root, snapshot, kind)
            .map_err(ArenaError::World)?;
        Ok::<_, ArenaError>((world, (kind == MatchTerrain::Lit).then_some(terrain)))
    })
    .await
    .map_err(EngineError::from)??;
    // Neither the ticker nor a login can observe this world until publish.
    let world = preparing.world();
    apply_match_rules(world);
    let mut area = spawn_area(world, radius);
    if let Some(terrain) = &terrain {
        area.extend(terrain.iter().map(|&(pos, _)| pos));
        area.sort_unstable_by_key(|pos| (pos.x, pos.y));
        area.dedup();
        world
            .level
            .define_match_air(&area, terrain)
            .map_err(|error| ArenaError::World(error.to_string()))?;
    }
    // Subscribe before publishing tickets. A refusal must win even if
    // another region is still waiting for storage.
    let mut reads = tokio::task::JoinSet::new();
    for &pos in &area {
        let receiver = world.level.chunk_listener.add_single_chunk_listener(pos);
        reads.spawn(async move {
            let result = receiver.await.map_err(|_| {
                ArenaError::World(format!("Loading chunk ({}, {}) stopped", pos.x, pos.y))
            })?;
            result.map(|_| ()).map_err(|why| {
                ArenaError::World(format!(
                    "Could not load chunk ({}, {}). {why}",
                    pos.x, pos.y
                ))
            })
        });
    }
    {
        let mut loading = lock(&world.level.chunk_loading);
        for pos in &area {
            loading.add_force_ticket(*pos);
        }
        loading.send_change();
    }
    let timeout = if terrain.is_some() {
        Duration::from_secs(60)
    } else {
        READY_TIMEOUT
    };
    let loaded = async {
        while let Some(read) = reads.join_next().await {
            read.map_err(EngineError::from)??;
        }
        Ok::<_, ArenaError>(())
    };
    tokio::select! {
        () = server.stop_token.cancelled() => return Err(ArenaError::World("Server stopped while loading the match".into())),
        result = tokio::time::timeout(timeout, loaded) => result.map_err(|_| ArenaError::NotReady(timeout))??,
    }
    // All block inputs are pinned and no game can write here yet. The initial
    // flood runs to completion on the compute pool, outside the tick budget.
    #[cfg(feature = "dynamic-light")]
    if let Some(terrain) = terrain
        && let Err(error) = world.level.prepare_match_light(terrain).await
    {
        return Err(ArenaError::World(error.to_string()));
    }
    preparing.publish().map_err(ArenaError::World)
}

/// Keeps one chunk of a match loaded at full level until dropped.
struct ChunkHold {
    world: Arc<World>,
    pos: ChunkPos,
}

impl ChunkHold {
    /// Load the chunk if needed. Fails if it does not load in time.
    async fn new(world: &Arc<World>, pos: ChunkPos) -> Result<Self, ArenaError> {
        {
            let mut loading = lock(&world.level.chunk_loading);
            loading.add_force_ticket(pos);
            loading.send_change();
        }
        let hold = Self {
            world: Arc::clone(world),
            pos,
        };
        tokio::time::timeout(
            READY_TIMEOUT,
            world.level.try_get_or_fetch_chunk(pos, |_| ()),
        )
        .await
        .map_err(|_| ArenaError::NotReady(READY_TIMEOUT))?
        .ok_or_else(|| ArenaError::World(format!("Could not load chunk ({}, {})", pos.x, pos.y)))?;
        Ok(hold)
    }
}

impl Drop for ChunkHold {
    fn drop(&mut self) {
        let mut loading = lock(&self.world.level.chunk_loading);
        loading.remove_force_ticket(self.pos);
        loading.send_change();
    }
}

/// Remove a world from the published list, disconnect its players and stop
/// its storage. The world is never saved. Failures are logged, not retried.
async fn discard(server: &Arc<Server>, world: &Arc<World>) {
    let reason = TextComponent::text("The match was reset or closed.");
    server.unpublish_match_world(world, &reason);
    // The shutdown pass can no longer find this world. Hand it to the
    // server's task tracker before the caller can cancel at the first await.
    let owner = Arc::clone(server);
    let retiring = Arc::clone(world);
    let task = server.spawn_task(async move { finish_discard(&owner, &retiring).await });
    if let Err(error) = task.await {
        tracing::warn!(%error, "match world shutdown task failed");
    }
}

async fn finish_discard(server: &Arc<Server>, world: &Arc<World>) {
    // Let disconnects detach their players before the references are released.
    let deadline = Instant::now() + Duration::from_secs(2);
    while !world.players.load().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    if let Err(error) = server.close_match_world(world).await {
        tracing::warn!(%error, "match world shutdown failed");
    }
}

fn remove_root(root: &Path) {
    // The root only ever holds empty storage folders.
    if let Err(error) = fs::remove_dir_all(root)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "could not remove a match directory");
    }
}

impl RunningEngine {
    fn arena(&self) -> Result<&Arc<Arena>, ArenaError> {
        self.arena.as_ref().ok_or(ArenaError::NotArena)
    }

    /// Configured and used match slots, or none for another profile.
    pub fn match_slots(&self) -> Option<MatchSlots> {
        let arena = self.arena.as_ref()?;
        Some(MatchSlots {
            capacity: arena.config.matches.get(),
            used: u16::try_from(lock(&arena.matches).len()).unwrap_or(u16::MAX),
        })
    }

    /// Every current match in creation order.
    pub fn matches(&self) -> Result<Vec<MatchInfo>, ArenaError> {
        let arena = self.arena()?;
        let matches = lock(&arena.matches);
        Ok(matches
            .iter()
            .map(|(id, entry)| arena.info(*id, entry))
            .collect())
    }

    /// One match, if it exists.
    pub fn match_info(&self, id: MatchId) -> Result<MatchInfo, ArenaError> {
        let arena = self.arena()?;
        let matches = lock(&arena.matches);
        let entry = matches.get(&id).ok_or(ArenaError::UnknownMatch)?;
        Ok(arena.info(id, entry))
    }

    /// Read a slot again on a blocking worker after staging a game build.
    pub fn match_reader(&self) -> impl Fn(MatchId) -> Option<MatchInfo> + Send + 'static {
        let arena = self.arena.clone();
        move |id| {
            let arena = arena.as_ref()?;
            let matches = lock(&arena.matches);
            Some(arena.info(id, matches.get(&id)?))
        }
    }

    /// Prove the assigned snapshot can start in a private world before
    /// advertising any slots. A missing chunk filled with air must fail the
    /// floor check. The probe never becomes a placement target.
    pub async fn verify_match_template(
        &self,
        template: &MatchTemplate,
        spawns: &[[i32; 3]],
    ) -> Result<(), ArenaError> {
        let arena = self.arena()?;
        let _lease = lease(template)?;
        let root = arena.root.join(format!("probe-{}", Uuid::new_v4()));
        let result = async {
            let world = open(
                &self.server,
                root.clone(),
                template,
                arena.config.pinned_radius,
            )
            .await?;
            let result = async {
                for &[x, y, z] in spawns {
                    let feet = BlockPos::new(x, y, z);
                    let _hold = ChunkHold::new(&world, feet.chunk_position()).await?;
                    if !(-63..=318).contains(&y)
                        || world.get_block_state(&feet.down()).is_air()
                        || !world.get_block_state(&feet).is_air()
                        || !world.get_block_state(&feet.up()).is_air()
                    {
                        return Err(ArenaError::Template("unavailable spawn floor or clearance"));
                    }
                }
                Ok(())
            }
            .await;
            discard(&self.server, &world).await;
            result
        }
        .await;
        remove_root(&root);
        result
    }

    /// Create a match from a published revision. Returns once the base area
    /// around the snapshot's spawn is loaded and players can be placed.
    pub async fn create_match(&self, template: MatchTemplate) -> Result<MatchInfo, ArenaError> {
        let arena = Arc::clone(self.arena()?);
        let lease = lease(&template)?;
        let id = {
            let matches = lock(&arena.matches);
            if matches.len() >= usize::from(arena.config.matches.get()) {
                return Err(ArenaError::Full);
            }
            let mut next = lock(&arena.next);
            *next += 1;
            MatchId(*next)
        };
        let root = arena.root.join(format!("{id}.0"));
        let world = open(
            &self.server,
            root.clone(),
            &template,
            arena.config.pinned_radius,
        )
        .await;
        let world = match world {
            Ok(world) => world,
            Err(error) => {
                remove_root(&root);
                return Err(error);
            }
        };
        let (players, presentation) = arena.game_state(&world);
        let entry = Entry {
            lifetime: Arc::new(()),
            players,
            presentation,
            template,
            world: Arc::clone(&world),
            root: root.clone(),
            state: MatchState::Ready,
            resets: 0,
            generation: 0,
            _lease: lease,
        };
        let info = {
            let mut matches = lock(&arena.matches);
            (matches.len() < usize::from(arena.config.matches.get())).then(|| {
                let info = arena.info(id, &entry);
                matches.insert(id, entry);
                info
            })
        };
        let Some(info) = info else {
            discard(&self.server, &world).await;
            remove_root(&root);
            return Err(ArenaError::Full);
        };
        tracing::info!(match_id = id.0, "match ready");
        Ok(info)
    }

    /// Mark a ready match as running. The host owns the round from here.
    pub fn start_match(&self, id: MatchId) -> Result<MatchInfo, ArenaError> {
        self.start_match_if(id, |_, _| true)
    }

    /// Give the host the current terrain outside the index lock. A reset
    /// during the callback cannot publish the start on a different world.
    pub fn start_match_if(
        &self,
        id: MatchId,
        start: impl FnOnce(u64, Arc<dyn atoll_types::play::WorldView>) -> bool,
    ) -> Result<MatchInfo, ArenaError> {
        let arena = self.arena()?;
        let actions = {
            let matches = lock(&arena.matches);
            let entry = matches.get(&id).ok_or(ArenaError::UnknownMatch)?;
            if entry.state == MatchState::Resetting {
                return Err(ArenaError::Busy);
            }
            Arena::actions(entry)
        };
        let generation = actions.generation;
        if !start(generation, crate::tick::view(&actions)) {
            return Err(ArenaError::StartRefused);
        }
        let mut matches = lock(&arena.matches);
        let entry = matches.get_mut(&id).ok_or(ArenaError::UnknownMatch)?;
        if entry.state == MatchState::Resetting || entry.resets != generation {
            return Err(ArenaError::Busy);
        }
        entry.state = MatchState::Running;
        Ok(arena.info(id, entry))
    }

    /// Return a match to its base state. Players in the old world are
    /// disconnected and placed players can rejoin the fresh world. Returns the
    /// match and the time from request to readiness.
    pub async fn reset_match(&self, id: MatchId) -> Result<(MatchInfo, Duration), ArenaError> {
        let started = Instant::now();
        let arena = Arc::clone(self.arena()?);
        let (template, root, previous_state, generation) = {
            let mut matches = lock(&arena.matches);
            let entry = matches.get_mut(&id).ok_or(ArenaError::UnknownMatch)?;
            if entry.state == MatchState::Resetting {
                return Err(ArenaError::Busy);
            }
            let previous_state = entry.state;
            entry.state = MatchState::Resetting;
            entry.generation += 1;
            (
                entry.template.clone(),
                arena.root.join(format!("{id}.{}", entry.generation)),
                previous_state,
                entry.generation,
            )
        };
        let _rollback = ResetRollback(&arena, id, generation, previous_state);
        // Let the cancellation test stop exactly after the slot is reserved.
        #[cfg(test)]
        tokio::task::yield_now().await;
        let fresh = open(
            &self.server,
            root.clone(),
            &template,
            arena.config.pinned_radius,
        )
        .await;
        // Swap under the lock. Discard whichever world lost, outside it.
        let mut retired = None;
        let (stale, stale_root, result) = {
            let mut matches = lock(&arena.matches);
            match (matches.get_mut(&id), fresh) {
                (Some(entry), Ok(world)) => {
                    let (players, presentation) = arena.game_state(&world);
                    retired = Some((
                        std::mem::replace(&mut entry.players, players),
                        std::mem::replace(&mut entry.presentation, presentation),
                    ));
                    entry.lifetime = Arc::new(());
                    let old = std::mem::replace(&mut entry.world, world);
                    let old_root = std::mem::replace(&mut entry.root, root);
                    entry.state = MatchState::Ready;
                    entry.resets += 1;
                    (Some(old), old_root, Ok(arena.info(id, entry)))
                }
                (Some(entry), Err(error)) => {
                    // Keep playing on the current world.
                    entry.state = previous_state;
                    (None, root, Err(error))
                }
                // Closed while resetting. Nothing references the new world.
                (None, fresh) => (fresh.ok(), root, Err(ArenaError::UnknownMatch)),
            }
        };
        let elapsed = started.elapsed();
        if let Some(world) = stale {
            if let Some((players, presentation)) = retired {
                players.retire(&world);
                presentation.retire(&world);
            }
            discard(&self.server, &world).await;
        }
        remove_root(&stale_root);
        let info = result?;
        tracing::info!(match_id = id.0, ms = elapsed.as_millis(), "match reset");
        Ok((info, elapsed))
    }

    /// Discard a match and free its slot. Placed players are released.
    pub async fn close_match(&self, id: MatchId) -> Result<(), ArenaError> {
        let arena = Arc::clone(self.arena()?);
        let entry = {
            let mut matches = lock(&arena.matches);
            let mut entry = matches.remove(&id).ok_or(ArenaError::UnknownMatch)?;
            entry.lifetime = Arc::new(());
            entry
        };
        // Preserve the managed guard through teardown. A concurrent login
        // must never fall back to staging after losing the promised world.
        lock(&arena.placements).retain(|_, placed| placed.slot != id || placed.resets.is_some());
        entry.players.retire(&entry.world);
        entry.presentation.retire(&entry.world);
        discard(&self.server, &entry.world).await;
        remove_root(&entry.root);
        tracing::info!(match_id = id.0, "match closed");
        Ok(())
    }

    /// Place a player in a match for their next login on this instance. A
    /// login without a placement enters staging. Replaces an earlier placement.
    pub fn place_player(&self, player: Uuid, id: MatchId) -> Result<(), ArenaError> {
        let arena = self.arena()?;
        // Keep the match registered through the placement update so a
        // concurrent close cannot leave a dangling placement.
        let matches = lock(&arena.matches);
        if !matches.contains_key(&id) {
            return Err(ArenaError::UnknownMatch);
        }
        let mut placements = lock(&arena.placements);
        if placements.get(&player).is_some_and(|p| p.resets.is_some()) {
            return Err(ArenaError::Managed);
        }
        placements.insert(
            player,
            Destination {
                slot: id,
                resets: None,
            },
        );
        Ok(())
    }

    /// Forget a placement. Returns the match the player was placed in.
    pub fn unplace_player(&self, player: Uuid) -> Result<Option<MatchId>, ArenaError> {
        let mut placements = lock(&self.arena()?.placements);
        if placements.get(&player).is_some_and(|p| p.resets.is_some()) {
            return Err(ArenaError::Managed);
        }
        Ok(placements.remove(&player).map(|p| p.slot))
    }

    /// Set a block in one match at a tick boundary, loading its chunk if
    /// needed. The change outlives the chunk's unload. Returns the previous
    /// state ID.
    pub async fn set_match_block(
        &self,
        id: MatchId,
        [x, y, z]: [i32; 3],
        state: u16,
    ) -> Result<u16, ArenaError> {
        let world = self.arena()?.world(id)?;
        let state = BlockStateId::new(state)
            .ok_or_else(|| ArenaError::World("unknown block state".into()))?;
        let pos = BlockPos::new(x, y, z);
        let _hold = ChunkHold::new(&world, pos.chunk_position()).await?;
        let receipt = self.commands().try_enqueue(move |_| {
            world
                .set_block_state(&pos, state, BlockFlags::NOTIFY_ALL)
                .as_u16()
        })?;
        Ok(receipt.wait().await?.1)
    }

    /// The state ID at a position of one match, loading its chunk if needed.
    pub async fn match_block(&self, id: MatchId, [x, y, z]: [i32; 3]) -> Result<u16, ArenaError> {
        let world = self.arena()?.world(id)?;
        let pos = BlockPos::new(x, y, z);
        let _hold = ChunkHold::new(&world, pos.chunk_position()).await?;
        world
            .get_block_state_id_if_loaded(&pos)
            .map(BlockStateId::as_u16)
            .ok_or_else(|| ArenaError::World("chunk unloaded while held".into()))
    }

    /// Whether the chunk at these chunk coordinates is loaded in one match.
    pub fn match_chunk_loaded(&self, id: MatchId, [x, z]: [i32; 2]) -> Result<bool, ArenaError> {
        let world = self.arena()?.world(id)?;
        Ok(world.level.is_chunk_loaded(&ChunkPos::new(x, z)))
    }

    /// Spawn a vanilla entity, such as `armor_stand`, in one match.
    pub async fn spawn_match_entity(
        &self,
        id: MatchId,
        entity: &str,
        [x, y, z]: [f64; 3],
    ) -> Result<Uuid, ArenaError> {
        let world = self.arena()?.world(id)?;
        let kind = EntityType::from_name(entity.trim_start_matches("minecraft:"))
            .ok_or_else(|| ArenaError::World("unknown entity type".into()))?;
        let uuid = Uuid::new_v4();
        let receipt = self.commands().try_enqueue(move |_| {
            let entity =
                pumpkin_core::entity::r#type::from_type(kind, Vector3::new(x, y, z), &world, uuid);
            world.spawn_entity(entity)
        })?;
        if receipt.wait().await?.1 {
            Ok(uuid)
        } else {
            Err(ArenaError::World("entity was not spawned".into()))
        }
    }

    /// Whether an entity with this UUID is in one match.
    pub fn match_has_entity(&self, id: MatchId, entity: Uuid) -> Result<bool, ArenaError> {
        let world = self.arena()?.world(id)?;
        Ok(world
            .entities
            .load()
            .iter()
            .any(|existing| existing.get_entity().entity_uuid == entity))
    }

    /// Schedule a tick for the block at a position, loading its chunk if
    /// needed. Needs block ticks.
    pub async fn schedule_match_tick(
        &self,
        id: MatchId,
        [x, y, z]: [i32; 3],
        delay: u8,
    ) -> Result<(), ArenaError> {
        let world = self.arena()?.world(id)?;
        let pos = BlockPos::new(x, y, z);
        let _hold = ChunkHold::new(&world, pos.chunk_position()).await?;
        let receipt = self.commands().try_enqueue(move |_| {
            let block = Block::from_state_id(world.get_block_state_id(&pos));
            world.schedule_block_tick(block, pos, delay, TickPriority::Normal);
        })?;
        receipt.wait().await?;
        Ok(())
    }

    /// Whether a tick is pending for the block at a position of one match,
    /// loading its chunk if needed.
    pub async fn match_tick_scheduled(
        &self,
        id: MatchId,
        [x, y, z]: [i32; 3],
    ) -> Result<bool, ArenaError> {
        let world = self.arena()?.world(id)?;
        let pos = BlockPos::new(x, y, z);
        let _hold = ChunkHold::new(&world, pos.chunk_position()).await?;
        let block = Block::from_state_id(world.get_block_state_id(&pos));
        Ok(world.level.is_block_tick_scheduled(&pos, block))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Distro, Engine};
    use pumpkin_core::world::scoreboard::ScoreboardBuilder;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelling_close_during_unload_still_retires_the_world()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_core::plugin::api::events::world::world_load::WorldUnloadEvent;
        use tokio::sync::Notify;

        struct PauseUnload(Uuid, Notify, Notify);
        impl EventRwHandler<WorldUnloadEvent> for PauseUnload {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut WorldUnloadEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.world.uuid == self.0 {
                        self.1.notify_one();
                        self.2.notified().await;
                    }
                })
            }
        }

        let root = tempfile::tempdir()?;
        let mut config = Distro::Arena.settings();
        config.data_dir = root.path().join("arena");
        config.port = 0;
        config.online_mode = false;
        let engine = Engine::start(config).await?;
        let id = engine
            .create_match(MatchTemplate {
                map: "duel".to_owned(),
                map_id: None,
                revision: 1,
                snapshot: None,
            })
            .await?
            .id;
        let world = engine.arena()?.world(id)?;
        let hook = Arc::new(PauseUnload(world.uuid, Notify::new(), Notify::new()));
        engine
            .server
            .plugin_manager
            .register_blocking(hook.clone(), EventPriority::Highest, None);
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::select! {
                result = engine.close_match(id) => panic!("close finished before unload: {result:?}"),
                () = hook.1.notified() => {}
            }
        }).await?;
        assert!(world.level.world_portal.load_full().as_ref().is_some());
        hook.2.notify_one();
        engine.shutdown().await?;
        assert!(world.level.cancel_token.is_cancelled());
        assert!(world.level.world_portal.load_full().as_ref().is_none());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelling_a_replacement_restores_the_running_slot()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let mut config = Distro::Arena.settings();
        config.data_dir = root.path().join("arena");
        config.port = 0;
        config.online_mode = false;
        let engine = Engine::start(config).await?;
        let id = engine
            .create_match(MatchTemplate {
                map: "duel".to_owned(),
                map_id: None,
                revision: 1,
                snapshot: None,
            })
            .await?
            .id;
        engine.start_match(id)?;
        let original = engine.arena()?.world(id)?;
        let mut reset = Box::pin(engine.reset_match(id));
        tokio::select! {
            biased;
            result = &mut reset => panic!("reset finished before cancellation: {result:?}"),
            () = std::future::ready(()) => {}
        }
        assert_eq!(engine.match_info(id)?.state, MatchState::Resetting);
        drop(reset);
        assert_eq!(engine.match_info(id)?.state, MatchState::Running);
        assert!(Arc::ptr_eq(&original, &engine.arena()?.world(id)?));
        let (fresh, _) = engine.reset_match(id).await?;
        assert_eq!(fresh.resets, 1);
        assert_eq!(fresh.state, MatchState::Ready);
        engine.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_start_cannot_publish_across_a_world_swap() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = tempfile::tempdir()?;
        let mut config = Distro::Arena.settings();
        config.data_dir = root.path().join("arena");
        config.port = 0;
        config.online_mode = false;
        let server = Arc::new(Engine::start(config).await?);
        let id = server
            .create_match(MatchTemplate {
                map: "duel".to_owned(),
                map_id: None,
                revision: 1,
                snapshot: None,
            })
            .await?
            .id;
        let at = [3, -61, 3];
        assert_eq!(server.set_match_block(id, at, 1).await?, 0);
        let (entered, observed) = tokio::sync::oneshot::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        let worker = Arc::clone(&server);
        let start = tokio::task::spawn_blocking(move || {
            worker.start_match_if(id, |generation, view| {
                let state = view.block(at).map(|(state, _)| state);
                let resumed = entered.send((generation, state)).is_ok()
                    && wait.recv_timeout(Duration::from_secs(30)).is_ok();
                assert!(!view.current());
                resumed
            })
        });
        assert_eq!(observed.await?, (0, Some(1)));
        // A guest waiting here must never keep the arena index locked.
        server.reset_match(id).await?;
        resume.send(())?;
        assert!(matches!(start.await?, Err(ArenaError::Busy)));
        assert_eq!(server.match_info(id)?.state, MatchState::Ready);
        let started = server.start_match_if(id, |generation, view| {
            generation == 1 && view.block(at).is_some_and(|(state, _)| state == 0)
        })?;
        assert_eq!(started.state, MatchState::Running);
        Arc::into_inner(server)
            .ok_or("start still owns the server")?
            .shutdown()
            .await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scoreboard_belongs_to_a_single_round() -> Result<(), ArenaError> {
        let root = tempfile::tempdir().map_err(EngineError::from)?;
        let mut config = Distro::Arena.settings();
        config.data_dir = root.path().join("arena");
        config.port = 0;
        config.online_mode = false;
        let server = Engine::start(config).await?;
        let template = MatchTemplate {
            map: "duel".to_owned(),
            map_id: None,
            revision: 1,
            snapshot: None,
        };
        let a = server.create_match(template.clone()).await?.id;
        let b = server.create_match(template).await?.id;
        let arena = server.arena()?;
        let board = |id| arena.world(id).map(|w| Arc::clone(&w.scoreboard));
        *lock(board(a)?.as_ref()) = ScoreboardBuilder::new()
            .objective("kills", TextComponent::text("Kills"))
            .build();
        assert!(lock(board(a)?.as_ref()).get_objective("kills").is_some());
        assert!(lock(board(b)?.as_ref()).get_objective("kills").is_none());
        server.reset_match(a).await?;
        assert!(lock(board(a)?.as_ref()).get_objective("kills").is_none());
        server.shutdown().await?;
        Ok(())
    }

    /// Dev as a managed server runs it when its template has match slots.
    #[cfg(feature = "full")]
    fn dev(data_dir: PathBuf) -> crate::EngineConfig {
        let mut config = Distro::Dev.settings();
        config.data_dir = data_dir;
        config.port = 0;
        config.online_mode = false;
        config.arena = Some(ArenaConfig::default());
        config.storage.mode = crate::StorageMode::ReadOnly;
        config.storage.missing_chunks = crate::MissingChunkPolicy::Empty;
        config.workers.generation = 0;
        config.capabilities.chunk_saving = false;
        config.player_data = false;
        config
    }

    #[cfg(feature = "full")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dev_only_publishes_and_ticks_a_match_after_map_lighting()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_core::plugin::api::events::world::world_init::WorldInitEvent;
        use std::sync::atomic::AtomicBool;

        struct CheckLight(AtomicBool);
        impl EventRwHandler<WorldInitEvent> for CheckLight {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut WorldInitEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    let light = event.world.get_block_light_level(&BlockPos::new(8, 80, 8));
                    self.0.store(
                        light == Some(15) && event.world.level.capabilities.dynamic_light,
                        Relaxed,
                    );
                })
            }
        }

        let root = tempfile::tempdir()?;
        let source = root.path().join("map");
        crate::lighting::fixture::publish(&source)?;
        let engine = Engine::start(dev(root.path().join("dev"))).await?;
        let hook = Arc::new(CheckLight(AtomicBool::new(false)));
        engine
            .server
            .plugin_manager
            .register_blocking(hook.clone(), EventPriority::Highest, None);
        let preparing = engine.server.open_match_world(
            root.path().join("preparing"),
            Some(source.clone()),
            MatchTerrain::Lit,
        )?;
        let private = Arc::clone(preparing.world());
        engine.commands().try_enqueue(|_| ())?.wait().await?;
        engine.commands().try_enqueue(|_| ())?.wait().await?;
        assert!(
            !engine
                .server
                .worlds
                .load()
                .iter()
                .any(|world| Arc::ptr_eq(world, &private))
        );
        assert_eq!(private.level.work.light_passes.load(Relaxed), 0);
        assert!(!hook.0.load(Relaxed));
        drop(preparing);

        let id = engine
            .create_match(MatchTemplate {
                map: "dev".into(),
                map_id: None,
                revision: 1,
                snapshot: Some(source),
            })
            .await?
            .id;
        assert!(hook.0.load(Relaxed));
        let ready = engine.arena()?.world(id)?;
        engine.commands().try_enqueue(|_| ())?.wait().await?;
        engine.commands().try_enqueue(|_| ())?.wait().await?;
        assert!(ready.level.work.light_passes.load(Relaxed) > 0);
        engine.close_match(id).await?;
        engine.shutdown().await?;
        assert!(private.level.cancel_token.is_cancelled());
        assert!(private.level.world_portal.load_full().as_ref().is_none());
        Ok(())
    }

    #[cfg(feature = "full")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dev_matches_admit_participants_in_survival() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = tempfile::tempdir()?;
        let server = Engine::start(dev(root.path().join("dev"))).await?;
        let template = MatchTemplate {
            map: "duel".to_owned(),
            map_id: None,
            revision: 1,
            snapshot: None,
        };
        let id = server.create_match(template).await?.id;
        let overworld = Arc::clone(&server.server.worlds.load()[0]);
        let fight = server.arena()?.world(id)?;
        let at = Vector3::new(0.5, 64.0, 0.5);
        // The mode passed here is what the profile or saved data would restore.
        let join = async |world: &Arc<World>, saved| {
            server
                .server
                .spawn_simulated_player_with_persistence(world, "Fighter", at, saved, true)
                .await
        };

        let waiting = join(&overworld, GameMode::Creative).await?;
        assert_eq!(waiting.gamemode(), GameMode::Creative);
        assert!(lock(&waiting.player().abilities).allow_flying);
        // Simulated players have a stable ID per name. Learn it, then place it.
        let uuid = waiting.player().gameprofile.id;
        server.place_player(uuid, id)?;
        waiting.disconnect().await?;
        drop(waiting);

        for saved in [GameMode::Creative, GameMode::Spectator] {
            let fighter = join(&fight, saved).await?;
            assert_eq!(fighter.gamemode(), GameMode::Survival, "saved as {saved:?}");
            let player = fighter.player();
            {
                let abilities = lock(&player.abilities);
                assert!(!abilities.allow_flying && !abilities.flying);
                assert!(!abilities.creative && !abilities.invulnerable);
            }
            let entity = &player.living_entity.entity;
            assert!(!entity.invulnerable.load(Relaxed) && !entity.no_physics.load(Relaxed));

            // An operator's choice holds until the next login.
            server
                .run_console_command("gamemode creative Fighter")
                .await?;
            for _ in 0..5 {
                server.commands().try_enqueue(|_| ())?.wait().await?;
            }
            assert_eq!(fighter.gamemode(), GameMode::Creative);
            fighter.disconnect().await?;
        }

        // Without a match the profile's own mode applies again.
        server.unplace_player(uuid)?;
        let waiting = join(&overworld, GameMode::Creative).await?;
        assert_eq!(waiting.gamemode(), GameMode::Creative);
        waiting.disconnect().await?;
        drop((waiting, overworld, fight));
        server.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "full")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dev_match_worlds_change_only_through_the_game()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::game_rules::{GameRule, GameRuleValue};

        let root = tempfile::tempdir()?;
        let server = Engine::start(dev(root.path().join("dev"))).await?;
        let template = MatchTemplate {
            map: "duel".to_owned(),
            map_id: None,
            revision: 1,
            snapshot: None,
        };
        let id = server.create_match(template).await?.id;
        let overworld = Arc::clone(&server.server.worlds.load()[0]);
        let fight = server.arena()?.world(id)?;

        // Learn the stable ID of this name, then place it.
        let at = Vector3::new(0.5, 64.0, 0.5);
        let known = server
            .server
            .spawn_simulated_player_with_persistence(
                &overworld,
                "Fighter",
                at,
                GameMode::Creative,
                true,
            )
            .await?;
        server.place_player(known.player().gameprofile.id, id)?;
        known.disconnect().await?;
        let fighter = server
            .server
            .spawn_simulated_player_with_persistence(
                &fight,
                "Fighter",
                at,
                GameMode::Creative,
                true,
            )
            .await?;

        let sample = || {
            let worlds = [Arc::clone(&fight), Arc::clone(&overworld)];
            server.commands().try_enqueue(move |_| {
                worlds.map(|world| (world.get_time_of_day(), lock(&world.weather).rain_time))
            })
        };
        let (_, [fight_before, overworld_before]) = sample()?.wait().await?;
        let (_, [fight_after, overworld_after]) = sample()?.wait().await?;
        assert_eq!(fight_after, fight_before, "time and weather stand still");
        assert!(overworld_after.0 > overworld_before.0);
        assert_ne!(overworld_after.1, overworld_before.1);

        // A census precedes every natural spawn. The participant makes this
        // world eligible, so only the rule holds it back.
        let world = Arc::clone(&fight);
        let (_, counts) = server
            .commands()
            .try_enqueue(move |_| {
                let count = || {
                    world.update_active_chunks();
                    world.level.work.spawn_censuses.load(Relaxed)
                };
                let held = count();
                world.set_game_rule(&GameRule::SpawnMobs, GameRuleValue::Bool(true));
                let allowed = count();
                world.set_game_rule(&GameRule::SpawnMobs, GameRuleValue::Bool(false));
                [held, allowed]
            })?
            .wait()
            .await?;
        assert_eq!(counts, [0, 1]);
        assert_eq!(server.match_info(id)?.entities, 0);

        // The game's own mob still appears.
        let mob = server
            .spawn_match_entity(id, "zombie", [0.5, 64.0, 0.5])
            .await?;
        assert!(server.match_has_entity(id, mob)?);

        fighter.disconnect().await?;
        server.reset_match(id).await?;
        let fresh = server.arena()?.world(id)?;
        assert!(!Arc::ptr_eq(&fresh, &fight));
        for world in [&fight, &fresh] {
            let info = world.level_info.load();
            let rules = &info.game_rules;
            assert!(!rules.spawn_mobs && !rules.spawner_blocks_work && !rules.raids);
            assert!(!rules.advance_time && !rules.advance_weather);
            assert_eq!(rules.random_tick_speed, 0);
        }
        let info = overworld.level_info.load();
        assert!(info.game_rules.spawn_mobs && info.game_rules.advance_time);
        assert!(info.game_rules.advance_weather && info.game_rules.random_tick_speed > 0);
        drop(info);
        drop((known, fighter, fresh, fight, overworld));
        server.shutdown().await?;
        Ok(())
    }
}
