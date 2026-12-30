//! Local decisions for one world incarnation. Engine hooks only consult this
//! match's data. Input delivery and guest execution happen on later boundaries.

mod collision;
mod condition;
mod items;
mod view;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak, atomic::Ordering::Relaxed},
};

use atoll_types::play::{MatchInput, PlayerAction};
use pumpkin_core::{
    entity::player::Player,
    world::{World, player_policy::PlayerPolicy},
};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::{
    Hand,
    math::{position::BlockPos, vector3::Vector3},
};
use uuid::Uuid;

use self::{condition::Condition, items::Inventory, view::View};
use super::{lock, presentation::GamePresentation};

/// An identity alone cannot distinguish a reconnect between two game ticks.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Session {
    player: Uuid,
    entity: i32,
}

impl Session {
    fn of(player: &Player) -> Self {
        Self {
            player: player.gameprofile.id,
            entity: player.entity_id(),
        }
    }

    fn online(self, world: &World) -> Option<Arc<Player>> {
        world
            .get_online_player_by_uuid(self.player)
            .filter(|p| p.entity_id() == self.entity && crate::arrival::connected(p))
    }
}

#[derive(Default)]
struct Actor {
    swings: u32,
    weapon: Option<String>,
    connection: Weak<Player>,
    start: Option<Pending<Vector3<f64>>>,
    kit: Option<Pending<Kit>>,
    deferred: BTreeMap<Change, Pending<PlayerAction>>,
    team: u8,
    down: bool,
    condition: Condition,
    view: View,
    inventory: Inventory,
}

type Kit = Vec<(usize, ItemStack)>;

// Only absolute changes can be coalesced and replayed safely. The finite
// set of keys bounds pending work even if many batches arrive together.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Change {
    Health,
    Effect(atoll_types::play::Status),
    Visibility,
}

// Keep the same revocable lease as the originating batch. The next
// capture can precede the cleanup command for a just-ended round.
struct Pending<T> {
    value: T,
    delivery: Option<Weak<()>>,
}

impl<T> Pending<T> {
    fn current(&self) -> bool {
        self.delivery
            .as_ref()
            .is_none_or(|lease| lease.strong_count() != 0)
    }
}

impl Actor {
    fn inactive(&self) -> bool {
        self.down || self.view.watching()
    }

    fn restore(self, world: &World, player: &Arc<Player>) {
        if self.inactive() {
            items::sync_selected(player);
        }
        if self.down {
            // The round can end before the guest answers the down.
            view::return_to_spawn(world, player);
        }
        self.condition.restore(player);
        self.inventory.restore(player);
        self.view.restore(world, player);
    }
}

const INPUTS_PER_TICK: usize = 16;
const BACKLOG: usize = 64;
const PLAYER_SHARE: usize = 8;

/// The bounded queue favours hits when clicks would delay or displace one.
/// Death notifications have reserved space, including after a totem check.
#[derive(Default)]
struct Inputs {
    owner: Option<(u32, u32)>,
    sequence: u64,
    sessions: BTreeMap<Uuid, i32>,
    // Keep combat bound to the connection that took part in it. A replacement
    // cannot act under these identities before the old observations drain.
    departing: BTreeMap<Uuid, i32>,
    ordinary: VecDeque<(u64, Uuid, MatchInput)>,
    shares: BTreeMap<Uuid, usize>,
    pending_lethal: BTreeMap<Uuid, (u64, f32)>,
    downs: VecDeque<Reserved>,
}

struct Reserved {
    after: u64,
    player: Uuid,
    attacker: Option<Uuid>,
    damage: Option<f32>,
    intercepted: bool,
}

impl Inputs {
    fn remember(&mut self, player: &Player) -> Uuid {
        let session = Session::of(player);
        if self
            .sessions
            .get(&session.player)
            .is_some_and(|&entity| entity != session.entity)
        {
            self.leave(session.player);
        }
        self.sessions.insert(session.player, session.entity);
        session.player
    }

    fn producer(event: &MatchInput) -> Uuid {
        match event {
            MatchInput::Hit {
                player, attacker, ..
            } => attacker.unwrap_or(*player),
            MatchInput::ItemUsed { player, .. }
            | MatchInput::BlockUsed { player, .. }
            | MatchInput::Down { player, .. } => *player,
        }
    }

