//! One private timeline per connection. The camera moves independently of the
//! character, so a save during a scene never captures a temporary position,
//! game mode, seat or loadout. Effects belong to one playback, not to the
//! player's UUID. A later connection or another subsystem can take over.
//!
//! The mutex serializes one complete cue with cancellation. It is released
//! between cues, including simultaneous ones. Nothing waits on IO or spawns
//! a timer. The next tick retries a pending chunk or spawn.

mod camera;
mod displays;
mod hooks;
mod presentation;
mod starts;

pub use starts::{SceneVisit, SceneVisitDecision};

use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
};

use atoll_content::{
    Key, PlaybackId, Scene, SceneActor, SoundChannel, SoundRegistry, SoundRequest, Track,
};
use atoll_model::{
    rig::Audience,
    scene::{Action, SceneCue, Timeline},
};
use atoll_types::{ContentId, PlayerId, ReleaseId};
use pumpkin_core::{entity::player::Player, server::Server};
use pumpkin_protocol::ConnectionState;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    EMIT_PERMISSION, Huds, MatchId, RunningEngine, SoundDeliveryError, Sounds,
    actors::{ActorError, ActorId, ActorSpec, Actors},
    arena::Arena,
};

/// Private resources from one verified registry, installed together.
#[derive(Default)]
pub struct SceneContent {
    /// Require the viewer to have applied this release's pack. None for direct tests.
    pub release: Option<ReleaseId>,
    /// Timelines with their author-facing keys.
    pub scenes: BTreeMap<ContentId, (Key, Scene)>,
    /// Rig or mob ID to the model and clips of its visual actor.
    pub actors: BTreeMap<ContentId, ActorSpec>,
    /// Released sound runtime.
    pub sounds: Option<Sounds>,
    /// Active HUD layers underneath the scene.
    pub huds: Option<Huds>,
    /// Font IDs to Java resource locations for title spans.
    pub fonts: BTreeMap<ContentId, String>,
    /// Named signals for the game host, which verifies the running build.
    pub events: Option<mpsc::Sender<SceneEvent>>,
}

/// A signal to the viewer's own game. It cannot invoke a command or operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneEvent {
    /// The player whose timeline crossed this cue.
    pub player: PlayerId,
    /// The match owning the world at the time of the cue.
    pub slot: MatchId,
    /// Completed resets of the slot when the cue ran.
    pub resets: u64,
    /// The emitting connection's player entity, local to this process.
    pub entity_id: i32,
    /// A game event name. The release must declare it for that build.
    pub name: String,
}

/// The first end reason consumes the playback. Later notifications have no effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneEnd {
    /// The inclusive last tick has run.
    Finished,
    /// The viewer requested a permitted skip.
    Skipped,
    /// A staff request stopped playback.
    Stopped,
    /// This connection closed, including a switch to another backend.
    Disconnected,
    /// The viewer died or respawned.
    Death,
    /// The viewer left the world.
    Transfer,
    /// Another scene took over the same viewer.
    Replaced,
    /// The installed release changed or the pack became unavailable.
    Reload,
    /// Another subsystem took over the camera or removed its target.
    TargetLost,
    /// A delivery failed or a destination never arrived.
    Failed,
}

