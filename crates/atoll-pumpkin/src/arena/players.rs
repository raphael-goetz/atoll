//! Local decisions for one world incarnation. Engine hooks only consult this
//! match's data. Input delivery and guest execution happen on later boundaries.

mod condition;
mod items;
mod view;

use std::{
    collections::{BTreeMap, VecDeque},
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
            .filter(|p| p.entity_id() == self.entity)
    }
}

#[derive(Default)]
struct Actor {
    connection: Weak<Player>,
    team: u8,
    down: bool,
    condition: Condition,
    view: View,
    inventory: Inventory,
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

/// An intercepted death cannot be dropped behind clicks. Each downed player
/// owns at most one pair, and its hit and down are delivered together.
#[derive(Default)]
struct Inputs {
    owner: Option<(u32, u32)>,
    sequence: u64,
    ordinary: VecDeque<(u64, MatchInput)>,
    downs: VecDeque<Reserved>,
}

struct Reserved {
    after: u64,
    player: Uuid,
    attacker: Option<Uuid>,
    damage: f32,
}

impl Inputs {
    fn push(&mut self, event: MatchInput) {
        if self.owner.is_some() && self.ordinary.len() < BACKLOG {
            self.sequence += 1;
            self.ordinary.push_back((self.sequence, event));
        }
    }

    fn reserve(&mut self, player: Uuid, attacker: Option<Uuid>, damage: f32) {
        self.downs.push_back(Reserved {
            after: self.sequence,
            player,
            attacker,
            damage,
        });
    }

    fn leave(&mut self, id: Uuid) {
        self.ordinary.retain_mut(|(_, input)| match input {
            MatchInput::ItemUsed { player, .. } | MatchInput::BlockUsed { player, .. } => {
                *player != id
            }
            MatchInput::Hit {
                player, attacker, ..
            }
            | MatchInput::Down { player, attacker } => {
                if *attacker == Some(id) {
                    *attacker = None;
                }
                *player != id
            }
        });
        self.downs.retain_mut(|down| {
            if down.attacker == Some(id) {
                down.attacker = None;
            }
            down.player != id
        });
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
        let backlog = self.ordinary.len() + 2 * self.downs.len() > INPUTS_PER_TICK;
        while batch.len() + 2 <= INPUTS_PER_TICK {
            let Some(Reserved {
                after,
                player,
                attacker,
                damage,
            }) = self.downs.pop_front()
            else {
                break;
            };
            // Preserve capture order unless clicks would defer a downed player.
            if !backlog {
                let earlier = self.ordinary.partition_point(|(seq, _)| *seq <= after);
                batch.extend(self.ordinary.drain(..earlier).map(|(_, event)| event));
            }
            batch.push(MatchInput::Hit {
                player,
                attacker,
                damage,
            });
            batch.push(MatchInput::Down { player, attacker });
        }
        let count = self.ordinary.len().min(INPUTS_PER_TICK - batch.len());
        batch.extend(self.ordinary.drain(..count).map(|(_, event)| event));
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
        self.inputs.leave(session.player);
        let changed = self
            .actors
            .iter_mut()
            .filter_map(|(id, actor)| actor.view.forget(session).then_some(*id))
            .collect();
        (self.actors.remove(&session), changed)
    }

    fn permits(&self, victim: &Player, attacker: Option<&Player>) -> bool {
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

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    // Called with State locked. A concurrent departure either already removed
    // the connection or will reclaim the actor and purge these observations.
    fn attached(&self, player: &Player) -> Option<Arc<Player>> {
        let world = player.world();
        if self.world.get() != Some(&world.uuid) || player.is_observing() {
            return None;
        }
        Session::of(player).online(&world)
    }

    pub(crate) fn tick(&self, world: &Arc<World>, owner: Option<(u32, u32)>) -> Vec<MatchInput> {
        let retired = lock(&self.retired);
        if *retired {
            return Vec::new();
        }
        for player in world.players.load().iter() {
            self.expire(player);
        }
        self.state().inputs.drain(owner)
    }

    pub(crate) fn clear(&self, world: &Arc<World>, player: Option<Uuid>) {
        let _guard = lock(&self.retired);
        self.release(world, player);
    }

    pub(crate) fn retire(&self, world: &Arc<World>) {
        let mut retired = lock(&self.retired);
        *retired = true;
        self.release(world, None);
    }

    fn release(&self, world: &World, player: Option<Uuid>) {
        if let Some(player) = player {
            let Some(viewer) = world.get_player_by_uuid(player) else {
                self.state().inputs.leave(player);
                return;
            };
            let (actor, affected) = self.state().take(Session::of(&viewer));
            if let Some(actor) = actor {
                actor.restore(world, &viewer);
            }
            for subject in affected {
                if let Some(tracked) = world.entity_tracker.get_tracked_entity(subject.entity) {
                    tracked.update_player(&viewer, world);
                    tracked.refresh_player_flags(&viewer);
                }
            }
            return;
        }
        let released = {
            let mut state = self.state();
            std::mem::take(&mut *state).actors
        };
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

    pub(crate) fn apply(&self, world: &Arc<World>, action: PlayerAction) -> bool {
        let retired = lock(&self.retired);
        if *retired {
            return false;
        }
        let online = |id| world.get_player_by_uuid(id).filter(|p| !p.is_observing());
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
            }
            PlayerAction::Intercept { enabled } => self.state().intercept = enabled,
            PlayerAction::Side { player, team } => {
                let Some(player) = online(player).filter(|_| team < 16) else {
                    return false;
                };
                self.state().actor(&player).team = team;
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
            } => {
                let Some(player) = online(player) else {
                    return false;
                };
                player.set_velocity(Vector3::new(x, y, z));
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
        self.state().permits(victim, attacker)
    }

    fn hit(&self, victim: &Player, attacker: Option<&Player>, damage: f32, lethal: bool) -> bool {
        let mut state = self.state();
        if state.inputs.owner.is_none() {
            return false;
        }
        let Some(connection) = self.attached(victim) else {
            return false;
        };
        let player = victim.gameprofile.id;
        let attacker = attacker.map(|p| p.gameprofile.id);
        if lethal && state.intercept {
            let actor = state.actor(&connection);
            if !actor.down {
                actor.down = true;
                actor.condition.down(victim);
                state.inputs.reserve(player, attacker, damage);
                drop(state);
                victim.stop_interacting();
                victim.close_handled_screen();
            }
            return true;
        }
        state.inputs.push(MatchInput::Hit {
            player,
            attacker,
            damage,
        });
        false
    }

    fn died(&self, victim: &Player, attacker: Option<&Player>) {
        let mut state = self.state();
        if let Some(actor) = state.get_mut(victim) {
            actor.condition.after_death();
        }
        if state.inputs.owner.is_none() || self.attached(victim).is_none() {
            return;
        }
        state.inputs.push(MatchInput::Down {
            player: victim.gameprofile.id,
            attacker: attacker.map(|p| p.gameprofile.id),
        });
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
        self.used(player, hand, stack, at, sequence)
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