    fn has_share(&self, player: Uuid) -> bool {
        !self.departing.contains_key(&player)
            && self.shares.get(&player).copied().unwrap_or_default() < PLAYER_SHARE
    }

    fn remove(&mut self, index: usize) -> Option<(u64, MatchInput)> {
        let (seq, producer, event) = self.ordinary.remove(index)?;
        if let Some(count) = self.shares.get_mut(&producer) {
            *count -= 1;
            if *count == 0 {
                self.shares.remove(&producer);
            }
        }
        Some((seq, event))
    }

    fn push(&mut self, event: MatchInput) {
        if self.owner.is_none() {
            return;
        }
        self.sequence += 1;
        let producer = Self::producer(&event);
        let hit = matches!(event, MatchInput::Hit { .. });
        if !self.has_share(producer) {
            // A hand can produce both a block click and an item use. Never
            // let those fill the attacker's entire allowance at hit time.
            if !hit || self.departing.contains_key(&producer) {
                return;
            }
            let Some(index) = self.ordinary.iter().rposition(|(_, id, input)| {
                *id == producer && !matches!(input, MatchInput::Hit { .. })
            }) else {
                return;
            };
            self.remove(index);
        }
        if self.ordinary.len() == BACKLOG {
            // A quieter player can displace the busiest player's newest
            // click. An accepted hit takes priority over any click.
            let current = self.shares.get(&producer).copied().unwrap_or_default();
            let Some((index, _)) = self
                .ordinary
                .iter()
                .enumerate()
                .filter(|(_, (_, id, input))| {
                    !matches!(input, MatchInput::Hit { .. })
                        && (hit || self.shares[id] > current + 1)
                })
                .max_by_key(|(_, (_, id, _))| self.shares[id])
            else {
                return;
            };
            self.remove(index);
        }
        *self.shares.entry(producer).or_default() += 1;
        self.ordinary.push_back((self.sequence, producer, event));
    }

    fn hit(&mut self, player: Uuid, attacker: Option<Uuid>, damage: f32, lethal: bool) {
        self.push(MatchInput::Hit {
            player,
            attacker,
            damage,
        });
        if lethal {
            // Death is confirmed later. Even a full ordinary queue must
            // retain the damage for the eventual hit/down pair.
            self.pending_lethal.insert(player, (self.sequence, damage));
        } else {
            self.pending_lethal.remove(&player);
        }
    }

    fn died(&mut self, player: Uuid, attacker: Option<Uuid>) {
        let damage = self.pending_lethal.remove(&player).map(|(seq, damage)| {
            if let Some(index) = self.ordinary.iter().position(|(id, ..)| *id == seq) {
                self.remove(index);
            }
            damage
        });
        self.downs.push_back(Reserved {
            after: self.sequence,
            player,
            attacker,
            damage,
            intercepted: false,
        });
    }

    fn reserve(&mut self, player: Uuid, attacker: Option<Uuid>, damage: f32) {
        self.downs.push_back(Reserved {
            after: self.sequence,
            player,
            attacker,
            damage: Some(damage),
            intercepted: true,
        });
    }

    fn leave(&mut self, id: Uuid) {
        if let Some(entity) = self.sessions.remove(&id)
            && self.in_combat(id)
        {
            self.departing.entry(id).or_insert(entity);
        }
        self.pending_lethal.remove(&id);
        self.ordinary.retain(|(_, _, input)| {
            !matches!(input,
                MatchInput::ItemUsed { player, .. } | MatchInput::BlockUsed { player, .. }
                if *player == id)
        });
        self.shares.clear();
        for (_, producer, _) in &self.ordinary {
            *self.shares.entry(*producer).or_default() += 1;
        }
    }

    fn in_combat(&self, id: Uuid) -> bool {
        self.downs
            .iter()
            .any(|d| d.player == id || d.attacker == Some(id))
            || self.ordinary.iter().any(|(_, _, event)| {
                matches!(event, MatchInput::Hit { player, attacker, .. }
                    if *player == id || *attacker == Some(id))
            })
    }