/// A rejected start, invalid release or failed cue.
#[derive(Debug, thiserror::Error)]
pub enum SceneError {
    /// The session is no longer ready for play.
    #[error("The viewer is not in this world.")]
    Offline,
    /// A referenced scene is absent.
    #[error("The scene is not in the active release.")]
    Unknown,
    /// The viewer has not applied the release.
    #[error("The viewer needs the server resource pack.")]
    Pack,
    /// A different camera owner has priority.
    #[error("The viewer already has another camera.")]
    Camera,
    /// The scene cannot be played by the pinned client.
    #[error("Invalid scene: {0}")]
    Invalid(&'static str),
    /// A destination failed to load.
    #[error("The camera destination did not load in time.")]
    Timeout,
    /// A game event could not be queued within the wait limit.
    #[error("The scene event queue stayed full or closed.")]
    EventQueue,
    /// A client packet could not be queued.
    #[error("The viewer could not receive the scene.")]
    Delivery,
    /// Actor playback failed.
    #[error(transparent)]
    Actor(#[from] ActorError),
    /// Sound playback failed.
    #[error(transparent)]
    Sound(#[from] SoundDeliveryError),
}

struct Catalog {
    content: SceneContent,
    scenes: BTreeMap<ContentId, Arc<Scene>>,
    starts: BTreeMap<ContentId, atoll_content::SceneStarts>,
}

/// Scenes of the next release, checked away from the tick.
pub struct PreparedScenes(Catalog);

impl PreparedScenes {
    /// `heard` are the sounds of the same release. Its sound handle still
    /// plays the previous ones until the switch.
    pub fn new(content: SceneContent, heard: &SoundRegistry) -> Result<Self, SceneError> {
        Catalog::with_sounds(content, Some(heard)).map(Self)
    }
}

impl Catalog {
    fn new(content: SceneContent) -> Result<Self, SceneError> {
        let heard = content.sounds.as_ref().map(Sounds::registry);
        Self::with_sounds(content, heard.as_deref())
    }

    fn with_sounds(
        mut content: SceneContent,
        heard: Option<&SoundRegistry>,
    ) -> Result<Self, SceneError> {
        let mut scenes = BTreeMap::new();
        let mut keys = BTreeMap::new();
        for (id, (key, mut scene)) in std::mem::take(&mut content.scenes) {
            // Older registries could contain arbitrary text. Preserve the cue
            // times for validation but never send a partial NBT component.
            for track in &mut scene.tracks {
                if let Track::Particle { cues } = track {
                    for cue in cues {
                        if cue.value.count > atoll_content::MAX_SCENE_PARTICLES {
                            tracing::warn!(scene = %id, tick = cue.tick, count = cue.value.count,
                                "Clamped oversized scene particle burst");
                            cue.value.count = atoll_content::MAX_SCENE_PARTICLES;
                        }
                    }
                }
                if let Track::Text { cues } = track {
                    for cue in cues {
                        if !Scene::title_fits(&cue.value)
                            || cue
                                .value
                                .iter()
                                .filter_map(|s| s.font)
                                .filter_map(|id| content.fonts.get(&id))
                                .any(|font| font.len() > 256)
                        {
                            tracing::warn!(scene = %id, tick = cue.tick, "Skipped oversized scene title");
                            cue.value.clear();
                        }
                    }
                }
            }
            if keys.insert(key, id).is_some() || !scene.analyze().1.is_empty() {
                return Err(SceneError::Invalid("check the scene key and tracks"));
            }
            for track in &scene.tracks {
                match track {
                    Track::Actor { actor, cues } => {
                        let spec = actor_spec(&content, actor)?;
                        if !cues
                            .iter()
                            .all(|cue| spec.clips.iter().any(|clip| clip.name == cue.value))
                        {
                            return Err(SceneError::Invalid("missing actor clip"));
                        }
                    }
                    Track::Particle { cues } => {
                        for cue in cues {
                            presentation::particle(&cue.value)?;
                        }
                    }
                    Track::Display { cues } => {
                        for piece in cues.iter().flat_map(|cue| &cue.value) {
                            if let atoll_content::SceneDisplay::Block { block, .. } = piece
                                && crate::game_block_state(block.as_str()).is_none()
                            {
                                return Err(SceneError::Invalid("unknown display block"));
                            }
                        }
                    }
                    Track::Sound { cues } => {
                        if !cues
                            .iter()
                            .all(|cue| heard.is_some_and(|s| s.sound(cue.value).is_some()))
                        {
                            return Err(SceneError::Invalid("missing sound"));
                        }
                    }
                    Track::Text { cues } => {
                        for cue in cues {
                            presentation::text(&content, &cue.value)?;
                        }
                    }
                    _ => {}
                }
            }
            scenes.insert(id, Arc::new(scene));
        }
        let starts: BTreeMap<_, _> = scenes
            .iter()
            .filter_map(|(&id, scene)| Some((id, scene.starts.clone()?)))
            .collect();
        if starts.len() > atoll_content::MAX_AUTOMATIC_SCENES {
            return Err(SceneError::Invalid(
                "a release can have up to 32 automatic scenes",
            ));
        }
        Ok(Self {
            content,
            scenes,
            starts,
        })
    }

    fn ready(&self, server: &Server, viewer: &Player) -> bool {
        self.content.release.is_none_or(|id| {
            crate::packs::on_connection(server, viewer)
                .is_some_and(|gate| crate::packs::usable(&gate, id))
        })
    }
}

fn actor_spec<'a>(
    content: &'a SceneContent,
    actor: &SceneActor,
) -> Result<&'a ActorSpec, SceneError> {
    let (SceneActor::Mob(id) | SceneActor::Rig(id)) = actor else {
        return Err(SceneError::Invalid("use a rig or a mob for an actor clip"));
    };
    content
        .actors
        .get(id)
        .ok_or(SceneError::Invalid("missing actor"))
}

pub(crate) struct Runtime {
    actors: Actors,
    arena: Option<Weak<Arena>>,
    services: crate::arena::presentation::Services,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    tick: u64,
    catalog: Option<Arc<Catalog>>,
    playing: BTreeMap<Uuid, Playback>,
    starts: starts::Scheduler,
}

struct Playback {
    // The timeline can pause for missing chunks. The automatic limit cannot.
    automatic_until: Option<u64>,
    owner: Uuid,
    player: Arc<Player>,
    world: Uuid,
    origin: [f64; 3],
    catalog: Arc<Catalog>,
    timeline: Timeline,
    frame: Arc<AtomicU32>,
    camera: camera::Camera,
    displays: displays::Displays,
    title: presentation::Title,
    actors: BTreeMap<usize, ActorId>,
    sounds: Vec<PlaybackId>,
    event_wait: Option<u64>,
}

impl RunningEngine {
    /// Atomically replace scene resources. A rejected release leaves all
    /// existing playbacks intact. Event handlers are installed only once.
    pub fn install_scenes(&self, content: SceneContent) -> Result<(), SceneError> {
        let catalog = Arc::new(Catalog::new(content)?);
        let runtime = self.scene_runtime(Some(&catalog));
        let mut state = runtime.state();
        state.end_all(runtime, SceneEnd::Reload);
        state.catalog = Some(catalog);
        Ok(())
    }

