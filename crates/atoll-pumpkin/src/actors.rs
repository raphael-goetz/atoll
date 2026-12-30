//! Rigged actors drawn as Java item displays or a single Bedrock model.
//!
//! An actor exists only on the server. Its displays are never engine entities
//! and are never saved: each viewer is paired individually with spawn,
//! metadata and removal packets, so a private actor sends nothing to anyone
//! outside its audience. Pose evaluation, diffing, interest ranges and
//! interpolation windows come from [`atoll_model::rig`], and clips, blending,
//! transitions and markers from [`atoll_model::animation`], the same code that
//! drives Studio previews. This module only gathers viewers, steps each actor
//! once per tick at the tick boundary and encodes the planned changes.

pub(crate) mod bedrock;
mod creature;
mod driver;
mod hitboxes;
mod wire;

use std::{
    cell::OnceCell,
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use atoll_model::{
    AnimationClip,
    animation::{AnimationError, EventPayload, Parameter, TimedEvent},
    rig::{
        Affine, Audience, DisplayChange, DisplayOptions, Easing, HitboxShape, Hitboxes, Motion,
        Relevance, Rig, RigError, RigInstance, TickPlan, Tracking, Viewer, ViewerId, ViewerIndex,
        WorldId,
    },
};
use atoll_observe::{Counter, Gauge, MetricError, Registry};
use atoll_types::{ContentId, PlayerId, ReleaseId};
use bytes::Bytes;
use pumpkin_core::{
    entity::player::Player,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::server_tick_end::ServerTickEndEvent,
    },
    server::Server,
};
use pumpkin_protocol::ConnectionState;
use pumpkin_util::math::vector2::Vector2;
use uuid::Uuid;

use crate::RunningEngine;
use creature::Creature;
pub(crate) use creature::Reaction;
use driver::{Driver, Program, Request};
use hitboxes::{Children, Click, Clicks};

pub use atoll_model::rig::{ActorId, Interaction};
pub use hitboxes::{ActorHit, HitboxEvent, HitboxId, HitboxListener, MAX_CLICKS};
pub(crate) use hitboxes::{sight, viewer_id};
pub(crate) use wire::{
    Entries, encode, interaction, position, remove, spawn_stack, update_stack, update_transform,
};

/// Clip time advanced per server tick, independent of tick jitter.
pub const TICK: Duration = Duration::from_millis(50);
/// Live actors per engine. Each one costs a clock and a planner baseline.
pub const MAX_ACTORS: usize = 4096;

/// A released, rigged model to place in a world of the instance.
#[derive(Clone)]
pub struct ActorSpec {
    /// Released model and the turn already baked into its display graph.
    /// Furniture rotates its authored boxes but keeps solid cells world-aligned.
    pub model: Option<(ContentId, f64)>,
    /// Display graph from the release's pack manifest.
    pub rig: Arc<Rig>,
    /// Clips imported from the same model revision.
    pub clips: Vec<AnimationClip>,
    /// Markers by clip name, in clip-local seconds.
    pub events: BTreeMap<String, Vec<TimedEvent>>,
    /// Time remapping by clip name. Unlisted clips are linear.
    pub easing: BTreeMap<String, Easing>,
    /// Cross-fade between clips and back to the bind pose.
    pub blend: Duration,
    /// UUID of the world. `None` is the instance's default world.
    pub world: Option<Uuid>,
    /// Anchor in world blocks.
    pub position: [f64; 3],
    /// Turn about the vertical axis in degrees, counterclockwise from above.
    pub yaw: f64,
    /// Who may see the actor. Party audiences need party data the engine
    /// does not have and are rejected.
    pub audience: Audience,
    /// Pairing range and distant cadence.
    pub tracking: Tracking,
    /// Client render settings shared by all displays.
    pub display: DisplayOptions,
    /// Withhold the displays until a viewer has applied this release's packs.
    pub release: Option<ReleaseId>,
    /// Clickable boxes, resolved with [`HitboxShape::resolve`]. They exist
    /// for a viewer as long as the displays do. A rig without a visible bone
    /// can be clicked as well.
    pub hitboxes: Vec<HitboxShape>,
    /// Permission node a player needs to click the actor. `None` lets every
    /// player in the audience click it.
    pub permission: Option<String>,
}

impl ActorSpec {
    /// A public actor with the default ranges, a 200 ms blend and no markers.
    pub fn new(rig: Arc<Rig>, clips: Vec<AnimationClip>, position: [f64; 3]) -> Self {
        Self {
            model: None,
            rig,
            clips,
            events: BTreeMap::new(),
            easing: BTreeMap::new(),
            blend: Duration::from_millis(200),
            world: None,
            position,
            yaw: 0.,
            audience: Audience::Public,
            tracking: Tracking::default(),
            display: DisplayOptions::default(),
            release: None,
            hitboxes: Vec::new(),
            permission: None,
        }
    }
}