    fn captured_sessions(&mut self) -> BTreeMap<Uuid, i32> {
        let mut captured = self.sessions.clone();
        for (id, entity) in std::mem::take(&mut self.departing) {
            captured.insert(id, entity);
            if self.in_combat(id) {
                self.departing.insert(id, entity);
            }
        }
        captured
    }

    fn combat_pending(&self) -> bool {
        !self.downs.is_empty()
            || self
                .ordinary
                .iter()
                .any(|(_, _, input)| matches!(input, MatchInput::Hit { .. }))
    }

    fn drain_through(&mut self, after: u64, hits_only: bool, batch: &mut Vec<MatchInput>) {
        while batch.len() < INPUTS_PER_TICK {
            let Some(index) = self.ordinary.iter().position(|(seq, _, event)| {
                *seq <= after && (!hits_only || matches!(event, MatchInput::Hit { .. }))
            }) else {
                break;
            };
            let Some((seq, event)) = self.remove(index) else {
                break;
            };
            if let MatchInput::Hit { player, .. } = &event
                && self
                    .pending_lethal
                    .get(player)
                    .is_some_and(|(id, _)| *id == seq)
            {
                // A totem may have saved the victim, or the death may still
                // be in progress. Never deliver this hit a second time.
                self.pending_lethal.remove(player);
            }
            batch.push(event);
        }
    }

    fn drain(&mut self, owner: Option<(u32, u32)>) -> Vec<MatchInput> {
        // A restart can happen between engine ticks, without an intervening
        // tick with input disabled. Discard the whole previous backlog.
        if owner.is_none() || self.owner != owner {
            *self = Self {
                owner,
                ..Self::default()
            };
            return Vec::new();
        }
        let mut batch = Vec::new();
        let cost = |d: &Reserved| 1 + usize::from(d.damage.is_some());
        let reserved = self
            .downs
            .iter()
            .take(INPUTS_PER_TICK + 1)
            .map(cost)
            .sum::<usize>();
        let backlog = self.ordinary.len() + reserved > INPUTS_PER_TICK;
        while let Some(down) = self.downs.front() {
            // Keep combat in capture order, even when it spans several
            // boundaries. A confirmed lethal pair must stay together.
            let size = cost(down);
            self.drain_through(down.after, backlog, &mut batch);
            if batch.len() + size > INPUTS_PER_TICK {
                return batch;
            }
            let Some(Reserved {
                after,
                player,
                attacker,
                damage,
                ..
            }) = self.downs.pop_front()
            else {
                break;
            };
            // An overtaken pre-death click cannot act after revival.
            if backlog {
                let earlier = self.ordinary.partition_point(|(seq, ..)| *seq <= after);
                for index in (0..earlier).rev() {
                    if self.ordinary[index].1 == player {
                        self.remove(index);
                    }
                }
            }
            if let Some(damage) = damage {
                batch.push(MatchInput::Hit {
                    player,
                    attacker,
                    damage,
                });
            }
            batch.push(MatchInput::Down { player, attacker });
        }
        if backlog {
            self.drain_through(self.sequence, true, &mut batch);
        }
        self.drain_through(self.sequence, false, &mut batch);
        batch
    }
}

#[derive(Default)]
struct State {
    actors: BTreeMap<Session, Actor>,
    denied: [[bool; 16]; 16],
    intercept: bool,
    inputs: Inputs,
}

impl State {
    fn get(&self, player: &Player) -> Option<&Actor> {
        self.actors.get(&Session::of(player))
    }

    fn get_mut(&mut self, player: &Player) -> Option<&mut Actor> {
        self.actors.get_mut(&Session::of(player))
    }

    fn actor(&mut self, player: &Arc<Player>) -> &mut Actor {
        self.actors
            .entry(Session::of(player))
            .or_insert_with(|| Actor {
                connection: Arc::downgrade(player),
                ..Actor::default()
            })
    }

    fn take(&mut self, session: Session) -> (Option<Actor>, Vec<Session>) {
        if self
            .inputs
            .sessions
            .get(&session.player)
            .is_none_or(|&entity| entity == session.entity)
        {
            self.inputs.leave(session.player);
        }
        let changed = self
            .actors
            .iter_mut()
            .filter_map(|(id, actor)| actor.view.forget(session).then_some(*id))
            .collect();
        (self.actors.remove(&session), changed)
    }