    fn scene_runtime(&self, catalog: Option<&Catalog>) -> &Arc<Runtime> {
        let runtime = self.scenes.get_or_init(|| {
            let services = match &self.arena {
                Some(arena) => arena.presentation.clone(),
                None => {
                    let services = crate::arena::presentation::Services::default();
                    services.listen_for_preferences(&self.server);
                    services.set_items(Arc::downgrade(&self.items));
                    services
                }
            };
            let runtime = Arc::new(Runtime {
                actors: self.actors(),
                services,
                arena: self.arena.as_ref().map(Arc::downgrade),
                state: Mutex::default(),
            });
            hooks::install(&self.server, &runtime);
            runtime
        });
        if catalog.is_some_and(|c| !c.content.actors.is_empty()) {
            runtime.actors.install(&self.server);
        }
        runtime
    }

    /// Two steps of one content boundary. Run the first before any other
    /// runtime switches: it ends every scene with the content it started with
    /// and gives each viewer camera, title and sound back. Run the second
    /// after the last one. No scene starts in between.
    ///
    /// With `same_build` both releases have the same Java build and so the
    /// same scenes, models, sounds and fonts. Then every scene plays on.
    pub fn switch_scenes(
        &self,
        next: Option<PreparedScenes>,
        same_build: bool,
    ) -> (
        impl FnOnce() + Send + 'static,
        impl FnOnce() + Send + 'static,
    ) {
        let next = next.map(|PreparedScenes(catalog)| Arc::new(catalog));
        let runtime = match &next {
            Some(catalog) => Some(self.scene_runtime(Some(catalog)).clone()),
            None => self.scenes.get().cloned(),
        };
        let ending = runtime.clone();
        (
            move || {
                if let Some(runtime) = ending.filter(|_| !same_build) {
                    let mut state = runtime.state();
                    state.catalog = None;
                    state.end_all(&runtime, SceneEnd::Reload);
                }
            },
            move || {
                if let Some(runtime) = runtime {
                    runtime.state().catalog = next;
                }
            },
        )
    }

    /// Recheck a queued signal at guest dispatch without retaining the engine.
    pub fn scene_event_check(
        &self,
    ) -> impl Fn(&SceneEvent) -> bool + Clone + Send + Sync + 'static + use<> {
        let server = Arc::downgrade(&self.server);
        let arena = self.arena.as_ref().map(Arc::downgrade);
        move |event| {
            let Some(server) = server.upgrade() else {
                return false;
            };
            let Some(player) = server.get_player_by_uuid(event.player.0) else {
                return false;
            };
            player.entity_id() == event.entity_id
                && connected(&player)
                && server.permission_manager.has_permission(
                    &event.player.0,
                    EMIT_PERMISSION,
                    player.permission_lvl.load(),
                )
                && arena
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .and_then(|arena| arena.match_round(player.world().uuid))
                    == Some((event.slot, event.resets))
        }
    }