/// A request the actor runtime refused.
#[derive(Debug, thiserror::Error)]
pub enum ActorError {
    /// No live actor has this ID.
    #[error("unknown actor")]
    UnknownActor,
    /// The actor's model has no clip with this name.
    #[error("unknown clip")]
    UnknownClip,
    /// The engine already runs [`MAX_ACTORS`] actors.
    #[error("too many actors")]
    Full,
    /// The instance stopped or has no world.
    #[error("engine stopped")]
    Stopped,
    /// Invalid spawn settings, such as a non-finite position.
    #[error("invalid actor: {0}")]
    Invalid(&'static str),
    /// The clips, markers or graph failed validation.
    #[error(transparent)]
    Animation(#[from] AnimationError),
    /// The rig cannot be posed.
    #[error(transparent)]
    Rig(#[from] RigError),
}

/// One marker crossing, delivered once at the tick boundary that crossed it.
#[derive(Clone, Debug, PartialEq)]
pub struct ActorEvent {
    /// Owning actor.
    pub actor: ActorId,
    /// Runtime tick that crossed the marker, counted from the first actor.
    pub tick: u64,
    /// Absolute playback time of the crossing.
    pub time: Duration,
    /// Contributing layer.
    pub layer: String,
    /// State owning the clock, including an outgoing state during a fade.
    pub state: String,
    /// Source clip.
    pub clip: String,
    /// Inert reference. Subscribers authorize and perform any effect.
    pub payload: EventPayload,
}

/// Subscription callback. Runs on the ticker after the tick's packets are
/// queued and outside the runtime lock, so it may call back into [`Actors`].
/// Keep it short: it delays the next tick.
pub type Listener = Arc<dyn Fn(&ActorEvent) + Send + Sync>;

/// Dropping the handle ends the subscription.
#[must_use = "dropping the subscription unsubscribes"]
pub struct Subscription {
    id: u64,
    inner: Weak<Inner>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            lock(&inner.listeners).retain(|(id, _)| *id != self.id);
            lock(&inner.hitbox_listeners).retain(|(id, _)| *id != self.id);
        }
    }
}

/// Work since the engine started. The first three describe the last tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActorStats {
    /// Live actors.
    pub actors: u64,
    /// Visible bones across live actors, one display each per paired viewer.
    pub bones: u64,
    /// Displays currently paired, summed over viewers.
    pub displays: u64,
    /// Actors spawned.
    pub spawned: u64,
    /// Display spawns sent, one per bone and viewer.
    pub display_spawns: u64,
    /// Changed display transforms sent, one per bone and viewer.
    pub updates: u64,
    /// Display removals sent, one per bone and viewer.
    pub removals: u64,
    /// Clientbound packets queued, including bundle delimiters.
    pub packets: u64,
    /// Per-viewer tick bundles.
    pub bundles: u64,
    /// Marker crossings delivered to subscribers.
    pub events: u64,
    /// Tick boundaries with at least one actor. An instance without actors
    /// does no actor work at all.
    pub ticks: u64,
    /// Hitbox poses recorded, one per tick and actor with hitboxes and viewers.
    pub hitbox_poses: u64,
    /// Interaction entities sent, one per box and viewer.
    pub hitbox_spawns: u64,
    /// Interaction entities withdrawn, one per box and viewer.
    pub hitbox_removals: u64,
    /// Position and size packets for moved boxes, counted per viewer.
    pub hitbox_updates: u64,
    /// Accepted clicks.
    pub hits: u64,
    /// Clicks on a live hitbox ID that had no effect.
    pub refused: u64,
    /// Clicks that met no box within reach at their first boundary and were
    /// kept for a second one. Each also counts as accepted or refused later.
    pub kept: u64,
}

const GAUGES: usize = 3;
const TOTALS: usize = 18;

#[derive(Clone, Copy)]
enum Total {
    Actors,
    Bones,
    Displays,
    Spawned,
    DisplaySpawns,
    Updates,
    Removals,
    Packets,
    Bundles,
    Events,
    Ticks,
    HitboxPoses,
    HitboxSpawns,
    HitboxRemovals,
    HitboxUpdates,
    Hits,
    Refused,
    Kept,
}

/// Engine metrics in the tick registry, mirrored for [`Actors::stats`].
struct Metrics {
    gauges: [Gauge; GAUGES],
    counters: [Counter; TOTALS - GAUGES],
    values: [AtomicU64; TOTALS],
}

impl Metrics {
    fn register(registry: &mut Registry) -> Result<Self, MetricError> {
        Ok(Self {
            gauges: [
                registry.gauge("atoll_actors")?,
                registry.gauge("atoll_actor_bones")?,
                registry.gauge("atoll_actor_displays")?,
            ],
            counters: [
                registry.counter("atoll_actors_spawned_total")?,
                registry.counter("atoll_actor_display_spawns_total")?,
                registry.counter("atoll_actor_display_updates_total")?,
                registry.counter("atoll_actor_display_removals_total")?,
                registry.counter("atoll_actor_packets_total")?,
                registry.counter("atoll_actor_bundles_total")?,
                registry.counter("atoll_actor_events_total")?,
                registry.counter("atoll_actor_ticks_total")?,
                registry.counter("atoll_actor_hitbox_poses_total")?,
                registry.counter("atoll_actor_hitbox_spawns_total")?,
                registry.counter("atoll_actor_hitbox_removals_total")?,
                registry.counter("atoll_actor_hitbox_updates_total")?,
                registry.counter("atoll_actor_hits_total")?,
                registry.counter("atoll_actor_hits_refused_total")?,
                registry.counter("atoll_actor_clicks_kept_total")?,
            ],
            values: Default::default(),
        })
    }