    fn permits(&self, victim: &Player, attacker: Option<&Player>) -> bool {
        if self.inputs.departing.contains_key(&victim.gameprofile.id)
            || attacker.is_some_and(|p| self.inputs.departing.contains_key(&p.gameprofile.id))
        {
            return false;
        }
        let target = self.get(victim);
        if target.is_some_and(Actor::inactive) {
            return false;
        }
        let Some(attacker) = attacker else {
            return true;
        };
        if victim.world().uuid != attacker.world().uuid
            || (victim.entity_id() != attacker.entity_id()
                && target.is_some_and(|actor| !actor.view.visible_to(attacker)))
        {
            return false;
        }
        let source = self.get(attacker);
        let side = |actor: Option<&Actor>| actor.map_or(0, |a| usize::from(a.team));
        !source.is_some_and(Actor::inactive) && !self.denied[side(source)][side(target)]
    }
}

#[derive(Default)]
pub(crate) struct GamePlayers {
    // Only the tick-boundary writer, departure and teardown take this lock.
    // A hit, use or tracker callback must never wait for an engine operation.
    retired: Mutex<bool>,
    state: Mutex<State>,
    collisions: Mutex<collision::Collisions>,
    world: OnceLock<Uuid>,
    presentation: OnceLock<Arc<GamePresentation>>,
}

impl GamePlayers {
    pub(super) fn install(self: &Arc<Self>, world: &World, presentation: Arc<GamePresentation>) {
        if self.world.set(world.uuid).is_err()
            || self.presentation.set(presentation).is_err()
            || world.player_policy.set(self.clone()).is_err()
        {
            tracing::error!("A match world already has a player policy");
        }
    }

    fn weapon_allows(&self, player: &Player) -> bool {
        // Drop the policy lock before reading the engine inventory. Capture
        // the stack at the attack, before the next tick can change the kit.
        let weapon = self.state().get(player).and_then(|a| a.weapon.clone());
        weapon.is_none_or(|required| {
            let held = player.inventory.held_item();
            !held.is_empty() && crate::items::game_item_name(&held).as_ref() == Some(&required)
        })
    }

    pub(super) fn swing(&self, player: &Arc<Player>) {
        if !self.weapon_allows(player) {
            return;
        }
        let mut state = self.state();
        if self.attached(player).is_some() && !state.get(player).is_some_and(Actor::inactive) {
            let actor = state.actor(player);
            actor.swings = actor.swings.wrapping_add(1);
        }
    }