    /// Start at the viewer's current feet on the next tick. A rejected
    /// request leaves their previous scene running.
    pub fn play_scene(&self, viewer: Uuid, scene: ContentId) -> Result<(), SceneError> {
        let runtime = self.scenes.get().ok_or(SceneError::Unknown)?;
        runtime.state().play(runtime, &self.server, viewer, scene)
    }

    /// Stop the viewer's current scene, returning true only for the first stop.
    pub fn stop_scene(&self, viewer: Uuid) -> bool {
        self.scenes
            .get()
            .is_some_and(|runtime| runtime.state().end(runtime, viewer, SceneEnd::Stopped))
    }

    /// End every playback at a content boundary and report how many ended.
    /// A reload also retires the old catalog until a replacement is installed.
    pub fn end_scenes(&self, reason: SceneEnd) -> usize {
        let Some(runtime) = self.scenes.get() else {
            return 0;
        };
        let mut state = runtime.state();
        if reason == SceneEnd::Reload {
            state.catalog = None;
        }
        state.end_all(runtime, reason)
    }

    /// End the playbacks in the world of one match, for example because its
    /// game was replaced, and report how many ended. The scenes stay installed.
    pub fn end_match_scenes(&self, id: MatchId, reason: SceneEnd) -> usize {
        let Some((runtime, world)) = self.scenes.get().zip(
            self.arena
                .as_ref()
                .and_then(|arena| arena.world(id).ok())
                .map(|world| world.uuid),
        ) else {
            return 0;
        };
        runtime.state().end_in(runtime, world, reason)
    }

    /// Number of live timelines, including those waiting for chunks.
    pub fn active_scenes(&self) -> usize {
        self.scenes
            .get()
            .map_or(0, |runtime| runtime.state().playing.len())
    }
}

impl State {
    fn play(
        &mut self,
        runtime: &Runtime,
        server: &Server,
        id: Uuid,
        scene: ContentId,
    ) -> Result<(), SceneError> {
        let player = server
            .get_player_by_uuid(id)
            .filter(|p| {
                connected(p) && p.has_client_loaded() && !p.living_entity.is_dead_or_dying()
            })
            .ok_or(SceneError::Offline)?;
        self.begin(runtime, server, player, scene, false)
    }

    fn begin(
        &mut self,
        runtime: &Runtime,
        server: &Server,
        player: Arc<Player>,
        scene: ContentId,
        automatic: bool,
    ) -> Result<(), SceneError> {
        let id = player.gameprofile.id;
        let catalog = self.catalog.clone().ok_or(SceneError::Unknown)?;
        let scene = catalog
            .scenes
            .get(&scene)
            .cloned()
            .ok_or(SceneError::Unknown)?;
        if !catalog.ready(server, &player) {
            return Err(SceneError::Pack);
        }
        if player.is_observing()
            || player.camera_target_id.load().is_some_and(|target| {
                !self.playing.get(&id).is_some_and(|old| {
                    Arc::ptr_eq(&old.player, &player) && old.camera.attached() == Some(target)
                })
            })
        {
            return Err(SceneError::Camera);
        }
        self.end(runtime, id, SceneEnd::Replaced);
        let pos = player.position();
        self.playing.insert(
            id,
            Playback {
                automatic_until: automatic
                    .then_some(self.tick + 1 + u64::from(atoll_content::MAX_AUTOMATIC_SCENE_TICKS)),
                owner: Uuid::new_v4(),
                world: player.world().uuid,
                origin: scene
                    .origin
                    .map_or([pos.x, pos.y, pos.z], |p| p.map(f64::from)),
                player,
                catalog,
                timeline: Timeline::new(scene, self.tick + 1),
                frame: Arc::default(),
                camera: camera::Camera::default(),
                displays: displays::Displays::default(),
                title: presentation::Title::default(),
                actors: BTreeMap::new(),
                sounds: Vec::new(),
                event_wait: None,
            },
        );
        Ok(())
    }