    fn add(&self, total: Total, amount: u64) {
        let index = total as usize;
        if amount == 0 || index < GAUGES {
            return;
        }
        self.values[index].fetch_add(amount, Relaxed);
        self.counters[index - GAUGES].increment(amount);
    }

    fn set(&self, total: Total, value: u64) {
        let index = total as usize;
        if index < GAUGES {
            self.values[index].store(value, Relaxed);
            self.gauges[index].set(value as f64);
        }
    }

    fn get(&self, total: Total) -> u64 {
        self.values[total as usize].load(Relaxed)
    }
}

/// A scene's clock stops while its camera waits for a destination. Bind
/// the cast to the connection that started it, even across a fast rejoin.
struct SceneClock {
    session: ViewerId,
    frame: Arc<AtomicU32>,
    sampled: u32,
}

impl SceneClock {
    fn advance(&mut self) -> Duration {
        let frame = self.frame.load(Relaxed);
        let ticks = frame.saturating_sub(self.sampled);
        self.sampled = frame;
        TICK * ticks
    }
}

struct Actor {
    creature: Option<Box<Creature>>,
    model: Option<(ContentId, f64)>,
    yaw: f64,
    instance: RigInstance,
    clock: Driver,
    scene: Option<SceneClock>,
    program: Arc<Program>,
    chunk: Vector2<i32>,
    /// Keep a new anchor through the next distant sampling window.
    travel_until: u64,
    release: Option<ReleaseId>,
    /// Entity ID and UUID per display node, shared by all viewers.
    entities: BTreeMap<usize, (i32, Uuid)>,
    /// Interaction entities, absent for an actor without hitboxes.
    children: Option<Children>,
    /// Displays currently paired across viewers.
    paired: u64,
    /// Only the last requested destination before the tick takes effect.
    pending: Option<(String, Parameter)>,
    /// Destination state on the base layer after the last step.
    state: String,
    removing: bool,
}

#[derive(Default)]
struct State {
    next: u64,
    tick: u64,
    actors: BTreeMap<ActorId, Actor>,
    worlds: BTreeMap<Uuid, WorldId>,
    /// Actor behind each interaction entity ID. An ID leaves with its actor.
    targets: BTreeMap<i32, ActorId>,
    clicks: Vec<Click>,
}

impl State {
    fn world(&mut self, uuid: Uuid) -> WorldId {
        let next = WorldId(self.worlds.len() as u64);
        *self.worlds.entry(uuid).or_insert(next)
    }
}

struct Inner {
    server: OnceLock<Weak<Server>>,
    state: Mutex<State>,
    listeners: Mutex<Vec<(u64, Listener)>>,
    hitbox_listeners: Mutex<Vec<(u64, HitboxListener)>>,
    next_listener: AtomicU64,
    installed: OnceLock<()>,
    clicks_installed: OnceLock<()>,
    metrics: Metrics,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cloneable handle to one engine's actors. Changes take effect at the next
/// tick boundary, where each viewer receives at most one bundle per tick.
#[derive(Clone)]
pub struct Actors {
    inner: Arc<Inner>,
}

impl RunningEngine {
    /// Rigged actors on this instance.
    pub fn actors(&self) -> Actors {
        let actors = self.ticks.actors.clone();
        actors
            .inner
            .server
            .get_or_init(|| Arc::downgrade(&self.server));
        actors
    }
}

impl Actors {
    /// Keep the clocks, entity IDs and hitboxes of unchanged rigs. Call at the
    /// content boundary. Only actors bound to the previous release follow it.
    pub fn repin(&self, previous: ReleaseId, next: ReleaseId) {
        for actor in lock(&self.inner.state).actors.values_mut() {
            if actor.release == Some(previous) {
                actor.release = Some(next);
            }
        }
    }

    pub(crate) fn new(registry: &mut Registry) -> Result<Self, MetricError> {
        Ok(Self {
            inner: Arc::new(Inner {
                server: OnceLock::new(),
                state: Mutex::default(),
                listeners: Mutex::default(),
                hitbox_listeners: Mutex::default(),
                next_listener: AtomicU64::new(1),
                installed: OnceLock::new(),
                clicks_installed: OnceLock::new(),
                metrics: Metrics::register(registry)?,
            }),
        })
    }

    /// Place an actor in the bind pose. Viewers pair on the next tick.
    pub fn spawn(&self, spec: ActorSpec) -> Result<ActorId, ActorError> {
        self.spawn_inner(spec, None, None)
    }

    pub(crate) fn spawn_in_scene(
        &self,
        spec: ActorSpec,
        viewer: &Player,
        frame: Arc<AtomicU32>,
    ) -> Result<ActorId, ActorError> {
        let scene = SceneClock {
            session: viewer_id(viewer),
            sampled: frame.load(Relaxed),
            frame,
        };
        self.spawn_inner(spec, Some(scene), None)
    }

