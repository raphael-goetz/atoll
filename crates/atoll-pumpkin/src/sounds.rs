//! Sounds of the pinned release, heard by one viewer at a time.
//!
//! [`SoundDirector`] decides what each viewer hears. This module supplies the
//! positions, sends its commands to that viewer's connection only and never
//! broadcasts. A sound that follows the viewer is attached to their own
//! entity, so it neither fades nor pans. A viewer without the release's base
//! pack gets no packet, because their client does not know the events.
//!
//! A respawn or a change of worlds stops everything for that viewer. Emitters
//! start afresh after [`SETTLE`] ticks. Playbacks that repeat survive a
//! respawn, but none follows a viewer into another world.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
};

use atoll_content::{
    Key, PlaybackId, SoundChannel, SoundCommand, SoundDirector, SoundError, SoundListener,
    SoundOrigin, SoundPlacement, SoundRegistry, SoundRequest, SoundWork,
};
use atoll_types::{ContentId, PlayerId, ReleaseId, TemplateId};
use pumpkin_core::{
    entity::player::Player,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        player::{player_leave::PlayerLeaveEvent, player_respawn::PlayerRespawnEvent},
        server::server_tick_end::ServerTickEndEvent,
    },
    server::Server,
    world::World,
};
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_protocol::{
    ClientPacket, IdOr, SoundEvent, VarInt,
    java::client::play::{CEntitySoundEffect, CSoundEffect, CStopSound},
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use uuid::Uuid;

use crate::{EngineError, MatchId, RunningEngine, arena::Arena};

/// Does a stock client know this event without a release sound registry?
pub fn game_sound(name: &str) -> bool {
    let path = name.strip_prefix("minecraft:").unwrap_or(name);
    !path.contains(':') && Sound::from_name(path).is_some()
}

/// Ticks a client gets to finish a respawn or a change of worlds.
const SETTLE: u32 = 5;

/// What advances the schedule of emitters and repeats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SoundClock {
    /// Once per server tick.
    #[default]
    Server,
    /// Only [`Sounds::advance`]. Tests use this to replay an exact schedule.
    Manual,
}

/// Released sounds and emitters for this instance.
#[derive(Clone)]
pub struct SoundContent {
    /// Measured sounds and emitters of the pinned release.
    pub registry: Arc<SoundRegistry>,
    /// Release whose base pack carries the recordings.
    pub release: Option<ReleaseId>,
    /// Treat connections without a proxy pack report as having the pack.
    /// Use only where every client is known to load the same release.
    pub direct_pack: bool,
    /// Server template of this instance. Without it only the emitters of match
    /// maps play.
    pub template: Option<TemplateId>,
    /// Decides chances and variants.
    pub seed: u64,
    /// Time source.
    pub clock: SoundClock,
}

/// A world of this instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundWorld {
    /// The instance's default world.
    Default,
    /// The world of one match.
    Match(MatchId),
}

/// A playback was refused. Nothing was sent.
#[derive(Debug, thiserror::Error)]
pub enum SoundDeliveryError {
    /// The engine stopped.
    #[error("engine stopped")]
    Stopped,
    /// The match does not exist or its world is gone.
    #[error("unknown match")]
    World,
    /// The release has no such sound or the request is out of range.
    #[error(transparent)]
    Sound(#[from] SoundError),
}

/// Cloneable handle to the sound runtime of one engine.
#[derive(Clone)]
pub struct Sounds {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Sounds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sounds").finish_non_exhaustive()
    }
}

struct Inner {
    server: Weak<Server>,
    arena: Option<Weak<Arena>>,
    direct_pack: bool,
    /// Place of every world that is not a match.
    own: Option<SoundPlacement>,
    state: Mutex<State>,
}

struct State {
    release: Option<ReleaseId>,
    /// Resolve game cues without walking the release on the tick thread.
    by_name: HashMap<Key, ContentId>,
    director: SoundDirector,
    /// Everyone who could hear the release at the last tick.
    present: HashMap<PlayerId, Session>,
    /// Match worlds by UUID. Kept until a world closes, because a reset match
    /// has already given up its old world while players still leave it.
    maps: HashMap<Uuid, SoundPlacement>,
}

struct Session {
    player: Arc<Player>,
    world: Arc<World>,
}

fn category(name: &str) -> SoundCategory {
    SoundCategory::from_name(name).unwrap_or(SoundCategory::Master)
}

fn send(player: &Player, packet: &impl ClientPacket) {
    if crate::scenes::connected(player)
        && let Some(java) = player.client.java()
    {
        // A full queue closes the connection. Its leave event drops the viewer.
        let _ = java.try_send_packet(packet);
    }
}