    pub(super) fn swings(&self, player: &Player) -> u32 {
        self.state().get(player).map_or(0, |actor| actor.swings)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub(super) fn watchers(&self) -> BTreeSet<(Uuid, i32)> {
        self.state()
            .actors
            .iter()
            .filter(|(_, actor)| actor.view.watching())
            .map(|(session, _)| (session.player, session.entity))
            .collect()
    }

    pub(super) fn pending_downs(&self) -> BTreeMap<Uuid, i32> {
        self.state()
            .actors
            .iter()
            .filter(|(_, actor)| actor.down)
            .map(|(session, _)| (session.player, session.entity))
            .collect()
    }

    // Called with State locked. A concurrent departure either already removed
    // the connection or will reclaim the actor and retain its pending combat.
    fn attached(&self, player: &Player) -> Option<Arc<Player>> {
        let world = player.world();
        if self.world.get() != Some(&world.uuid) || player.is_observing() {
            return None;
        }
        Session::of(player).online(&world)
    }

    pub(crate) fn tick(&self, world: &Arc<World>, owner: Option<(u32, u32)>) -> Vec<MatchInput> {
        self.poll(world, owner, true)
    }

    pub(super) fn poll(
        &self,
        world: &Arc<World>,
        owner: Option<(u32, u32)>,
        ready: bool,
    ) -> Vec<MatchInput> {
        self.capture(world, owner, ready).0
    }

    pub(super) fn capture(
        &self,
        world: &Arc<World>,
        owner: Option<(u32, u32)>,
        ready: bool,
    ) -> (Vec<MatchInput>, BTreeMap<Uuid, i32>, bool) {
        let retired = lock(&self.retired);
        if *retired {
            return Default::default();
        }
        // A game with no persistent changes need not send a clear, and
        // another round can start without an intervening idle boundary.
        let between_rounds = owner.is_none() || self.state().inputs.owner != owner;
        for player in world.players.load().iter() {
            if !crate::arrival::connected(player) {
                continue;
            }
            self.expire(player);
            if (between_rounds || player.needs_respawn_retry())
                && !player.is_observing()
                && player.living_entity.is_dead_or_dying()
            {
                player.request_respawn();
            }
            if player.has_client_loaded()
                && !player.living_entity.is_dead_or_dying()
                && !player.is_respawning()
            {
                let (kit, start) = self
                    .state()
                    .get_mut(player)
                    .map(|actor| (actor.kit.take(), actor.start.take()))
                    .unwrap_or_default();
                let kit = kit.filter(Pending::current);
                let start = start.filter(Pending::current);
                let cost = usize::from(kit.is_some()) + usize::from(start.is_some());
                if cost != 0 && !self.reserve_delivery(cost) {
                    // The client is ready, but the boundary is full. Keep
                    // both leases and try again before the next prop catch-up.
                    if let Some(actor) = self.state().get_mut(player) {
                        actor.kit = kit;
                        actor.start = start;
                    }
                    continue;
                }
                if let Some(kit) = kit {
                    self.equip_now(player, kit.value);
                }
                if let Some(at) = start {
                    player.request_teleport(at.value, 0., 0.);
                }
                self.retry(world, player);
            }
        }
        let mut state = self.state();
        if ready || owner.is_none() || state.inputs.owner != owner {
            let inputs = state.inputs.drain(owner);
            let sessions = if inputs.is_empty() {
                BTreeMap::new()
            } else {
                state.inputs.captured_sessions()
            };
            (inputs, sessions, state.inputs.combat_pending())
        } else {
            (Vec::new(), BTreeMap::new(), state.inputs.combat_pending())
        }
    }

    pub(crate) fn clear(&self, world: &Arc<World>, player: Option<Uuid>) {
        let retired = lock(&self.retired);
        self.release(world, player);
        if player.is_none() && !*retired {
            for p in world.players.load().iter() {
                if crate::arrival::connected(p)
                    && !p.is_observing()
                    && p.living_entity.is_dead_or_dying()
                {
                    p.request_respawn();
                }
            }
        }
    }

    fn reserve_delivery(&self, cost: usize) -> bool {
        self.presentation.get().is_some_and(|p| p.reserve(cost))
    }

    fn retry(&self, world: &World, player: &Player) {
        let changes = self
            .state()
            .get_mut(player)
            .map(|actor| std::mem::take(&mut actor.deferred))
            .unwrap_or_default();
        if changes.is_empty() {
            return;
        }
        let sessions = BTreeMap::from([(player.gameprofile.id, player.entity_id())]);
        for change in changes.into_values().filter(Pending::current) {
            let audience = super::Audience {
                world,
                sessions: Some(&sessions),
                delivery: change.delivery.as_ref(),
            };
            self.deliver(&audience, change.value, true);
        }
    }

    fn awaiting_spawn(&self, player: &Player) -> bool {
        player.living_entity.is_dead_or_dying()
            || player.is_respawning()
            || (!player.has_client_loaded() && player.is_awaiting_teleport())
            || self
                .state()
                .get(player)
                .is_some_and(|a| a.kit.is_some() || a.start.is_some())
    }

    // The actor is owned by a single connection and round. Releasing it
    // discards both commands even if no input subscription was installed.
    pub(super) fn equip<'a>(
        &self,
        world: impl Into<super::Audience<'a>>,
        id: Uuid,
        kit: Kit,
    ) -> bool {
        let world = world.into();
        let retired = lock(&self.retired);
        let Some(player) = world.member(id) else {
            return false;
        };
        if *retired {
            return false;
        }
        let waiting = self.awaiting_spawn(&player);
        if waiting || !self.reserve_delivery(1) {
            self.state().actor(&player).kit = Some(Pending {
                value: kit,
                delivery: world.delivery.cloned(),
            });
            if waiting {
                player.request_respawn();
            }
        } else {
            self.equip_now(&player, kit);
        }
        true
    }