    fn spawn_inner(
        &self,
        spec: ActorSpec,
        scene: Option<SceneClock>,
        creature: Option<Box<Creature>>,
    ) -> Result<ActorId, ActorError> {
        spec.tracking.validate()?;
        if !spec.position.iter().all(|v| v.is_finite())
            || !spec.yaw.is_finite()
            || spec.model.is_some_and(|(_, turn)| !turn.is_finite())
        {
            return Err(ActorError::Invalid("non-finite position or facing"));
        }
        if matches!(spec.audience, Audience::Party(_)) {
            return Err(ActorError::Invalid("party audiences are unsupported"));
        }
        let transform = facing(spec.position, spec.yaw);
        // Discover the display nodes once and check the rig can be posed at all.
        let nodes: Vec<usize> = spec
            .rig
            .pose(transform, Motion::Rest)?
            .displays(spec.display)?
            .items()
            .iter()
            .map(|item| item.node)
            .collect();
        let program = Arc::new(Program::new(
            Arc::clone(&spec.rig),
            spec.clips,
            spec.easing,
            spec.events,
            spec.blend,
        )?);
        let server = self
            .inner
            .server
            .get()
            .and_then(Weak::upgrade)
            .ok_or(ActorError::Stopped)?;
        let world = spec
            .world
            .or_else(|| server.worlds.load().first().map(|world| world.uuid))
            .ok_or(ActorError::Stopped)?;
        let clock = Driver::new(Arc::clone(&program))?;
        let mut state = lock(&self.inner.state);
        if state.actors.len() >= MAX_ACTORS {
            return Err(ActorError::Full);
        }
        let count =
            i32::try_from(nodes.len()).map_err(|_| ActorError::Invalid("too many bones"))?;
        let boxes = spec.hitboxes.len();
        let clickable = boxes > 0;
        let actor = ActorId(state.next + 1);
        let world = state.world(world);
        // Validate before reserving IDs, which are never handed back.
        let checked = Hitboxes::new(actor, world, spec.rig.node_count(), spec.hitboxes)?;
        let extra = i32::try_from(boxes).map_err(|_| ActorError::Invalid("too many hitboxes"))?;
        // Engine entities draw from the same counter, so IDs never collide.
        let first = pumpkin_core::entity::Entity::reserve_ids(count + extra);
        let entities = nodes
            .iter()
            .zip(first..)
            .map(|(&node, id)| (node, (id, Uuid::new_v4())))
            .collect();
        state.next += 1;
        let id = actor;
        let children = clickable.then(|| {
            let ids: Vec<(i32, Uuid)> = (first + count..first + count + extra)
                .map(|entity| (entity, Uuid::new_v4()))
                .collect();
            state
                .targets
                .extend(ids.iter().map(|&(entity, _)| (entity, id)));
            Children::new(id, checked, ids, spec.permission)
        });
        let mut instance = RigInstance::new(id, world, spec.rig, transform, spec.audience);
        instance.tracking = spec.tracking;
        instance.options = spec.display;
        instance.clickable = clickable;
        let chunk = chunk_of(spec.position);
        state.actors.insert(
            id,
            Actor {
                creature,
                model: spec.model,
                yaw: spec.yaw,
                instance,
                clock,
                scene,
                program,
                chunk,
                travel_until: 0,
                release: spec.release,
                entities,
                children,
                paired: 0,
                pending: None,
                state: driver::REST.into(),
                removing: false,
            },
        );
        drop(state);
        self.inner.metrics.add(Total::Spawned, 1);
        self.install(&server);
        if clickable {
            self.install_clicks(&server);
        }
        Ok(id)
    }

    /// Cross-fade to a clip on the next tick. Clip loop settings come from the
    /// model. Playing the current clip again leaves it running.
    pub fn play(&self, actor: ActorId, clip: &str) -> Result<(), ActorError> {
        self.input(actor, Some(clip))
    }

    /// Fade back to the bind pose on the next tick.
    pub fn stop(&self, actor: ActorId) -> Result<(), ActorError> {
        self.input(actor, None)
    }

    fn input(&self, actor: ActorId, clip: Option<&str>) -> Result<(), ActorError> {
        let mut state = lock(&self.inner.state);
        let actor = state
            .actors
            .get_mut(&actor)
            .filter(|a| !a.removing)
            .ok_or(ActorError::UnknownActor)?;
        if clip.is_some_and(|name| !actor.program.has_clip(name)) {
            return Err(ActorError::UnknownClip);
        }
        actor.pending = Some(Program::input(clip));
        Ok(())
    }

    /// Move and turn an actor from the next tick on, with the same meaning of
    /// position and yaw as in [`ActorSpec`]. Its hitboxes move along. Viewers
    /// see the way as one smooth motion.
    pub fn place(&self, actor: ActorId, position: [f64; 3], yaw: f64) -> Result<(), ActorError> {
        if !position.iter().all(|v| v.is_finite()) || !yaw.is_finite() {
            return Err(ActorError::Invalid("non-finite position or facing"));
        }
        let mut state = lock(&self.inner.state);
        let tick = state.tick;
        let actor = state
            .actors
            .get_mut(&actor)
            .filter(|a| !a.removing)
            .ok_or(ActorError::UnknownActor)?;
        actor.instance.transform = facing(position, yaw);
        actor.yaw = yaw;
        actor.chunk = chunk_of(position);
        actor.travel_until = tick + u64::from(actor.instance.tracking.far_ticks);
        Ok(())
    }

    /// Unpair every viewer on the next tick and forget the actor. Returns
    /// false if it was unknown or already removed.
    pub fn remove(&self, actor: ActorId) -> bool {
        let mut state = lock(&self.inner.state);
        match state.actors.get_mut(&actor) {
            Some(actor) if !actor.removing => {
                actor.removing = true;
                true
            }
            _ => false,
        }
    }

