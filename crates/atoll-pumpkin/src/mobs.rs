//! Custom mobs of a release.
//!
//! One mob is one authoritative record on the server: position, health, goals
//! and home. [`crate::actors`] draws its rig and hitboxes, and a detached
//! engine body collides, steps and finds paths. The body is never added to
//! the world, so the engine neither sends, thinks for nor saves a mob, and
//! mobs work in server profiles that run without engine AI.
//!
//! Everything happens at the tick boundary in a fixed order: accepted clicks,
//! then each mob's goals and movement, then natural spawning.

mod body;
mod brain;
mod health;
mod spawning;
mod store;

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak, atomic::Ordering::Relaxed},
};

use atoll_content::{DropEntry, Goal, Key, Mob};
use atoll_model::{
    AnimationClip, RuntimeRig,
    rig::{HitboxShape, Rig, RigError},
};
use atoll_types::{ContentId, PlayerId, ReleaseId};
use pumpkin_core::{
    entity::{EntityBase, player::Player},
    plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::server_tick_end::ServerTickEndEvent,
    },
    server::Server,
    world::World,
};
use pumpkin_data::{
    attributes::Attributes,
    damage::DamageType,
    sound::{Sound, SoundCategory},
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::clip::{ClipBlock, ClipContext, ClipFluid};
use rand::RngExt;
use uuid::Uuid;

use crate::{
    EngineError, RunningEngine,
    actors::{
        ActorError, ActorId, ActorSpec, Actors, HitboxEvent, Interaction, Reaction, Subscription,
    },
    items::ItemRuntime,
};
use body::Body;
use brain::{Brain, Seen, Senses};
use health::{Health, Outcome};
use spawning::{Ledger, Site};
use store::Row;

pub use spawning::{MAX_NATURAL, SpawnRefusal, SpawnRuleReport};

/// Live mobs per engine, spawned by operators or by rules.
pub const MAX_MOBS: usize = 512;
/// A mob outside this range still checks for players but skips its AI.
pub const ACTIVE_RANGE: f64 = 64.;
/// Attacks that wait for the next tick. More than this many are dropped.
const MAX_HITS: usize = 1024;
/// Saved mobs of kinds missing in the release that are kept for a later one.
pub const MAX_ABSENT: usize = 512;
/// Ticks between two looks for the nearest visible player. A mob keeps its
/// target in between.
const SIGHT_INTERVAL: u64 = 4;

/// Permanent identity of one mob, kept across saves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MobId(pub Uuid);

/// A request the mob runtime refused.
#[derive(Debug, thiserror::Error)]
pub enum MobError {
    /// The installed release has no mob with this ID.
    #[error("unknown mob kind")]
    UnknownKind,
    /// Only the death rewards of an installed kind can change in place.
    #[error("mob definitions changed beyond their drops")]
    Incompatible,
    /// A drop cannot be rolled safely.
    #[error("invalid mob drop count or chance")]
    InvalidDrop,
    /// The engine already runs [`MAX_MOBS`] mobs.
    #[error("too many mobs")]
    Full,
    /// Not a finite place that a world can have.
    #[error("invalid mob position")]
    Position,
    /// A hitbox names a bone the rig does not have.
    #[error("hitbox follows the unknown bone {0:?}")]
    UnknownBone(String),
    /// The instance stopped or has no world.
    #[error("engine stopped")]
    Stopped,
    /// The display graph is damaged.
    #[error(transparent)]
    Rig(#[from] RigError),
    /// The actor runtime refused the rig.
    #[error(transparent)]
    Actor(#[from] ActorError),
}

/// One mob definition bound to its baked rig.
pub struct MobKind {
    id: ContentId,
    key: Key,
    definition: Mob,
    rig: Arc<Rig>,
    clips: Vec<AnimationClip>,
    hitboxes: Vec<HitboxShape>,
    /// Farthest distance at which any goal notices a player.
    notice: f64,
}

impl MobKind {
    fn caption(&self, health: f32) -> String {
        let name = self.key.path().replace(['_', '/'], " ");
        format!(
            "{name}  {}/{} ♥",
            health.ceil(),
            self.definition.stats.max_health.ceil()
        )
    }

    /// Bind a definition. `bones` holds the UUID of each named bone.
    pub fn new(
        id: ContentId,
        key: Key,
        definition: Mob,
        graph: RuntimeRig,
        clips: Vec<AnimationClip>,
        bones: &BTreeMap<String, String>,
    ) -> Result<Self, MobError> {
        check_drops(&definition.drops)?;
        let rig = Rig::new(graph)?;
        let hitboxes = definition
            .hitboxes
            .iter()
            .map(|hitbox| {
                let node = hitbox
                    .bone
                    .as_ref()
                    .map(|name| {
                        bones
                            .get(name)
                            .and_then(|uuid| rig.bone_index(uuid))
                            .ok_or_else(|| MobError::UnknownBone(name.clone()))
                    })
                    .transpose()?;
                Ok(HitboxShape {
                    min: hitbox.min.map(f64::from),
                    max: hitbox.max.map(f64::from),
                    node,
                })
            })
            .collect::<Result<_, MobError>>()?;
        let notice = definition
            .goals
            .iter()
            .map(|goal| match *goal {
                Goal::Melee { range, .. } | Goal::LookAtPlayer { range } => f64::from(range),
                Goal::Wander { .. } => 0.,
            })
            .fold(0., f64::max);
        Ok(Self {
            id,
            key,
            definition,
            rig: Arc::new(rig),
            clips,
            hitboxes,
            notice,
        })
    }
}

fn check_drops(drops: &[DropEntry]) -> Result<(), MobError> {
    if drops.iter().any(|entry| {
        entry.min == 0 || entry.min > entry.max || !(0.0..=1.0).contains(&entry.chance)
    }) {
        return Err(MobError::InvalidDrop);
    }
    Ok(())
}

/// The mobs of one release.
#[derive(Default)]
pub struct MobContent {
    /// Withhold rigs until a viewer has applied this release's packs.
    pub release: Option<ReleaseId>,
    /// Definitions in any order.
    pub kinds: Vec<MobKind>,
}

/// One live mob.
#[derive(Clone, Debug, PartialEq)]
pub struct MobInfo {
    /// Permanent identity.
    pub id: MobId,
    /// Its definition.
    pub kind: ContentId,
    /// The actor that draws it, new after every restart.
    pub actor: ActorId,
    /// Feet in world blocks.
    pub position: [f64; 3],
    /// Vanilla yaw in degrees.
    pub yaw: f64,
    /// Center of its wandering.
    pub home: [f64; 3],
    /// The one health pool behind all hitboxes.
    pub health: f32,
    /// Spawned by a rule of its definition.
    pub natural: bool,
}

/// Work since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MobTotals {
    /// Mobs that appeared, without the restored ones.
    pub spawned: u64,
    /// Mobs loaded from the world.
    pub restored: u64,
    /// Attacks that took health.
    pub wounds: u64,
    /// Attacks without effect: in the hurt cooldown, on armor or after death.
    pub absorbed: u64,
    /// Attacks refused because a block is between the eye and the hitbox.
    pub blocked: u64,
    /// Lines of sight tested from mobs to players.
    pub looks: u64,
    /// Deaths, each with one set of drops.
    pub deaths: u64,
    /// Item stacks dropped by deaths.
    pub drops: u64,
    /// Attacks of mobs that reached a player.
    pub strikes: u64,
}

/// Mobs of one kind on one server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MobCount {
    /// In the world now.
    pub live: u32,
    /// Kept in the world's file for a release that has their kind.
    pub saved: u32,
}

struct Live {
    kind: Arc<MobKind>,
    actor: ActorId,
    body: Body,
    brain: Brain,
    health: Health,
    home: [f64; 3],
    natural: bool,
    walking: bool,
    /// Nearest visible player at the last look.
    target: Option<Uuid>,
}

struct Hit {
    actor: ActorId,
    hitbox: usize,
    player: PlayerId,
    ray: [[f64; 3]; 2],
}

#[derive(Default)]
struct State {
    tick: u64,
    release: Option<ReleaseId>,
    /// A death takes its table here, even if the body predates this release.
    drops: BTreeMap<ContentId, Arc<[DropEntry]>>,
    mobs: BTreeMap<MobId, Live>,
    /// Saved mobs whose kind this release does not have. They come back with
    /// a release that has it.
    absent: Vec<Row>,
    ledger: Ledger,
    totals: MobTotals,
    closed: bool,
}

struct Inner {
    kinds: BTreeMap<ContentId, Arc<MobKind>>,
    actors: Actors,
    items: Arc<ItemRuntime>,
    world: Weak<World>,
    /// Absent on terrain that is never saved.
    path: Option<PathBuf>,
    natural: bool,
    state: Mutex<State>,
    hits: Mutex<Vec<Hit>>,
    clicks: OnceLock<Subscription>,
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cloneable handle to the mobs of one engine.
#[derive(Clone)]
pub struct Mobs {
    inner: Arc<Inner>,
}

/// Shared between the engine handle and its shutdown task.
#[derive(Default)]
pub(crate) struct Slot(OnceLock<Mobs>);

impl Slot {
    pub(crate) fn save(&self) -> Result<(), EngineError> {
        self.0.get().map_or(Ok(()), |mobs| mobs.inner.save())
    }

    /// Save, then release the bodies, which hold on to the world.
    pub(crate) fn close(&self) -> Result<(), EngineError> {
        let Some(mobs) = self.0.get() else {
            return Ok(());
        };
        let mut state = lock(&mobs.inner.state);
        let saved = mobs.inner.save_locked(&state);
        state.closed = true;
        state.mobs.clear();
        state.absent.clear();
        saved
    }
}

impl RunningEngine {
    // A static world saves nothing.
    fn mob_file(&self, world: &World) -> Result<Option<PathBuf>, EngineError> {
        if world.level.static_world.is_some() {
            return Ok(None);
        }
        let storage = self
            .storage
            .upgrade()
            .ok_or(EngineError::InvalidConfig("engine stopped"))?;
        Ok(Some(storage.root.join(store::FILE)))
    }

    /// Does the overworld have a file with saved mobs? Then install the mobs
    /// even for a release that has none, or nobody can list or clear them.
    pub fn has_saved_mobs(&self) -> Result<bool, EngineError> {
        let worlds = self.server.worlds.load_full();
        let world = worlds
            .first()
            .ok_or(EngineError::InvalidConfig("no overworld"))?;
        let path = self.mob_file(world)?;
        Ok(path.map_or(Ok(false), |path| path.try_exists())?)
    }

    /// Install the mobs of a release for the overworld, once per run, and
    /// bring back the mobs saved in it. Install the items first, so that
    /// deaths can drop them.
    pub fn install_mobs(&self, content: MobContent) -> Result<Mobs, EngineError> {
        let worlds = self.server.worlds.load_full();
        let world = worlds
            .first()
            .ok_or(EngineError::InvalidConfig("no overworld"))?;
        let path = self.mob_file(world)?;
        let saved = path.as_deref().map_or(Ok(Vec::new()), store::load)?;
        let mut state = State {
            release: content.release,
            ..State::default()
        };
        let kinds = content
            .kinds
            .into_iter()
            .map(|mut kind| {
                let drops = std::mem::take(&mut kind.definition.drops);
                state.drops.insert(kind.id, drops.into());
                (kind.id, Arc::new(kind))
            })
            .collect();
        let mobs = Mobs {
            inner: Arc::new(Inner {
                kinds,
                actors: self.actors(),
                items: Arc::clone(&self.items),
                world: Arc::downgrade(world),
                path,
                natural: self.capabilities().natural_spawning,
                state: Mutex::new(state),
                hits: Mutex::default(),
                clicks: OnceLock::new(),
            }),
        };
        let inner = &mobs.inner;
        {
            let mut state = lock(&inner.state);
            for row in saved {
                if !inner.kinds.contains_key(&row.kind) {
                    // Rules place new ones when the kind comes back.
                    if row.natural || state.absent.len() >= MAX_ABSENT {
                        tracing::warn!(kind = %row.kind, natural = row.natural, "Saved mob without a definition dropped");
                    } else {
                        tracing::warn!(kind = %row.kind, "Saved mob has no definition in this release");
                        state.absent.push(row);
                    }
                } else if let Err(error) = inner.appear(&mut state, world, row.clone()) {
                    tracing::warn!(kind = %row.kind, %error, "Saved mob could not be restored");
                    state.absent.push(row);
                } else {
                    state.totals.restored += 1;
                }
            }
        }
        if self.mobs.0.set(mobs.clone()).is_err() {
            for live in lock(&inner.state).mobs.values() {
                inner.actors.remove(live.actor);
            }
            return Err(EngineError::InvalidConfig("mobs already installed"));
        }
        let target = Arc::downgrade(inner);
        let clicks = inner.actors.subscribe_hitboxes(Arc::new(move |event| {
            if let (HitboxEvent::Hit(hit), Some(inner)) = (event, target.upgrade())
                && hit.action == Interaction::Attack
            {
                let mut hits = lock(&inner.hits);
                if hits.len() < MAX_HITS {
                    hits.push(Hit {
                        actor: hit.hitbox.actor,
                        hitbox: hit.hitbox.index,
                        player: hit.player,
                        ray: hit.ray,
                    });
                }
            }
        }));
        let _ = inner.clicks.set(clicks);
        self.server.plugin_manager.register_blocking(
            Arc::new(TickEnd(Arc::downgrade(inner))),
            EventPriority::Normal,
            None,
        );
        Ok(mobs)
    }

    /// The installed mobs, if any were installed.
    pub fn mobs(&self) -> Option<Mobs> {
        self.mobs.0.get().cloned()
    }
}

impl Mobs {
    pub(crate) fn debug_bodies(
        &self,
        mut visit: impl FnMut(pumpkin_util::math::boundingbox::BoundingBox),
    ) {
        for mob in lock(&self.inner.state).mobs.values() {
            visit(mob.body.entity().bounding_box.load());
        }
    }

    /// Validate a drop-only edit without locking the simulation. Run the
    /// returned action before repinning the actors at the tick boundary.
    /// Bodies, health, cooldowns and natural spawn budgets stay intact.
    pub fn reload_drops(
        &self,
        release: Option<ReleaseId>,
        definitions: &BTreeMap<ContentId, (Key, Mob)>,
    ) -> Result<impl FnOnce() + Send + 'static + use<>, MobError> {
        if definitions.len() != self.inner.kinds.len() {
            return Err(MobError::Incompatible);
        }
        let mut drops = BTreeMap::new();
        for (&id, (key, definition)) in definitions {
            let kind = self.inner.kinds.get(&id).ok_or(MobError::Incompatible)?;
            let mut fixed = definition.clone();
            let entries = std::mem::take(&mut fixed.drops);
            if &kind.key != key || kind.definition != fixed {
                return Err(MobError::Incompatible);
            }
            check_drops(&entries)?;
            drops.insert(id, entries.into());
        }
        let inner = Arc::clone(&self.inner);
        Ok(move || {
            let mut state = lock(&inner.state);
            state.release = release;
            state.drops = drops;
        })
    }

    /// Place a mob with full health. Its home is this position. The caller
    /// chooses a place with room: nothing moves the mob out of a wall.
    pub fn spawn(&self, kind: ContentId, position: [f64; 3], yaw: f64) -> Result<MobId, MobError> {
        let inner = &self.inner;
        let world = inner.world.upgrade().ok_or(MobError::Stopped)?;
        let mut state = lock(&inner.state);
        inner.create(&mut state, &world, kind, position, yaw, false)
    }

    /// Take a mob away without death and drops. Returns whether it was there.
    pub fn remove(&self, id: MobId) -> bool {
        let live = lock(&self.inner.state).mobs.remove(&id);
        live.is_some_and(|live| self.inner.actors.remove(live.actor))
    }

    /// Take all mobs of one kind away for good, or of every kind, together
    /// with the saved ones whose kind this release lacks. Returns how many.
    pub fn clear(&self, kind: Option<ContentId>) -> MobCount {
        let mut state = lock(&self.inner.state);
        let kept = state.absent.len();
        state
            .absent
            .retain(|row| kind.is_some_and(|kind| row.kind != kind));
        let saved = kept - state.absent.len();
        let gone: Vec<MobId> = state
            .mobs
            .iter()
            .filter(|(_, live)| kind.is_none_or(|kind| live.kind.id == kind))
            .map(|(id, _)| *id)
            .collect();
        for id in &gone {
            if let Some(live) = state.mobs.remove(id) {
                self.inner.actors.remove(live.actor);
            }
        }
        MobCount {
            live: count(gone.len()),
            saved: count(saved),
        }
    }

    /// Mobs of each kind that has any.
    pub fn counts(&self) -> BTreeMap<ContentId, MobCount> {
        let state = lock(&self.inner.state);
        let mut counts = BTreeMap::<_, MobCount>::new();
        for live in state.mobs.values() {
            counts.entry(live.kind.id).or_default().live += 1;
        }
        for row in &state.absent {
            counts.entry(row.kind).or_default().saved += 1;
        }
        counts
    }

    /// Live mobs in ID order.
    pub fn list(&self) -> Vec<MobInfo> {
        lock(&self.inner.state)
            .mobs
            .iter()
            .map(|(&id, live)| MobInfo {
                id,
                kind: live.kind.id,
                actor: live.actor,
                position: live.body.position(),
                yaw: live.body.yaw(),
                home: live.home,
                health: live.health.current(),
                natural: live.natural,
            })
            .collect()
    }

    /// Every spawn rule with its last refusal, in kind and rule order.
    pub fn spawn_rules(&self) -> Vec<SpawnRuleReport> {
        let state = lock(&self.inner.state);
        self.inner
            .rules()
            .map(|(kind, index)| state.ledger.report(kind.id, &kind.key, index))
            .collect()
    }

    /// Counters for tests and tools.
    pub fn totals(&self) -> MobTotals {
        lock(&self.inner.state).totals
    }
}

struct TickEnd(Weak<Inner>);

impl EventRwHandler<ServerTickEndEvent> for TickEnd {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        if let Some(inner) = self.0.upgrade() {
            inner.tick();
        }
        Box::pin(async {})
    }
}