    /// Retain the latest round start through an asynchronous real respawn.
    /// Departure or another release also discards the queued move.
    pub(super) fn teleport<'a>(
        &self,
        world: impl Into<super::Audience<'a>>,
        id: Uuid,
        at: [f64; 3],
    ) -> bool {
        let world = world.into();
        let retired = lock(&self.retired);
        let Some(player) = world.member(id) else {
            return false;
        };
        if *retired {
            return false;
        }
        let [x, y, z] = at;
        let at = Vector3::new(x, y, z);
        if self.awaiting_spawn(&player) {
            self.state().actor(&player).start = Some(Pending {
                value: at,
                delivery: world.delivery.cloned(),
            });
            player.request_respawn();
        } else if self.reserve_delivery(1) {
            if let Some(actor) = self.state().get_mut(&player) {
                actor.condition.end_leap(&player);
            }
            player.request_teleport(at, 0., 0.);
        } else {
            return false;
        }
        true
    }

    pub(crate) fn retire(&self, world: &Arc<World>) {
        let mut retired = lock(&self.retired);
        *retired = true;
        self.release(world, None);
    }

    pub(super) fn clear_connection(&self, world: &World, viewer: &Arc<Player>) {
        let _guard = lock(&self.retired);
        self.release_one(world, viewer);
    }

    fn release_one(&self, world: &World, viewer: &Arc<Player>) {
        let (actor, affected) = self.state().take(Session::of(viewer));
        if let Some(actor) = actor {
            self.sync_collisions(world);
            actor.restore(world, viewer);
        }
        for subject in affected {
            if let Some(tracked) = world.entity_tracker.get_tracked_entity(subject.entity) {
                tracked.update_player(viewer, world);
                tracked.refresh_player_flags(viewer);
            }
        }
    }

    fn release(&self, world: &World, player: Option<Uuid>) {
        if let Some(player) = player {
            let Some(viewer) = world.get_player_by_uuid(player) else {
                self.state().inputs.leave(player);
                return;
            };
            self.release_one(world, &viewer);
            return;
        }
        let released = {
            let mut state = self.state();
            std::mem::take(&mut *state).actors
        };
        self.sync_collisions(world);
        // Release ownership before restoring. Engine transitions may themselves
        // synchronously check this policy, and a repeated cleanup must do nothing.
        // A transfer can already have removed the body from World::players
        // while its departure hook waits here. Restore the original socket.
        for actor in released.into_values() {
            if let Some(player) = actor.connection.upgrade() {
                actor.restore(world, &player);
            }
        }
    }

    pub(crate) fn apply<'a>(
        &self,
        world: impl Into<super::Audience<'a>>,
        action: PlayerAction,
    ) -> bool {
        let retired = lock(&self.retired);
        !*retired && self.deliver(&world.into(), action, false)
    }

    // Both the initial batch and capture hold the retirement guard.
    fn deliver(&self, world: &super::Audience<'_>, action: PlayerAction, retry: bool) -> bool {
        use PlayerAction as A;
        let work = match &action {
            A::Hide { viewer: None, .. } | A::Watch { .. } | A::Revive { .. } => {
                world.public().len().saturating_mul(8)
            }
            A::Hide { .. } | A::Glow { .. } => 8,
            A::Allow { .. }
            | A::Side { .. }
            | A::RequireWeapon { .. }
            | A::Intercept { .. }
            | A::Lock { .. } => 0,
            _ => 1,
        };
        let change = match action {
            A::Hide {
                player,
                viewer: None,
                ..
            } => Some((player, Change::Visibility)),
            A::Effect { player, kind, .. } => Some((player, Change::Effect(kind))),
            A::Health { player, .. } => Some((player, Change::Health)),
            _ => None,
        };
        let charged = if !retry && matches!(change, Some((_, Change::Visibility))) {
            self.presentation
                .get()
                .is_some_and(|p| p.reserve_visibility(work))
        } else {
            self.reserve_delivery(work)
        };
        let online = |id| world.member(id);
        if let Some((id, key)) = change {
            let Some(player) = online(id) else {
                return false;
            };
            let mut state = self.state();
            if !charged {
                if key == Change::Health && player.living_entity.is_dead_or_dying() {
                    return false;
                }
                state.actor(&player).deferred.insert(
                    key,
                    Pending {
                        value: action,
                        delivery: world.delivery.cloned(),
                    },
                );
                return true;
            }
            if let Some(actor) = state.get_mut(&player) {
                actor.deferred.remove(&key);
            }
        } else if !charged {
            // Giving control back to a held body is mandatory cleanup. In
            // particular, a flood must not suppress the host's deadline.
            let (A::Watch { player, .. } | A::Revive { player, .. }) = &action else {
                return false;
            };
            if !online(*player).is_some_and(|p| self.state().get(&p).is_some_and(|a| a.down)) {
                return false;
            }
        }
        // A caught hit leaves one health point. A real death requires the
        // client's respawn handshake, even if a command was queued earlier.
        let alive = |id| online(id).filter(|p| !p.living_entity.is_dead_or_dying());
        match action {
            PlayerAction::Allow { from, to, damage } => {
                let mut state = self.state();
                let Some(cell) = state
                    .denied
                    .get_mut(usize::from(from))
                    .and_then(|row| row.get_mut(usize::from(to)))
                else {
                    return false;
                };
                *cell = !damage;
                drop(state);
                self.sync_collisions(world);
            }
            PlayerAction::Intercept { enabled } => self.state().intercept = enabled,
            PlayerAction::RequireWeapon { player, item } => {
                let Some(player) = online(player) else {
                    return false;
                };
                self.state().actor(&player).weapon = item;
            }
            PlayerAction::Side { player, team } => {
                let Some(player) = online(player).filter(|_| team < 16) else {
                    return false;
                };
                self.state().actor(&player).team = team;
                self.sync_collisions(world);
            }
            PlayerAction::Effect {
                player,
                kind,
                ticks,
                level,
            } => {
                return online(player).is_some_and(|p| self.effect(&p, kind, ticks, level));
            }
            PlayerAction::Health {
                player,
                current,
                maximum,
            } => {
                let Some(player) = alive(player) else {
                    return false;
                };
                self.state().actor(&player).condition.save_health(&player);
                player.set_max_health(maximum);
                player.set_health(current);
            }
            PlayerAction::Heal { player, amount } => {
                let Some(player) = alive(player) else {
                    return false;
                };
                self.state().actor(&player).condition.save_health(&player);
                player.heal(amount);
            }
            PlayerAction::Push {
                player,
                velocity: [x, y, z],
            }
            | PlayerAction::Leap {
                player,
                velocity: [x, y, z],
            } => {
                let Some(player) = online(player) else {
                    return false;
                };
                if matches!(action, A::Leap { .. }) {
                    if player.living_entity.is_dead_or_dying() || y <= 0. {
                        return false;
                    }
                    self.state().actor(&player).condition.leap(&player);
                }
                player.set_velocity(Vector3::new(x, y, z));
                if y > 0.
                    && let Some(client) = player.client.java()
                {
                    client.reset_flying_ticks();
                }
            }
            PlayerAction::Hold { player, still } => {
                let Some(player) = online(player) else {
                    return false;
                };
                self.hold(&player, still);
            }
            PlayerAction::Watch { player, enabled } => {
                return alive(player).is_some_and(|p| self.watch(world, &p, enabled, true));
            }
            PlayerAction::Revive {
                player,
                at: [x, y, z],
            } => {
                let Some(player) = alive(player) else {
                    return false;
                };
                if !self.watch(world, &player, false, false) {
                    return false;
                }
                player.living_entity.reset_respawn_motion();
                let (yaw, pitch) = player.rotation();
                player.request_teleport(Vector3::new(x, y, z), yaw, pitch);
                player.set_health(player.living_entity.get_max_health());
            }
            PlayerAction::Hide {
                player,
                viewer,
                hidden,
            } => {
                let Some(player) = online(player) else {
                    return false;
                };
                return self.hide(world, &player, viewer, hidden);
            }
            PlayerAction::Glow {
                player,
                viewer,
                glowing,
            } => {
                let (Some(player), Some(viewer)) = (online(player), online(viewer)) else {
                    return false;
                };
                self.glow(world, &player, &viewer, glowing);
            }
            PlayerAction::Lock {
                player,
                slot,
                locked,
            } => {
                let Some(player) = online(player).filter(|_| slot <= 40) else {
                    return false;
                };
                self.state().actor(&player).inventory.lock(slot, locked);
            }
            PlayerAction::Cooldown {
                player,
                item,
                ticks,
            } => {
                return online(player).is_some_and(|p| self.cooldown(&p, &item, ticks));
            }
        }
        true
    }
}