    /// Live actors in ID order.
    pub fn list(&self) -> Vec<ActorId> {
        let state = lock(&self.inner.state);
        state
            .actors
            .iter()
            .filter(|(_, actor)| !actor.removing)
            .map(|(id, _)| *id)
            .collect()
    }

    pub(crate) fn debug_interactions(
        &self,
        player: &Player,
        mut visit: impl FnMut(&atoll_model::rig::Volume),
    ) {
        let viewer = viewer_id(player);
        let world = player.world().uuid;
        let state = lock(&self.inner.state);
        for actor in state.actors.values() {
            if !actor.removing
                && state.worlds.get(&world) == Some(&actor.instance.world())
                && let Some(children) = &actor.children
            {
                for volume in children.visible(viewer) {
                    visit(volume);
                }
            }
        }
    }

    /// World and position of every live actor.
    #[cfg(test)]
    pub(crate) fn places(&self) -> Vec<(Uuid, [f64; 3])> {
        let state = lock(&self.inner.state);
        let live = state.actors.values().filter(|actor| !actor.removing);
        live.flat_map(|actor| {
            let at = actor.instance.transform.translation;
            let world = actor.instance.world();
            let worlds = state.worlds.iter().filter(move |(_, id)| **id == world);
            worlds.map(move |(uuid, _)| (*uuid, at))
        })
        .collect()
    }

    /// Destination state after the last tick: a clip name, or `None` at rest.
    pub fn state(&self, actor: ActorId) -> Result<Option<String>, ActorError> {
        let state = lock(&self.inner.state);
        let actor = state
            .actors
            .get(&actor)
            .filter(|a| !a.removing)
            .ok_or(ActorError::UnknownActor)?;
        Ok((actor.state != driver::REST).then(|| actor.state.clone()))
    }

    /// Entity IDs of the actor's displays in manifest order, the same for
    /// every viewer.
    pub fn display_entities(&self, actor: ActorId) -> Result<Vec<i32>, ActorError> {
        let state = lock(&self.inner.state);
        let actor = state.actors.get(&actor).ok_or(ActorError::UnknownActor)?;
        Ok(actor.entities.values().map(|(id, _)| *id).collect())
    }

    /// Entity IDs of the actor's hitboxes in spec order, the same for every
    /// viewer. Empty for an actor without hitboxes.
    pub fn hitbox_entities(&self, actor: ActorId) -> Result<Vec<i32>, ActorError> {
        let state = lock(&self.inner.state);
        let actor = state.actors.get(&actor).ok_or(ActorError::UnknownActor)?;
        Ok(actor.children.as_ref().map_or_else(Vec::new, |children| {
            children.entities.iter().map(|&(id, _)| id).collect()
        }))
    }