/// Changes to the world and to players, applied after the mobs are unlocked
/// because they can run other handlers.
enum Effect {
    Sound(Sound, [f64; 3]),
    Strike(Arc<Player>, f32, Arc<body::Shell>),
    Drops(Key, Arc<[DropEntry]>, MobId, [f64; 3]),
}

struct Near {
    player: Arc<Player>,
    position: [f64; 3],
    fightable: bool,
}

/// Damage of one attack with what the player holds, and a fresh charge. A
/// click right after another one is weak, as against vanilla mobs.
fn strength(player: &Player) -> f32 {
    let living = &player.living_entity;
    let damage = living.get_attribute_value(&Attributes::ATTACK_DAMAGE);
    let speed = living
        .get_attribute_value(&Attributes::ATTACK_SPEED)
        .max(0.01);
    let charge = player.get_attack_cooldown_progress(20., 0.5, speed);
    player.last_attacked_ticks.store(0, Relaxed);
    (damage * (0.2 + charge * charge * 0.8)) as f32
}

#[cfg(test)]
std::thread_local! {
    static DISTANCE_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    #[cfg(test)]
    DISTANCE_CHECKS.set(DISTANCE_CHECKS.get() + 1);
    (a[0] - b[0]).hypot(a[1] - b[1]).hypot(a[2] - b[2])
}