// Stock events used by the bundled games. The client owns their recordings
// and slider assignments. Play and stop must agree even without a pack.
fn stock_bedrock_event(path: &str) -> &str {
    match path {
        "ambient.soul_sand_valley.loop" => "ambient.soulsand_valley.loop",
        "block.bell.use" => "block.bell.hit",
        "block.iron_door.open" => "open.iron_door",
        "block.note_block.bell" => "note.bell",
        "block.note_block.chime" => "note.chime",
        "block.note_block.harp" => "note.harp",
        "block.note_block.hat" => "note.hat",
        "block.note_block.pling" => "note.pling",
        "block.sculk_shrieker.shriek" => "shriek.sculk_shrieker",
        "block.stone.step" => "step.stone",
        "block.wood.step" => "step.wood",
        "block.wooden_door.close" => "close.wooden_door",
        "block.wooden_door.open" => "open.wooden_door",
        "entity.creaking.ambient" => "mob.creaking.ambient",
        "entity.enderman.scream" => "mob.endermen.scream",
        "entity.experience_orb.pickup" => "random.orb",
        "entity.generic.drink" => "random.drink",
        "entity.generic.eat" => "random.eat",
        "entity.generic.explode" => "random.explode",
        "entity.item.pickup" => "random.pop",
        "entity.lightning_bolt.thunder" => "ambient.weather.thunder",
        "entity.parrot.imitate.phantom" => "mob.imitate.phantom",
        "entity.player.levelup" => "random.levelup",
        "entity.warden.heartbeat" => "mob.warden.heartbeat",
        "entity.zombie.attack_wooden_door" => "mob.zombie.wood",
        "item.armor.equip_generic" => "armor.equip_generic",
        "ui.button.click" => "random.click",
        _ => path,
    }
}