    fn end(&mut self, runtime: &Runtime, viewer: Uuid, reason: SceneEnd) -> bool {
        let Some(playback) = self.playing.remove(&viewer) else {
            return false;
        };
        self.finish_playback(runtime, playback, reason);
        true
    }

    fn finish_playback(&mut self, runtime: &Runtime, playback: Playback, reason: SceneEnd) {
        if playback.automatic_until.is_some() {
            self.starts.rest(playback.player.gameprofile.id, self.tick);
        }
        playback.release(runtime, reason);
    }

    fn end_in(&mut self, runtime: &Runtime, world: Uuid, reason: SceneEnd) -> usize {
        let viewers: Vec<_> = self
            .playing
            .iter()
            .filter(|(_, playback)| playback.world == world)
            .map(|(viewer, _)| *viewer)
            .collect();
        viewers
            .into_iter()
            .filter(|viewer| self.end(runtime, *viewer, reason))
            .count()
    }

    fn end_all(&mut self, runtime: &Runtime, reason: SceneEnd) -> usize {
        if reason == SceneEnd::Reload {
            self.starts.reloaded();
        }
        let playing = std::mem::take(&mut self.playing);
        let count = playing.len();
        for playback in playing.into_values() {
            self.finish_playback(runtime, playback, reason);
        }
        count
    }
}

impl Runtime {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tick(&self, server: &Server) {
        let (now, viewers) = {
            let mut state = self.state();
            state.tick += 1;
            state.start_due(self, server);
            let viewers: Vec<_> = state.playing.iter().map(|(id, p)| (*id, p.owner)).collect();
            (state.tick, viewers)
        };
        for (viewer, owner) in viewers {
            while self.step(server, now, viewer, owner) {}
        }
    }

    fn step(&self, server: &Server, now: u64, viewer: Uuid, owner: Uuid) -> bool {
        let mut state = self.state();
        let Some(p) = state.playing.get_mut(&viewer).filter(|p| p.owner == owner) else {
            return false;
        };
        let reason = if p.automatic_until.is_some() && !self.services.pictures_enabled(&p.player) {
            SceneEnd::Skipped
        } else if p.automatic_until.is_some_and(|end| now >= end)
            && p.timeline.elapsed(now) < atoll_content::MAX_AUTOMATIC_SCENE_TICKS
        {
            SceneEnd::Failed
        } else if let Some(reason) = p.interrupted(server) {
            reason
        } else {
            p.title.expire(&p.player, p.owner, &p.catalog.content, now);
            let cue = p.timeline.peek(now);
            p.frame.store(p.timeline.elapsed(now), Relaxed);
            let Some(cue) = cue else {
                if !p.timeline.finished(now) {
                    return false;
                }
                state.end(self, viewer, SceneEnd::Finished);
                return false;
            };
            match p.apply(self, server, now, cue) {
                Ok(true) => {
                    p.event_wait = None;
                    p.timeline.commit();
                    return true;
                }
                Ok(false) if p.automatic_until.is_some_and(|end| now >= end) => SceneEnd::Failed,
                Ok(false) => {
                    p.timeline.delay(now);
                    return false;
                }
                Err(error) => {
                    tracing::warn!(%error, "Scene cue failed");
                    SceneEnd::Failed
                }
            }
        };
        state.end(self, viewer, reason);
        false
    }
}

pub(crate) fn connected(player: &Player) -> bool {
    if let Some(client) = player.client.bedrock() {
        return !client.is_closed();
    }
    player.client.java().is_some_and(|java| {
        !java.is_closed() && java.connection_state.load() == ConnectionState::Play
    })
}

// Wait at most five seconds at 20 TPS. Never block the engine tick on a guest.
fn enqueue_event(
    events: &mpsc::Sender<SceneEvent>,
    event: SceneEvent,
    waiting: &mut Option<u64>,
    now: u64,
) -> Result<bool, SceneError> {
    if waiting.is_some_and(|start| now.saturating_sub(start) >= 100) {
        return Err(SceneError::EventQueue);
    }
    match events.try_send(event) {
        Ok(()) => Ok(true),
        Err(mpsc::error::TrySendError::Full(_)) => {
            waiting.get_or_insert(now);
            Ok(false)
        }
        Err(mpsc::error::TrySendError::Closed(_)) => Err(SceneError::EventQueue),
    }
}