impl Inner {
    fn rules(&self) -> impl Iterator<Item = (&Arc<MobKind>, usize)> {
        self.kinds.values().flat_map(|kind| {
            let rules = 0..kind.definition.spawn_rules.len();
            rules.map(move |index| (kind, index))
        })
    }

    fn create(
        &self,
        state: &mut State,
        world: &Arc<World>,
        kind: ContentId,
        position: [f64; 3],
        yaw: f64,
        natural: bool,
    ) -> Result<MobId, MobError> {
        let max_health = self
            .kinds
            .get(&kind)
            .ok_or(MobError::UnknownKind)?
            .definition
            .stats
            .max_health;
        let id = MobId(Uuid::new_v4());
        let row = Row {
            id: id.0,
            kind,
            position,
            yaw,
            home: position,
            health: max_health,
            natural,
        };
        self.appear(state, world, row)?;
        state.totals.spawned += 1;
        Ok(id)
    }

    fn appear(&self, state: &mut State, world: &Arc<World>, row: Row) -> Result<(), MobError> {
        if state.closed {
            return Err(MobError::Stopped);
        }
        let kind = self.kinds.get(&row.kind).ok_or(MobError::UnknownKind)?;
        let [x, y, z] = row.position;
        if !(x.abs() <= 3.0e7 && z.abs() <= 3.0e7 && y.abs() <= 2.0e7 && row.yaw.is_finite()) {
            return Err(MobError::Position);
        }
        if state.mobs.len() >= MAX_MOBS {
            return Err(MobError::Full);
        }
        let definition = &kind.definition;
        let mut spec = ActorSpec::new(Arc::clone(&kind.rig), kind.clips.clone(), row.position);
        spec.model = Some((kind.id, 0.));
        spec.yaw = body::rig_yaw(row.yaw);
        spec.release = state.release;
        spec.hitboxes.clone_from(&kind.hitboxes);
        let stats = &definition.stats;
        let health = row.health.min(stats.max_health);
        let actor =
            self.actors
                .spawn_creature(spec, kind.caption(health), definition.body.height)?;
        self.animate(kind, actor, false);
        state.mobs.insert(
            MobId(row.id),
            Live {
                kind: Arc::clone(kind),
                actor,
                body: Body::new(
                    world,
                    definition.body,
                    stats.movement_speed,
                    row.position,
                    row.yaw,
                    &kind.key.path().replace(['_', '/'], " "),
                ),
                brain: Brain::default(),
                health: Health::new(health, stats.hurt_cooldown_ticks),
                home: row.home,
                natural: row.natural,
                walking: false,
                target: None,
            },
        );
        Ok(())
    }