    /// Receive every later pairing, removal and accepted click of every
    /// actor's hitboxes, once, at the tick boundary. Clicks come first.
    ///
    /// The listener runs on the tick, so the whole instance waits for it. It
    /// must return at once and must not block, lock for long or do I/O. Hand
    /// the event to a bounded queue with a non-blocking send, and decide what
    /// to do when that queue is full.
    pub fn subscribe_hitboxes(&self, listener: HitboxListener) -> Subscription {
        let id = self.inner.next_listener.fetch_add(1, Relaxed);
        lock(&self.inner.hitbox_listeners).push((id, listener));
        Subscription {
            id,
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Receive every later marker crossing of every actor, once, in actor ID
    /// order and then travel order within each tick.
    pub fn subscribe(&self, listener: Listener) -> Subscription {
        let id = self.inner.next_listener.fetch_add(1, Relaxed);
        lock(&self.inner.listeners).push((id, listener));
        Subscription {
            id,
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Current counters, also exported in [`RunningEngine::tick_registry`].
    pub fn stats(&self) -> ActorStats {
        let metrics = &self.inner.metrics;
        ActorStats {
            actors: metrics.get(Total::Actors),
            bones: metrics.get(Total::Bones),
            displays: metrics.get(Total::Displays),
            spawned: metrics.get(Total::Spawned),
            display_spawns: metrics.get(Total::DisplaySpawns),
            updates: metrics.get(Total::Updates),
            removals: metrics.get(Total::Removals),
            packets: metrics.get(Total::Packets),
            bundles: metrics.get(Total::Bundles),
            events: metrics.get(Total::Events),
            ticks: metrics.get(Total::Ticks),
            hitbox_poses: metrics.get(Total::HitboxPoses),
            hitbox_spawns: metrics.get(Total::HitboxSpawns),
            hitbox_removals: metrics.get(Total::HitboxRemovals),
            hitbox_updates: metrics.get(Total::HitboxUpdates),
            hits: metrics.get(Total::Hits),
            refused: metrics.get(Total::Refused),
            kept: metrics.get(Total::Kept),
        }
    }

    // A scene with a cast needs this callback in the very first tick's handler list.
    pub(crate) fn install(&self, server: &Arc<Server>) {
        self.inner.installed.get_or_init(|| {
            server.plugin_manager.register_blocking(
                Arc::new(TickEnd(Arc::downgrade(&self.inner))),
                EventPriority::Normal,
                None,
            );
        });
    }

    // Clicks on unknown entities stay ignored until an actor has hitboxes.
    fn install_clicks(&self, server: &Arc<Server>) {
        self.inner.clicks_installed.get_or_init(|| {
            server.plugin_manager.register_blocking(
                Arc::new(Clicks(Arc::downgrade(&self.inner))),
                EventPriority::Normal,
                None,
            );
        });
    }
}

impl std::fmt::Debug for Actors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Actors")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

fn facing(position: [f64; 3], yaw: f64) -> Affine {
    Affine::trs(position, [0., yaw, 0.], [1.; 3])
}

fn chunk_of([x, _, z]: [f64; 3]) -> Vector2<i32> {
    Vector2::new((x / 16.).floor() as i32, (z / 16.).floor() as i32)
}

struct TickEnd(Weak<Inner>);

impl EventRwHandler<ServerTickEndEvent> for TickEnd {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        if let Some(inner) = self.0.upgrade() {
            inner.tick(server);
        }
        Box::pin(async {})
    }
}

/// Packets for one viewer in this tick. Removals go first.
#[derive(Default)]
struct Queue {
    removed: Vec<i32>,
    hitboxes_removed: Vec<i32>,
    packets: Vec<Bytes>,
    spawns: u64,
    updates: u64,
    hitbox_spawns: u64,
    hitbox_updates: u64,
}

impl Queue {
    // Send removals first, then move each prepared packet directly into
    // the connection. Count a bundle only after its closing delimiter.
    fn emit(
        &mut self,
        delimiter: &Bytes,
        bundles: &mut u64,
        mut send: impl FnMut(Bytes) -> bool,
    ) -> bool {
        let mut first = Vec::new();
        for ids in [&self.removed, &self.hitboxes_removed] {
            first.extend(ids.chunks(wire::MAX_BUNDLE).filter_map(wire::remove));
        }
        let total = first.len() + self.packets.len();
        let mut data = first.into_iter().chain(self.packets.drain(..));
        for start in (0..total).step_by(wire::MAX_BUNDLE) {
            let count = (total - start).min(wire::MAX_BUNDLE);
            let bundled = count > 1;
            if (bundled && !send(delimiter.clone()))
                || !data.by_ref().take(count).all(&mut send)
                || (bundled && !send(delimiter.clone()))
            {
                return false;
            }
            *bundles += u64::from(bundled);
        }
        true
    }
}

struct Session {
    native: Option<Arc<atoll_wire::bedrock::world::resources::Registry>>,
    player: Arc<Player>,
    world: WorldId,
    base: Option<ReleaseId>,
    clicker: OnceCell<([f64; 3], f64)>,
}

impl Session {
    /// Eye position and reach attribute, read once per tick and only when an
    /// actor with hitboxes is paired.
    fn clicker(&self) -> ([f64; 3], f64) {
        *self.clicker.get_or_init(|| {
            let eye = self.player.eye_position();
            let reach = self.player.entity_interaction_range();
            ([eye.x, eye.y, eye.z], reach)
        })
    }
}

impl Inner {
    fn tick(&self, server: &Server) {
        let mut fired = Vec::new();
        let mut touched = Vec::new();
        let mut queues: BTreeMap<ViewerId, Queue> = BTreeMap::new();
        let sessions = {
            let mut state = lock(&self.state);
            if state.actors.is_empty() {
                return;
            }
            state.tick += 1;
            let tick = state.tick;
            self.metrics.add(Total::Ticks, 1);
            let (index, sessions) = viewers(server, &mut state);
            // Before the step: a click refers to what its viewer had.
            self.judge(server, &mut state, &sessions, &mut touched);
            let step = Step {
                tick,
                index: &index,
                sessions: &sessions,
                native: sessions.values().any(|session| session.native.is_some()),
            };
            let mut finished = Vec::new();
            for (&id, actor) in &mut state.actors {
                if actor.creature.as_ref().is_some_and(|c| c.expired(tick)) {
                    actor.removing = true;
                }
                let result = if actor.removing {
                    finished.push(id);
                    Ok((actor.instance.clear(), Vec::new()))
                } else {
                    step.run(actor)
                };
                let plan = match result {
                    Ok((plan, events)) => {
                        fired.extend(events.into_iter().map(|event| ActorEvent {
                            actor: id,
                            tick,
                            time: event.time,
                            layer: event.layer,
                            state: event.state,
                            clip: event.clip,
                            payload: event.payload,
                        }));
                        plan
                    }
                    Err(error) => {
                        tracing::warn!(actor = id.0, %error, "Actor step failed");
                        actor.instance.clear()
                    }
                };
                self.deliver(actor, &plan, &step, &mut queues);
                if let Some(children) = &mut actor.children {
                    children.step(
                        &step,
                        &actor.instance,
                        plan.hitboxes.as_deref().unwrap_or_default(),
                        &mut queues,
                        &mut touched,
                        &self.metrics,
                    );
                }
                if step.native {
                    bedrock::project(actor, &plan, &step, &mut queues);
                }
                actor.react(&sessions, &mut queues);
            }
            for id in finished {
                let children = state.actors.remove(&id).and_then(|actor| actor.children);
                for (entity, _) in children.into_iter().flat_map(|c| c.entities) {
                    state.targets.remove(&entity);
                }
            }
            let bones = state.actors.values().map(|a| a.entities.len() as u64).sum();
            let displays = state.actors.values().map(|a| a.paired).sum();
            self.metrics.set(Total::Actors, state.actors.len() as u64);
            self.metrics.set(Total::Bones, bones);
            self.metrics.set(Total::Displays, displays);
            sessions
        };
        self.flush(queues, &sessions);
        if !touched.is_empty() {
            let listeners: Vec<HitboxListener> = lock(&self.hitbox_listeners)
                .iter()
                .map(|(_, listener)| Arc::clone(listener))
                .collect();
            for event in &touched {
                for listener in &listeners {
                    listener(event);
                }
            }
        }
        if fired.is_empty() {
            return;
        }
        let listeners: Vec<Listener> = lock(&self.listeners)
            .iter()
            .map(|(_, listener)| Arc::clone(listener))
            .collect();
        for event in &fired {
            for listener in &listeners {
                listener(event);
            }
        }
        self.metrics.add(Total::Events, fired.len() as u64);
    }

    // Encode each change once per batch and share the bytes with its viewers.
    fn deliver(
        &self,
        actor: &mut Actor,
        plan: &TickPlan,
        step: &Step<'_>,
        queues: &mut BTreeMap<ViewerId, Queue>,
    ) {
        for batch in &plan.batches {
            let mut java = batch.viewers.iter().filter(|id| step.java(id)).peekable();
            if java.peek().is_none() {
                continue;
            }
            let mut packets = Vec::new();
            let mut removed = Vec::new();
            let (mut spawns, mut updates) = (0, 0);
            for change in &batch.changes {
                match change {
                    DisplayChange::Spawn(display) => {
                        if let Some(&(entity, uuid)) = actor.entities.get(&display.node)
                            && let Some(pair) = wire::spawn(entity, uuid, display)
                        {
                            packets.extend(pair);
                            spawns += 1;
                        }
                    }
                    DisplayChange::Update {
                        display,
                        interpolation,
                    } => {
                        if let Some(&(entity, _)) = actor.entities.get(&display.node)
                            && let Some(packet) = wire::update(entity, display, *interpolation)
                        {
                            packets.push(packet);
                            updates += 1;
                            if step.tick <= actor.travel_until
                                && let Some(way) = wire::travel(entity, display, *interpolation)
                            {
                                packets.extend(way);
                            }
                        }
                    }
                    DisplayChange::Remove(node) => {
                        if let Some(&(entity, _)) = actor.entities.get(node) {
                            removed.push(entity);
                        }
                    }
                }
            }
            let gone = removed.len() as u64;
            if let Some(creature) = &actor.creature {
                creature.label(
                    actor,
                    step.tick,
                    batch.changes.first(),
                    &mut packets,
                    &mut removed,
                );
            }
            for viewer in java {
                actor.paired = (actor.paired + spawns).saturating_sub(gone);
                let queue = queues.entry(*viewer).or_default();
                queue.removed.extend(&removed);
                queue.packets.extend(packets.iter().cloned());
                queue.spawns += spawns;
                queue.updates += updates;
            }
        }
    }

    fn flush(&self, queues: BTreeMap<ViewerId, Queue>, sessions: &BTreeMap<ViewerId, Session>) {
        let Some(delimiter) = wire::bundle() else {
            return;
        };
        let (mut packets, mut bundles) = (0, 0);
        for (viewer, mut queue) in queues {
            if let Some(client) = sessions
                .get(&viewer)
                .and_then(|s| s.player.client.bedrock())
            {
                for packet in queue.packets {
                    if !client.try_enqueue_packet_data(packet) {
                        break;
                    }
                    packets += 1;
                }
                continue;
            }
            // A departed or reconfiguring connection has nothing left to remove.
            let Some(java) = sessions
                .get(&viewer)
                .and_then(|session| session.player.client.java())
                .filter(|java| {
                    !java.is_closed() && java.connection_state.load() == ConnectionState::Play
                })
            else {
                continue;
            };
            if !queue.emit(&delimiter, &mut bundles, |packet| {
                let sent = java.try_enqueue_packet_data(packet);
                packets += u64::from(sent);
                sent
            }) {
                continue;
            }
            self.metrics.add(Total::DisplaySpawns, queue.spawns);
            self.metrics.add(Total::Updates, queue.updates);
            self.metrics.add(Total::HitboxSpawns, queue.hitbox_spawns);
            self.metrics.add(Total::HitboxUpdates, queue.hitbox_updates);
            self.metrics
                .add(Total::HitboxRemovals, queue.hitboxes_removed.len() as u64);
            self.metrics
                .add(Total::Removals, queue.removed.len() as u64);
        }
        self.metrics.add(Total::Packets, packets);
        self.metrics.add(Total::Bundles, bundles);
    }
}

struct Step<'a> {
    tick: u64,
    native: bool,
    index: &'a ViewerIndex,
    sessions: &'a BTreeMap<ViewerId, Session>,
}

impl Step<'_> {
    fn java(&self, viewer: &ViewerId) -> bool {
        !self.native || self.sessions.get(viewer).is_none_or(|s| s.native.is_none())
    }

    fn run(&self, actor: &mut Actor) -> Result<(TickPlan, Vec<driver::Fired>), ActorError> {
        let (chunk, release) = (actor.chunk, actor.release);
        let model = actor.model;
        let delta = actor.scene.as_mut().map_or(TICK, SceneClock::advance);
        let session = actor.scene.as_ref().map(|scene| scene.session);
        let ready = |viewer: &Viewer| {
            if session.is_some_and(|id| id != viewer.id) {
                return false;
            }
            self.sessions.get(&viewer.id).is_some_and(|session| {
                if let Some(tables) = &session.native
                    && model.and_then(|(id, _)| tables.actor(id)).is_none()
                {
                    return false;
                }
                release.is_none_or(|id| {
                    session
                        .base
                        .is_some_and(|base| crate::packs::same_build(base, id))
                }) && session.player.has_client_loaded()
                    && session
                        .player
                        .chunk_sender
                        .lock()
                        .is_ok_and(|sender| sender.is_chunk_ready(&chunk))
            })
        };
        // Even a private actor with no eligible viewers must advance markers.
        let sample = actor.instance.has_viewer(self.index, ready);
        let input = actor.input(self.tick);
        let reply = actor.clock.step(Request {
            delta,
            sample,
            input,
        })?;
        actor.state.clone_from(&reply.state);
        let exact = sample
            && actor
                .children
                .as_ref()
                .is_some_and(|children| children.boxes.follows_bones());
        let relevance = if exact {
            Relevance::Hitboxes
        } else {
            Relevance::Cosmetic
        };
        let plan = actor
            .instance
            .plan_for(self.tick, reply.motion(), self.index, relevance, |viewer| {
                sample && ready(viewer)
            })
            .unwrap_or_else(|error| {
                // The clock already advanced. Preserve its crossings and withdraw
                // stale visuals until we can deliver another complete pose.
                tracing::warn!(%error, "Actor display planning failed");
                actor.instance.clear()
            });
        Ok((plan, reply.events))
    }
}

// Only play connections with a usable rendering path can pair.
fn viewers(server: &Server, state: &mut State) -> (ViewerIndex, BTreeMap<ViewerId, Session>) {
    let mut index = ViewerIndex::default();
    let mut sessions = BTreeMap::new();
    for world in server.worlds.load().iter() {
        let world_id = state.world(world.uuid);
        for player in world.players.load().iter() {
            let native = if let Some(client) = player.client.bedrock() {
                let Some(tables) =
                    crate::bedrock_resources::tables(client).filter(|_| !client.is_closed())
                else {
                    continue;
                };
                Some(tables)
            } else if crate::scenes::connected(player) {
                None
            } else {
                continue;
            };
            let id = viewer_id(player);
            let position = player.position();
            let viewer = Viewer {
                id,
                player: PlayerId(player.gameprofile.id),
                party: None,
                world: world_id,
                position: [position.x, position.y, position.z],
            };
            if index.insert(viewer).is_ok() {
                let base = crate::packs::on_connection(server, player)
                    .filter(|gate| gate.base_usable(gate.release))
                    .map(|gate| gate.release);
                sessions.insert(
                    id,
                    Session {
                        native,
                        player: Arc::clone(player),
                        world: world_id,
                        base,
                        clicker: OnceCell::new(),
                    },
                );
            }
        }
    }
    (index, sessions)
}

#[cfg(test)]
mod scene_tests {
    use super::*;