impl PlayerPolicy for GamePlayers {
    fn hunger(&self) -> bool {
        self.presentation
            .get()
            .is_none_or(|p| p.rules.hunger.load(Relaxed))
    }

    fn may_place(&self) -> bool {
        self.presentation
            .get()
            .is_none_or(|p| p.rules.placing.load(Relaxed))
    }

    fn may_break(&self) -> bool {
        self.presentation
            .get()
            .is_none_or(|p| p.rules.breaking.load(Relaxed))
    }

    fn allow_drops(&self) -> bool {
        self.presentation
            .get()
            .is_none_or(|p| p.rules.drops.load(Relaxed))
    }

    fn allow_damage(&self, victim: &Player, attacker: Option<&Player>) -> bool {
        attacker.is_none_or(|p| self.weapon_allows(p)) && self.state().permits(victim, attacker)
    }

    fn hit(&self, victim: &Player, attacker: Option<&Player>, damage: f32, lethal: bool) -> bool {
        let mut state = self.state();
        if state.inputs.owner.is_none() {
            return false;
        }
        let Some(connection) = self.attached(victim) else {
            return false;
        };
        let player = state.inputs.remember(victim);
        let attacker = attacker
            .filter(|p| self.attached(p).is_some())
            .map(|p| state.inputs.remember(p));
        if state.inputs.departing.contains_key(&player)
            || attacker.is_some_and(|id| state.inputs.departing.contains_key(&id))
        {
            return false;
        }
        if lethal && state.intercept {
            let actor = state.actor(&connection);
            if !actor.down {
                actor.down = true;
                actor.deferred.remove(&Change::Health);
                actor.condition.down(victim);
                state.inputs.reserve(player, attacker, damage);
                drop(state);
                victim.stop_interacting();
                victim.close_handled_screen();
            }
            return true;
        }
        state.inputs.hit(player, attacker, damage, lethal);
        false
    }