impl Playback {
    fn interrupted(&self, server: &Server) -> Option<SceneEnd> {
        let viewer = self.player.gameprofile.id;
        if !connected(&self.player)
            || !server
                .get_player_by_uuid(viewer)
                .is_some_and(|p| Arc::ptr_eq(&p, &self.player))
        {
            return Some(SceneEnd::Disconnected);
        }
        if self.player.world().uuid != self.world {
            return Some(SceneEnd::Transfer);
        }
        if self.player.living_entity.is_dead_or_dying() || !self.player.has_client_loaded() {
            return Some(SceneEnd::Death);
        }
        if self.player.is_observing()
            || self.player.camera_target_id.load() != self.camera.attached()
        {
            return Some(SceneEnd::TargetLost);
        }
        (!self.catalog.ready(server, &self.player)).then_some(SceneEnd::Reload)
    }

    // A delayed camera or full event queue retries just this cue. Earlier
    // commits stay committed, including cues from this same tick.
    fn apply(
        &mut self,
        runtime: &Runtime,
        server: &Server,
        now: u64,
        cue: SceneCue,
    ) -> Result<bool, SceneError> {
        let content = &self.catalog.content;
        let viewer = PlayerId(self.player.gameprofile.id);
        match cue.action {
            Action::Camera {
                from,
                to,
                duration_ticks,
            } => {
                return self.camera.move_to(
                    &self.player,
                    self.origin,
                    now,
                    &from,
                    &to,
                    duration_ticks,
                );
            }
            Action::Actor { actor, clip } => {
                let id = match self.actors.entry(cue.track) {
                    Entry::Occupied(entry) => *entry.get(),
                    Entry::Vacant(entry) => {
                        let mut spec = actor_spec(content, &actor)?.clone();
                        spec.world = Some(self.world);
                        spec.position = self.origin;
                        spec.audience = Audience::Player(viewer);
                        spec.release = content.release;
                        spec.hitboxes.clear();
                        // Clip markers must not escape via global subscriptions.
                        spec.events.clear();
                        *entry.insert(runtime.actors.spawn_in_scene(
                            spec,
                            &self.player,
                            self.frame.clone(),
                        )?)
                    }
                };
                runtime.actors.play(id, &clip)?;
            }
            Action::Sound(id) => {
                let sounds = content
                    .sounds
                    .as_ref()
                    .ok_or(SceneError::Invalid("missing sound runtime"))?;
                let request = SoundRequest::new(id, SoundChannel::Records);
                if let Some(id) = sounds.play_in_scene(&self.player, &request)? {
                    self.sounds.push(id);
                }
            }
            Action::Particle(burst) => presentation::burst(&self.player, self.origin, &burst)?,
            Action::Display(pieces) => {
                self.displays
                    .show(&self.player, &runtime.services, self.origin, &pieces)?;
            }
            Action::Text(text) if text.is_empty() => {}
            Action::Text(text) => self.title.show(&self.player, self.owner, content, &text)?,
            Action::Fade(fade) => self.title.fade(&self.player, self.owner, now, fade)?,
            Action::Event(name) => {
                if let Some(events) = &content.events
                    && server.permission_manager.has_permission(
                        &viewer.0,
                        EMIT_PERMISSION,
                        self.player.permission_lvl.load(),
                    )
                    && let Some(arena) = runtime.arena.as_ref().and_then(Weak::upgrade)
                    && let Some((slot, resets)) = arena.match_round(self.world)
                {
                    return enqueue_event(
                        events,
                        SceneEvent {
                            player: viewer,
                            slot,
                            resets,
                            entity_id: self.player.entity_id(),
                            name,
                        },
                        &mut self.event_wait,
                        now,
                    );
                }
            }
        }
        Ok(true)
    }

    fn release(mut self, runtime: &Runtime, reason: SceneEnd) {
        self.timeline.cancel();
        self.camera.release(&self.player);
        self.displays.release(&self.player);
        for id in self.actors.into_values() {
            runtime.actors.remove(id);
        }
        let content = &self.catalog.content;
        if let Some(sounds) = &content.sounds {
            sounds.end_owned_audio(&self.player, self.sounds);
        }
        self.title.release(&self.player, self.owner, content);
        tracing::debug!(?reason, "Scene ended");
    }
}

#[cfg(test)]
pub(crate) mod tests;