pub(crate) fn deliver(player: &Player, command: &SoundCommand) {
    if let Some(client) = player.client.bedrock() {
        use atoll_wire::bedrock::world::audio;
        let (event, channel) = match command {
            SoundCommand::Play { event, channel, .. }
            | SoundCommand::Stop { event, channel, .. } => (event, channel),
        };
        let table = crate::bedrock_resources::active(client);
        let name = match table.and_then(|r| r.sound(event.as_str(), channel.name())) {
            Some(name) => name,
            None if event.namespace() == "minecraft" => stock_bedrock_event(event.path()),
            None if table.is_none() => event.as_str(),
            None => return,
        };
        let packet = match command {
            SoundCommand::Play {
                origin,
                volume,
                pitch,
                ..
            } => {
                let (at, follow) = match origin {
                    SoundOrigin::At(pos) => (*pos, None),
                    SoundOrigin::Follow => {
                        let p = player.position();
                        ([p.x, p.y, p.z], Some(player.entity_id() as u64))
                    }
                };
                audio::play(name, at, *volume, *pitch, follow)
            }
            SoundCommand::Stop { .. } => audio::stop(Some(name)),
        };
        if let Ok(packet) = packet {
            client.try_enqueue_packet_data(packet.into());
        }
        return;
    }
    match command {
        SoundCommand::Play {
            event,
            channel,
            origin,
            volume,
            pitch,
            seed,
            ..
        } => {
            let event = IdOr::Value(SoundEvent {
                sound_name: event.to_string(),
                range: None,
            });
            let category = category(channel.name());
            match origin {
                SoundOrigin::At([x, y, z]) => send(
                    player,
                    &CSoundEffect::new(
                        event,
                        category,
                        &Vector3::new(*x, *y, *z),
                        *volume,
                        *pitch,
                        *seed,
                    ),
                ),
                SoundOrigin::Follow => send(
                    player,
                    &CEntitySoundEffect::new(
                        event,
                        category,
                        VarInt(player.entity_id()),
                        *volume,
                        *pitch,
                        *seed,
                    ),
                ),
            }
        }
        SoundCommand::Stop { event, channel, .. } => send(
            player,
            &CStopSound::new(Some(event.to_string()), Some(category(channel.name()))),
        ),
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn server(&self) -> Result<Arc<Server>, SoundDeliveryError> {
        self.server
            .upgrade()
            .filter(|server| !server.stop_token.is_cancelled())
            .ok_or(SoundDeliveryError::Stopped)
    }

    /// Whether this client is in play and knows the release's events.
    fn hears(&self, player: &Player, release: Option<ReleaseId>) -> bool {
        if !crate::scenes::connected(player) {
            return false;
        }
        let Some(release) = release else {
            return self.direct_pack;
        };
        if let Some(client) = player.client.bedrock() {
            return crate::bedrock_resources::registry(client, Some(release)).is_some();
        }
        let Some(java) = player.client.java() else {
            return false;
        };
        let gate = java.pack_state.load();
        gate.as_deref()
            .and_then(|state| state.downcast_ref::<crate::PackGate>())
            .map_or(self.direct_pack, |gate| crate::packs::usable(gate, release))
    }

    fn advance(&self, server: &Server) {
        let arena = self.arena.as_ref().and_then(Weak::upgrade);
        let mut state = self.state();
        let State {
            release,
            director,
            present,
            maps,
            ..
        } = &mut *state;
        if director.registry().is_empty() {
            return;
        }
        let worlds = server.worlds.load();
        maps.retain(|uuid, _| worlds.iter().any(|world| world.uuid == *uuid));
        let mut now = HashMap::new();
        for world in worlds.iter() {
            if !maps.contains_key(&world.uuid)
                && let Some(map) = arena.as_ref().and_then(|arena| arena.map_of(world.uuid))
            {
                maps.insert(world.uuid, SoundPlacement::Map { map });
            }
            for player in world.players.load().iter() {
                if self.hears(player, *release) {
                    now.insert(
                        PlayerId(player.gameprofile.id),
                        Session {
                            player: Arc::clone(player),
                            world: Arc::clone(world),
                        },
                    );
                }
            }
        }
        // Whoever changed worlds or lost the pack still has a client that
        // plays on. A closed connection ignores the packets.
        for (viewer, before) in present.iter() {
            if now
                .get(viewer)
                .is_none_or(|after| after.world.uuid != before.world.uuid)
            {
                for command in director.hold(*viewer, SETTLE, false) {
                    deliver(&before.player, &command);
                }
            }
        }
        let biomes = director.registry().uses_biomes();
        let mut listeners: Vec<_> = now
            .iter()
            .map(|(viewer, session)| {
                let at = session.player.position();
                SoundListener {
                    viewer: *viewer,
                    place: maps.get(&session.world.uuid).or(self.own.as_ref()),
                    world: session.world.dimension.minecraft_name,
                    position: [at.x, at.y, at.z],
                    // An unloaded chunk has no biome yet. The next tick asks again.
                    biome: biomes
                        .then(|| {
                            session
                                .world
                                .level
                                .try_get_biome(&BlockPos::floored_v(at))
                                .map(|biome| biome.registry_id)
                        })
                        .flatten(),
                }
            })
            .collect();
        listeners.sort_by_key(|listener| listener.viewer);
        for command in director.advance(&listeners) {
            if let Some(session) = now.get(&command.viewer()) {
                deliver(&session.player, &command);
            }
        }
        *present = now;
    }
}

impl Sounds {
    /// Follow a release with the very same sounds and emitters. Everything
    /// that plays goes on, and every schedule keeps its next start.
    pub fn repin(&self, release: ReleaseId) {
        self.inner.state().release = Some(release);
    }

    /// Stop the previous schedule at a content boundary. The hooks, clock
    /// and world bindings stay in place. Emitters wait for the viewer's pack.
    pub fn replace(&self, release: ReleaseId, registry: Arc<SoundRegistry>, seed: u64) {
        let by_name = names(&registry);
        let mut state = self.inner.state();
        let stops = state.director.replace(registry, seed);
        state.by_name = by_name;
        state.release = Some(release);
        state.present.clear();
        if let Some(server) = self.inner.server.upgrade() {
            for command in stops {
                if let Some(player) = server.get_player_by_uuid(command.viewer().0) {
                    deliver(&player, &command);
                }
            }
        }
    }

    // A scene belongs to the original connection. Do not look up its UUID
    // again between checking the play state and sending a start or stop.
    pub(crate) fn play_in_scene(
        &self,
        player: &Arc<Player>,
        request: &SoundRequest,
    ) -> Result<Option<PlaybackId>, crate::SceneError> {
        let mut state = self.inner.state();
        if !self.inner.hears(player, state.release) {
            return Err(crate::SceneError::Pack);
        }
        let viewer = PlayerId(player.gameprofile.id);
        let (id, commands) = state
            .director
            .play_scene(viewer, request)
            .map_err(SoundDeliveryError::from)?;
        for command in commands {
            deliver(player, &command);
        }
        Ok(id)
    }

    // Keep resolution, the viewer's pack check and delivery on the same release.
    pub(crate) fn play_in_match(
        &self,
        player: &Player,
        name: &Key,
        channel: SoundChannel,
        origin: SoundOrigin,
        volume: f32,
        pitch: f32,
    ) -> Option<PlaybackId> {
        let mut state = self.inner.state();
        if !self.inner.hears(player, state.release) {
            return None;
        }
        let request = SoundRequest {
            sound: *state.by_name.get(name)?,
            channel,
            origin,
            volume,
            pitch,
            repeat: false,
        };
        let viewer = PlayerId(player.gameprofile.id);
        // A shared event on the same slider cannot be stopped independently.
        // As for scenes, leave an audible copy with its current owner.
        let (id, commands) = state.director.play_scene(viewer, &request).ok()?;
        for command in commands {
            deliver(player, &command);
        }
        id
    }

    pub(crate) fn end_owned_audio(&self, player: &Player, ids: Vec<PlaybackId>) {
        let viewer = PlayerId(player.gameprofile.id);
        let mut state = self.inner.state();
        for command in state.director.stop_many_for(ids, viewer) {
            if crate::scenes::connected(player) {
                deliver(player, &command);
            }
        }
    }

    /// Play a sound for exactly these viewers. Anyone who is offline or
    /// without the release's pack is skipped. Nobody else gets a packet.
    pub fn play(
        &self,
        audience: &[PlayerId],
        request: &SoundRequest,
    ) -> Result<PlaybackId, SoundDeliveryError> {
        let server = self.inner.server()?;
        let mut state = self.inner.state();
        let players = audience
            .iter()
            .filter_map(|viewer| server.get_player_by_uuid(viewer.0))
            .filter(|player| self.inner.hears(player, state.release))
            .map(|player| (PlayerId(player.gameprofile.id), player))
            .collect();
        Self::start(&mut state, players, request)
    }

    /// Play a sound at a position for everyone in that world who is close
    /// enough to hear it now. Later arrivals do not hear it, so use an
    /// emitter for a lasting source.
    pub fn play_at(
        &self,
        world: SoundWorld,
        position: [f64; 3],
        request: SoundRequest,
    ) -> Result<PlaybackId, SoundDeliveryError> {
        let server = self.inner.server()?;
        let world = match world {
            SoundWorld::Default => server.worlds.load().first().cloned(),
            SoundWorld::Match(id) => self
                .inner
                .arena
                .as_ref()
                .and_then(Weak::upgrade)
                .and_then(|arena| arena.world(id).ok()),
        }
        .ok_or(SoundDeliveryError::World)?;
        let mut state = self.inner.state();
        let sound = state
            .director
            .registry()
            .sound(request.sound)
            .ok_or(SoundError::Unknown)?;
        let range = sound.range * f64::from(request.volume).max(1.0);
        let players = world
            .players
            .load()
            .iter()
            .filter(|player| {
                let at = player.position();
                let distance = (at.x - position[0])
                    .hypot(at.y - position[1])
                    .hypot(at.z - position[2]);
                distance <= range && self.inner.hears(player, state.release)
            })
            .map(|player| (PlayerId(player.gameprofile.id), Arc::clone(player)))
            .collect();
        let request = SoundRequest {
            origin: SoundOrigin::At(position),
            ..request
        };
        Self::start(&mut state, players, &request)
    }

    fn start(
        state: &mut State,
        players: HashMap<PlayerId, Arc<Player>>,
        request: &SoundRequest,
    ) -> Result<PlaybackId, SoundDeliveryError> {
        let audience: Vec<_> = players.keys().copied().collect();
        // Sending under the lock keeps the order of the director's commands.
        let (id, commands) = state.director.play(&audience, request)?;
        for command in commands {
            if let Some(player) = players.get(&command.viewer()) {
                deliver(player, &command);
            }
        }
        Ok(id)
    }

    /// Stop a playback for its whole audience. Another active use of the same
    /// sound keeps playing. A finished playback needs no packet.
    pub fn stop(&self, id: PlaybackId) -> Result<(), SoundDeliveryError> {
        self.finish(|director| director.stop(id))
    }

    /// Stop a playback for one member of its audience.
    pub fn stop_for(&self, id: PlaybackId, viewer: PlayerId) -> Result<(), SoundDeliveryError> {
        self.finish(|director| director.stop_for(id, viewer))
    }

    fn finish(
        &self,
        stop: impl FnOnce(&mut SoundDirector) -> Vec<SoundCommand>,
    ) -> Result<(), SoundDeliveryError> {
        let server = self.inner.server()?;
        let mut state = self.inner.state();
        for command in stop(&mut state.director) {
            if let Some(player) = server.get_player_by_uuid(command.viewer().0) {
                deliver(&player, &command);
            }
        }
        Ok(())
    }

    /// Advance a [`SoundClock::Manual`] schedule by this many ticks at the
    /// viewers' current positions. Has no effect on the server clock.
    pub fn advance(&self, ticks: u32) -> Result<(), SoundDeliveryError> {
        let server = self.inner.server()?;
        for _ in 0..ticks {
            self.inner.advance(&server);
        }
        Ok(())
    }

    /// Emitters and playbacks active for one viewer.
    pub fn active(&self, viewer: PlayerId) -> usize {
        self.inner.state().director.active(viewer)
    }

    /// Schedule work since the installation.
    pub fn work(&self) -> SoundWork {
        self.inner.state().director.work()
    }

    /// Snapshot of the sounds and emitters of the installed release.
    pub fn registry(&self) -> Arc<SoundRegistry> {
        self.inner.state().director.snapshot()
    }
}

fn names(registry: &SoundRegistry) -> HashMap<Key, ContentId> {
    registry
        .sounds()
        .map(|sound| (sound.key.clone(), sound.id))
        .collect()
}

pub(crate) struct Hooks(Weak<Inner>);

impl Hooks {
    pub(crate) fn sounds(&self) -> Option<Sounds> {
        self.0.upgrade().map(|inner| Sounds { inner })
    }
}

impl EventRwHandler<ServerTickEndEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(inner) = self.0.upgrade() {
                inner.advance(server);
            }
        })
    }
}