    fn died(&self, victim: &Player, attacker: Option<&Player>) {
        let mut state = self.state();
        if let Some(actor) = state.get_mut(victim) {
            actor.deferred.remove(&Change::Health);
            actor.condition.end_leap(victim);
            actor.condition.after_death();
        }
        if state.inputs.owner.is_none() || self.attached(victim).is_none() {
            return;
        }
        let player = state.inputs.remember(victim);
        let attacker = attacker
            .filter(|p| self.attached(p).is_some())
            .map(|p| state.inputs.remember(p));
        if !state.inputs.departing.contains_key(&player) {
            let attacker = attacker.filter(|id| !state.inputs.departing.contains_key(id));
            state.inputs.died(player, attacker);
        }
    }

    fn may_interact(&self, player: &Player) -> bool {
        !player.living_entity.is_dead_or_dying()
            && !self.state().get(player).is_some_and(Actor::inactive)
    }

    fn locked_slots(&self, player: &Player) -> u64 {
        self.state()
            .get(player)
            .map_or(0, |actor| actor.inventory.locks())
    }

    fn use_item(
        &self,
        player: &Player,
        hand: Hand,
        stack: &ItemStack,
        at: Option<BlockPos>,
        sequence: i32,
    ) -> bool {
        // Record the click first, even when the carrier may not be placed.
        self.used(player, hand, stack, at, sequence)
            && (at.is_none() || crate::items::vanilla_block_use(stack))
    }

    fn visible_to(&self, player: &Player, viewer: &Player) -> bool {
        self.state()
            .get(player)
            .is_none_or(|actor| actor.view.visible_to(viewer))
    }

    fn glowing_to(&self, player: &Player, viewer: &Player) -> bool {
        self.state()
            .get(player)
            .is_some_and(|actor| actor.view.glowing_to(viewer))
    }

    fn departed(&self, world: &World, player: &Arc<Player>) {
        if let Some(presentation) = self.presentation.get() {
            presentation.departed(player);
        }
        let _guard = lock(&self.retired);
        let (actor, _) = self.state().take(Session::of(player));
        if let Some(actor) = actor {
            actor.restore(world, player);
        }
    }
}

#[cfg(test)]
mod tests;