    fn animate(&self, kind: &MobKind, actor: ActorId, walking: bool) {
        let clips = &kind.definition.animations;
        let clip = if walking {
            clips.walk.as_ref().or(clips.idle.as_ref())
        } else {
            clips.idle.as_ref()
        };
        let result = match clip {
            Some(clip) => self.actors.play(actor, clip),
            None => self.actors.stop(actor),
        };
        if let Err(error) = result {
            tracing::warn!(mob = %kind.key, %error, "Mob clip rejected");
        }
    }

    fn save(&self) -> Result<(), EngineError> {
        self.save_locked(&lock(&self.state))
    }

    fn save_locked(&self, state: &State) -> Result<(), EngineError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if state.closed {
            return Ok(());
        }
        let live = state.mobs.iter().map(|(id, live)| Row {
            id: id.0,
            kind: live.kind.id,
            position: live.body.position(),
            yaw: live.body.yaw(),
            home: live.home,
            health: live.health.current(),
            natural: live.natural,
        });
        store::save(path, live.chain(state.absent.iter().cloned()).collect())
    }

    fn tick(&self) {
        let Some(world) = self.world.upgrade() else {
            return;
        };
        let hits = std::mem::take(&mut *lock(&self.hits));
        let mut effects = Vec::new();
        {
            let mut state = lock(&self.state);
            if state.closed {
                return;
            }
            state.tick += 1;
            let spawning =
                state.tick.is_multiple_of(spawning::INTERVAL) && self.rules().next().is_some();
            if state.mobs.is_empty() && !spawning {
                return;
            }
            let players = players(&world);
            self.wound(&mut state, &world, &players, &hits, &mut effects);
            self.live(&mut state, &world, &players, &mut effects);
            if spawning {
                self.populate(&mut state, &world, &players);
            }
        }
        for effect in effects {
            self.apply(&world, effect);
        }
    }

    // A mob leaves the map with its death, so a later hit of the same tick
    // finds nothing and there is one death and one set of drops.
    fn wound(
        &self,
        state: &mut State,
        world: &World,
        players: &[Near],
        hits: &[Hit],
        effects: &mut Vec<Effect>,
    ) {
        let tick = state.tick;
        for hit in hits {
            let Some(near) = players
                .iter()
                .find(|near| near.player.gameprofile.id == hit.player.0)
            else {
                continue;
            };
            let Some((&id, live)) = state.mobs.iter_mut().find(|(_, m)| m.actor == hit.actor)
            else {
                // An actor that is no mob, or a mob that just died.
                state.totals.absorbed += 1;
                continue;
            };
            if !clear_line(world, hit.ray) {
                state.totals.blocked += 1;
                continue;
            }
            let factor = live
                .kind
                .definition
                .hitboxes
                .get(hit.hitbox)
                .map_or(0., |hitbox| hitbox.damage);
            let position = live.body.position();
            match live.health.hit(strength(&near.player) * factor, tick) {
                Outcome::Absorbed => state.totals.absorbed += 1,
                Outcome::Hurt => {
                    self.actors.react(
                        live.actor,
                        Reaction::Hurt,
                        Some(live.kind.caption(live.health.current())),
                    );
                    state.totals.wounds += 1;
                    effects.push(Effect::Sound(Sound::EntityGenericHurt, position));
                }
                Outcome::Died => {
                    state.totals.wounds += 1;
                    state.totals.deaths += 1;
                    if let Some(dead) = state.mobs.remove(&id) {
                        self.actors
                            .react(dead.actor, Reaction::Death, Some(dead.kind.caption(0.)));
                        effects.push(Effect::Sound(Sound::EntityGenericDeath, position));
                        if let Some(drops) = state.drops.get(&dead.kind.id) {
                            effects.push(Effect::Drops(
                                dead.kind.key.clone(),
                                Arc::clone(drops),
                                id,
                                position,
                            ));
                        }
                    }
                }
            }
        }
    }

    fn live(
        &self,
        state: &mut State,
        world: &Arc<World>,
        players: &[Near],
        effects: &mut Vec<Effect>,
    ) {
        let tick = state.tick;
        let mut rng = rand::rng();
        let mut gone = Vec::new();
        for (&id, live) in &mut state.mobs {
            let position = live.body.position();
            if position[1] < f64::from(world.dimension.min_y) - 16. {
                gone.push((id, "fell out of the world"));
                continue;
            }
            // Inside the active range both activation and despawn are decided.
            const { assert!(ACTIVE_RANGE <= spawning::DESPAWN) }
            let mut nearest = f64::INFINITY;
            for near in players {
                nearest = nearest.min(distance(near.position, position));
                if nearest <= ACTIVE_RANGE {
                    break;
                }
            }
            if live.natural && nearest.is_finite() && nearest > spawning::DESPAWN {
                gone.push((id, "no player near"));
                continue;
            }
            let [x, y, z] = position;
            let mut moved = false;
            // Below the build limit nothing is loaded, and the mob falls on.
            let loaded = y < f64::from(world.dimension.min_y)
                || world.is_loaded(&BlockPos::floored(x, y, z));
            if nearest <= ACTIVE_RANGE && loaded {
                let seen = sight(live, players, tick, &mut state.totals.looks);
                let senses = Senses {
                    tick,
                    position,
                    home: live.home,
                    walking: live.body.walking(),
                    players: seen.as_slice(),
                };
                let mut decision =
                    live.brain
                        .decide(&live.kind.definition.goals, &senses, &mut rng);
                decision.walk = decision.walk.filter(|[x, _, z]| in_border(world, *x, *z));
                let yaw = live.body.yaw();
                moved = live.body.step(world, tick, decision.walk, decision.face);
                let now = live.body.position();
                if now != position || live.body.yaw() != yaw {
                    let turned = body::rig_yaw(live.body.yaw());
                    if let Err(error) = self.actors.place(live.actor, now, turned) {
                        tracing::warn!(mob = %live.kind.key, %error, "Mob move rejected");
                    }
                }
                let target = decision
                    .strike
                    .and_then(|id| players.iter().find(|p| p.player.gameprofile.id == id));
                if let Some(target) = target {
                    self.actors.react(live.actor, Reaction::Attack, None);
                    let damage = live.kind.definition.stats.attack_damage;
                    let attacker = live.body.attacker();
                    effects.push(Effect::Strike(Arc::clone(&target.player), damage, attacker));
                }
            }
            if moved != live.walking {
                live.walking = moved;
                self.animate(&live.kind, live.actor, moved);
            }
        }
        for (id, reason) in gone {
            if let Some(live) = state.mobs.remove(&id) {
                self.actors.remove(live.actor);
                tracing::info!(mob = %live.kind.key, id = %id.0, reason, "Mob removed");
            }
        }
    }

    fn populate(&self, state: &mut State, world: &Arc<World>, players: &[Near]) {
        let mut rng = rand::rng();
        let near = (!players.is_empty()).then(|| &players[rng.random_range(0..players.len())]);
        let place = near.and_then(|near| {
            let angle = std::f64::consts::TAU * rng.random::<f64>();
            let away = rng.random_range(spawning::RING);
            let [x, y, z] = near.position;
            ground(world, x + away * angle.cos(), y, z + away * angle.sin())
        });
        let natural = state.mobs.values().filter(|live| live.natural).count();
        let mut eligible = Vec::new();
        let mut refusals = Vec::new();
        let sampled = place.map(|feet| {
            let at = [
                f64::from(feet.0.x) + 0.5,
                f64::from(feet.0.y),
                f64::from(feet.0.z) + 0.5,
            ];
            let player = players
                .iter()
                .map(|near| distance(near.position, at))
                .fold(f64::INFINITY, f64::min);
            let site = Site {
                biome: format!("minecraft:{}", world.get_biome(&feet).registry_id),
                light: world.get_max_local_raw_brightness(&feet),
                player,
            };
            (at, site)
        });
        for (kind, index) in self.rules() {
            let rule = &kind.definition.spawn_rules[index];
            let alive = state
                .mobs
                .values()
                .filter(|live| live.kind.id == kind.id)
                .count();
            let result = match &sampled {
                _ if !self.natural => Err(SpawnRefusal::Disabled),
                _ if !world.level_info.load().game_rules.spawn_mobs => Err(SpawnRefusal::GameRule),
                _ if near.is_none() => Err(SpawnRefusal::NoPlayers),
                None => Err(SpawnRefusal::NoGround),
                Some(([x, _, z], _)) if !in_border(world, *x, *z) => Err(SpawnRefusal::Border),
                Some((at, site)) => {
                    spawning::check(rule, site, alive, natural).and_then(|()| {
                        // Lift the box off the ground it stands on.
                        let [x, y, z] = *at;
                        let bounds = body::bounds(kind.definition.body, [x, y + 0.01, z]);
                        if world.is_space_empty(bounds) {
                            Ok(())
                        } else {
                            Err(SpawnRefusal::NoRoom)
                        }
                    })
                }
            };
            match result {
                Ok(()) => eligible.push((kind, index, rule.weight)),
                Err(refusal) => refusals.push((kind, index, refusal)),
            }
        }
        let weights: Vec<u32> = eligible.iter().map(|&(.., weight)| weight).collect();
        let total: u64 = weights.iter().copied().map(u64::from).sum();
        let winner = (total > 0)
            .then(|| spawning::draw(&weights, rng.random_range(0..total)))
            .flatten();
        for (place, (kind, index, _)) in eligible.into_iter().enumerate() {
            if Some(place) != winner {
                state
                    .ledger
                    .refused(kind.id, index, SpawnRefusal::Outdrawn, state.tick);
                continue;
            }
            let Some((at, _)) = &sampled else { continue };
            let yaw = rng.random_range(-180.0..180.0);
            match self.create(state, world, kind.id, *at, yaw, true) {
                Ok(id) => {
                    state.ledger.spawned(kind.id, index);
                    tracing::debug!(mob = %kind.key, rule = index, id = %id.0, "Mob spawned by rule");
                }
                Err(error) => {
                    let refusal = SpawnRefusal::Rejected(error.to_string());
                    refusals.push((kind, index, refusal));
                }
            }
        }
        for (kind, index, refusal) in refusals {
            let reason = refusal.to_string();
            if state.ledger.refused(kind.id, index, refusal, state.tick) {
                tracing::info!(mob = %kind.key, rule = index, reason, "No mob spawned by rule");
            }
        }
    }

    fn apply(&self, world: &Arc<World>, effect: Effect) {
        match effect {
            Effect::Sound(sound, [x, y, z]) => {
                world.play_sound(sound, SoundCategory::Hostile, &Vector3::new(x, y, z));
            }
            // The attacker makes the difficulty and knockback count.
            Effect::Strike(player, damage, attacker) => {
                let kind = DamageType::MOB_ATTACK;
                let by: Option<&dyn EntityBase> = Some(attacker.as_ref());
                let from = Some(attacker.get_entity().pos.load());
                if player.damage_with_context(player.as_ref(), damage, kind, from, by, by) {
                    lock(&self.state).totals.strikes += 1;
                }
            }
            Effect::Drops(key, drops, id, [x, y, z]) => {
                let mut rng = rand::rng();
                let mut stacks = Vec::new();
                for drop in drops.iter() {
                    if rng.random::<f32>() < drop.chance {
                        let count = rng.random_range(drop.min..=drop.max);
                        let found = self.items.stacks(drop.item, count);
                        if found.is_empty() && count > 0 {
                            tracing::warn!(mob = %key, item = %drop.item, "Drop without an installed item");
                        }
                        stacks.extend(found);
                    }
                }
                stacks.truncate(atoll_content::MAX_DROP_STACKS as usize);
                tracing::debug!(mob = %key, id = %id.0, stacks = stacks.len(), "Mob died");
                lock(&self.state).totals.drops += stacks.len() as u64;
                let position = BlockPos::floored(x, y, z);
                for stack in stacks {
                    world.drop_stack(&position, stack);
                }
            }
        }
    }
}