impl EventRwHandler<PlayerLeaveEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerLeaveEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(inner) = self.0.upgrade() {
                let viewer = PlayerId(event.player.gameprofile.id);
                let mut state = inner.state();
                state.present.remove(&viewer);
                state.director.forget(viewer);
            }
        })
    }
}

impl EventRwHandler<PlayerRespawnEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerRespawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // The respawn packet follows this event. It replaces the entity
            // that following sounds are attached to.
            if let Some(inner) = self.0.upgrade() {
                let viewer = PlayerId(event.player.gameprofile.id);
                let mut state = inner.state();
                if state.present.contains_key(&viewer) {
                    for command in state.director.hold(viewer, SETTLE, true) {
                        deliver(&event.player, &command);
                    }
                }
            }
        })
    }
}

impl RunningEngine {
    /// Install the released sounds and start their emitters. Keep the handle
    /// for the lifetime of the run: dropping every clone ends playback.
    /// Install once per run.
    pub fn install_sounds(&self, content: SoundContent) -> Result<Sounds, EngineError> {
        if self.server.stop_token.is_cancelled() {
            return Err(EngineError::InvalidConfig("engine stopped"));
        }
        let inner = Arc::new(Inner {
            server: Arc::downgrade(&self.server),
            arena: self.arena.as_ref().map(Arc::downgrade),
            direct_pack: content.direct_pack,
            own: content
                .template
                .map(|template| SoundPlacement::Template { template }),
            state: Mutex::new(State {
                release: content.release,
                by_name: names(&content.registry),
                director: SoundDirector::new(content.registry, content.seed),
                present: HashMap::new(),
                maps: HashMap::new(),
            }),
        });
        let hooks = Arc::new(Hooks(Arc::downgrade(&inner)));
        if let Some(arena) = &self.arena {
            arena.presentation.set_sounds(Arc::clone(&hooks));
        }
        let manager = &self.server.plugin_manager;
        manager.register_blocking::<PlayerLeaveEvent, _>(
            hooks.clone(),
            EventPriority::Lowest,
            None,
        );
        manager.register_blocking::<PlayerRespawnEvent, _>(
            hooks.clone(),
            EventPriority::Lowest,
            None,
        );
        if content.clock == SoundClock::Server {
            manager.register_blocking::<ServerTickEndEvent, _>(hooks, EventPriority::Lowest, None);
        }
        Ok(Sounds { inner })
    }
}

#[cfg(test)]
mod tests {
    use atoll_content::SoundChannel;

    use super::*;

    #[test]
    fn every_channel_has_an_engine_category() {
        for channel in [
            SoundChannel::Master,
            SoundChannel::Music,
            SoundChannel::Records,
            SoundChannel::Weather,
            SoundChannel::Blocks,
            SoundChannel::Hostile,
            SoundChannel::Neutral,
            SoundChannel::Players,
            SoundChannel::Ambient,
            SoundChannel::Voice,
            SoundChannel::Ui,
        ] {
            assert_eq!(category(channel.name()).to_name(), channel.name());
        }
    }
}