    #[test]
    fn updates_move_once_and_a_lone_tail_is_unbundled() {
        let mut queue = Queue {
            packets: (0..=wire::MAX_BUNDLE)
                .map(|_| Bytes::from(vec![1]))
                .collect(),
            ..Queue::default()
        };
        let mut out = Vec::new();
        let mut bundles = 0;
        assert!(
            queue.emit(&Bytes::from_static(&[0]), &mut bundles, |frame| {
                assert!(frame[0] == 0 || frame.is_unique());
                out.push(frame[0]);
                true
            })
        );
        assert_eq!(bundles, 1);
        assert_eq!(out.len(), wire::MAX_BUNDLE + 3);
        assert_eq!(out[0], 0);
        assert!(out[1..=wire::MAX_BUNDLE].iter().all(|&b| b == 1));
        assert_eq!(&out[wire::MAX_BUNDLE + 1..], &[0, 1]);
    }

    #[test]
    fn a_full_outbox_stops_the_bundle_after_removals() {
        let mut queue = Queue {
            removed: vec![7],
            hitboxes_removed: vec![8],
            packets: vec![Bytes::from_static(&[1])],
            ..Queue::default()
        };
        let edge = Bytes::from_static(&[0]);
        let mut sent = Vec::new();
        let mut bundles = 0;
        assert!(!queue.emit(&edge, &mut bundles, |frame| {
            sent.push(frame);
            sent.len() < 3
        }));
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0], edge);
        assert_eq!(Some(&sent[1]), wire::remove(&[7]).as_ref());
        assert_eq!(Some(&sent[2]), wire::remove(&[8]).as_ref());
        assert_eq!(bundles, 0);
    }

    #[test]
    fn scene_actor_samples_once_per_visible_frame_even_when_terrain_is_late() {
        let frame = Arc::new(AtomicU32::new(23));
        let mut clock = SceneClock {
            session: ViewerId(4),
            frame: frame.clone(),
            sampled: 23,
        };
        assert_eq!(clock.advance(), Duration::ZERO);
        frame.store(24, Relaxed);
        assert_eq!(clock.advance(), TICK);
        assert_eq!(clock.advance(), Duration::ZERO);
        frame.store(26, Relaxed);
        assert_eq!(clock.advance(), TICK * 2);
    }
}