fn players(world: &World) -> Vec<Near> {
    world
        .players
        .load()
        .iter()
        .filter(|player| !player.is_spectator() && !player.living_entity.is_dead_or_dying())
        .map(|player| {
            let at = player.get_entity().pos.load();
            Near {
                player: Arc::clone(player),
                position: [at.x, at.y, at.z],
                fightable: player.can_be_seen_as_enemy(),
            }
        })
        .collect()
}

/// Whether no block that stops bodies is between the two points.
fn clear_line(world: &World, [eye, point]: [[f64; 3]; 2]) -> bool {
    let vector = |[x, y, z]: [f64; 3]| Vector3::new(x, y, z);
    world
        .clip(&ClipContext::new(
            vector(eye),
            vector(point),
            ClipBlock::Collider,
            ClipFluid::None,
        ))
        .is_miss
}

/// Inside the border the world has now. It is locked only for this question,
/// because moving a body asks it too.
fn in_border(world: &World, x: f64, z: f64) -> bool {
    let border = world.worldborder.lock();
    border
        .unwrap_or_else(PoisonError::into_inner)
        .contains(x, z)
}

/// The nearest player in range of a goal that the mob can see. Rays are the
/// expensive part: they go to the nearest player first, end at the first one in
/// view, and are cast only every few ticks, at other ticks for other mobs.
fn sight(live: &mut Live, players: &[Near], tick: u64, looks: &mut u64) -> Option<Seen> {
    let scan = (tick + live.actor.0).is_multiple_of(SIGHT_INTERVAL);
    let target = live.target;
    if !scan && target.is_none() {
        return None;
    }
    let own = live.body.entity();
    let bounds = own.bounding_box.load();
    let mut candidates = players
        .iter()
        .filter(|p| p.fightable && (scan || Some(p.player.gameprofile.id) == target))
        .map(|near| {
            #[cfg(test)]
            DISTANCE_CHECKS.set(DISTANCE_CHECKS.get() + 1);
            let other = near.player.get_entity().bounding_box.load();
            (body::gap(&bounds, &other), near)
        })
        .filter(|(gap, _)| *gap <= live.kind.notice);
    let (gap, near) = if scan {
        let mut near: Vec<_> = candidates.collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        let seen = near.into_iter().find(|(_, near)| {
            *looks += 1;
            own.has_line_of_sight(near.player.get_entity())
        });
        live.target = seen.map(|(_, near)| near.player.gameprofile.id);
        seen?
    } else {
        candidates.next()?
    };
    Some(Seen {
        id: near.player.gameprofile.id,
        position: near.position,
        gap,
        visible: true,
    })
}

/// Feet position on the first ground below the height of a player, or a
/// little above it.
fn ground(world: &World, x: f64, y: f64, z: f64) -> Option<BlockPos> {
    let top = BlockPos::floored(x, y + 8., z);
    let open = |at: &BlockPos| {
        world
            .get_block_state_if_loaded(at)
            .is_some_and(|state| !state.is_solid() && !state.is_liquid())
    };
    (0..24)
        .map(|down| BlockPos::new(top.0.x, top.0.y - down, top.0.z))
        .find(|feet| {
            open(feet)
                && open(&feet.up())
                && world
                    .get_block_state_if_loaded(&feet.down())
                    .is_some_and(|state| state.is_solid())
        })
}

#[cfg(all(test, feature = "full"))]
mod tests;
