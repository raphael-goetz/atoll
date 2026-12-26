//! Pairing controls the whole body including the items it carries. The
//! private outline is a per-viewer override on the ordinary shared flags.

use std::{
    collections::BTreeSet,
    sync::{Arc, atomic::Ordering::Relaxed},
};

use pumpkin_core::{entity::player::Player, world::World};
use pumpkin_util::{GameMode, math::vector3::Vector3};
use uuid::Uuid;

use super::{GamePlayers, Session};

struct Watching {
    mode: GameMode,
    listed: bool,
    // Only a voluntary watcher has a safe place to return to.
    origin: Option<(Vector3<f64>, f32, f32)>,
}

impl Watching {
    fn start(player: &Arc<Player>, down: bool) -> Option<Self> {
        let saved = Self {
            mode: player.gamemode.load(),
            listed: player.tab_list_listed.load(Relaxed),
            origin: (!down).then(|| {
                let (yaw, pitch) = player.rotation();
                (player.position(), yaw, pitch)
            }),
        };
        if !switch(player, GameMode::Spectator) {
            return None;
        }
        player.stop_interacting();
        if !down {
            player.close_handled_screen();
        }
        if saved.listed {
            player.set_tab_list_listed(false);
        }
        Some(saved)
    }

    fn finish(&self, player: &Arc<Player>, place: bool) -> bool {
        if player.is_observing() {
            return true;
        }
        // An operator may already have changed the mode. The game still
        // owns its tab-list change, but no longer owns the player's place.
        let spectator = player.is_spectator();
        if spectator && !switch(player, self.mode) {
            return false;
        }
        if !player.tab_list_listed.load(Relaxed) && self.listed {
            player.set_tab_list_listed(true);
        }
        if place && spectator {
            if let Some((at, yaw, pitch)) = self.origin {
                player.request_teleport(at, yaw, pitch);
            } else {
                return_to_spawn(&player.world(), player);
            }
        }
        true
    }
}

pub(super) fn return_to_spawn(world: &World, player: &Arc<Player>) {
    if !player.is_observing() && Session::of(player).online(world).is_some() {
        player.living_entity.reset_respawn_motion();
        let (at, yaw, pitch) = crate::tick::spawn_pose(world);
        player.request_teleport(at, yaw, pitch);
    }
}

fn switch(player: &Arc<Player>, mode: GameMode) -> bool {
    player.gamemode.load() == mode
        || (player.set_observer_gamemode(mode) && player.gamemode.load() == mode)
}

#[derive(Default)]
pub(super) struct View {
    hidden: bool,
    hidden_from: BTreeSet<Session>,
    glowing_for: BTreeSet<Session>,
    watching: Option<Watching>,
}

impl View {
    pub(super) fn watching(&self) -> bool {
        self.watching.is_some()
    }

    pub(super) fn visible_to(&self, viewer: &Player) -> bool {
        !self.hidden
            && (!self.watching() || viewer.is_spectator())
            && !self.hidden_from.contains(&Session::of(viewer))
    }

    pub(super) fn glowing_to(&self, viewer: &Player) -> bool {
        self.glowing_for.contains(&Session::of(viewer))
    }

    pub(super) fn forget(&mut self, viewer: Session) -> bool {
        self.hidden_from.remove(&viewer) | self.glowing_for.remove(&viewer)
    }

    pub(super) fn restore(self, world: &World, player: &Arc<Player>) {
        let present = Session::of(player).online(world).is_some();
        if let Some(saved) = &self.watching {
            saved.finish(player, present);
        }
        if !present {
            return;
        }
        if self.watching() {
            refresh_spectators(world, player);
        }
        if let Some(tracked) = world.entity_tracker.get_tracked_entity(player.entity_id()) {
            if self.hidden || self.watching.is_some() || !self.hidden_from.is_empty() {
                tracked.update_players(&world.players.load(), world);
            }
            for viewer in self.glowing_for {
                if let Some(viewer) = viewer.online(world) {
                    tracked.refresh_player_flags(&viewer);
                }
            }
        }
    }
}

// Changing mode affects both directions. Re-evaluate only other spectators,
// whose visibility depends on the viewer's mode even when nobody moved.
fn refresh_spectators(world: &World, viewer: &Arc<Player>) {
    for other in world.players.load().iter() {
        if other.entity_id() != viewer.entity_id()
            && other.is_spectator()
            && let Some(tracked) = world.entity_tracker.get_tracked_entity(other.entity_id())
        {
            tracked.update_player(viewer, world);
        }
    }
}

fn set(set: &mut BTreeSet<Session>, target: Session, value: bool) -> bool {
    if value {
        set.insert(target)
    } else {
        set.remove(&target)
    }
}

impl GamePlayers {
    pub(super) fn hide(
        &self,
        world: &World,
        player: &Arc<Player>,
        viewer: Option<Uuid>,
        hidden: bool,
    ) -> bool {
        let tracked = world.entity_tracker.get_tracked_entity(player.entity_id());
        if let Some(id) = viewer {
            let Some(viewer) = world.get_player_by_uuid(id).filter(|v| !v.is_observing()) else {
                return false;
            };
            let changed = set(
                &mut self.state().actor(player).view.hidden_from,
                Session::of(&viewer),
                hidden,
            );
            if changed && let Some(tracked) = tracked {
                tracked.update_player(&viewer, world);
            }
        } else {
            let changed = {
                let mut state = self.state();
                let view = &mut state.actor(player).view;
                std::mem::replace(&mut view.hidden, hidden) != hidden
            };
            if changed && let Some(tracked) = tracked {
                tracked.update_players(&world.players.load(), world);
            }
        }
        true
    }

    pub(super) fn glow(&self, world: &World, player: &Arc<Player>, viewer: &Player, glowing: bool) {
        let changed = set(
            &mut self.state().actor(player).view.glowing_for,
            Session::of(viewer),
            glowing,
        );
        if changed
            && let Some(tracked) = world.entity_tracker.get_tracked_entity(player.entity_id())
        {
            tracked.refresh_player_flags(viewer);
        }
    }

    pub(super) fn watch(
        &self,
        world: &World,
        player: &Arc<Player>,
        enabled: bool,
        restore_place: bool,
    ) -> bool {
        let (down, watching) = self
            .state()
            .get(player)
            .map_or((false, false), |actor| (actor.down, actor.view.watching()));
        if enabled {
            if watching {
                return true;
            }
            let Some(saved) = Watching::start(player, down) else {
                return false;
            };
            self.state().actor(player).view.watching = Some(saved);
        } else {
            let saved = self.state().actor(player).view.watching.take();
            let eliminated = down || saved.as_ref().is_some_and(|seat| seat.origin.is_none());
            if let Some(saved) = saved
                && !saved.finish(player, restore_place)
            {
                self.state().actor(player).view.watching = Some(saved);
                return false;
            }
            if eliminated && restore_place {
                player.set_health(player.living_entity.get_max_health());
            }
            if down && restore_place {
                return_to_spawn(world, player);
            }
        }
        {
            let mut state = self.state();
            let actor = state.actor(player);
            actor.condition.release_down(player);
            if std::mem::take(&mut actor.down) {
                // A scripted revive can arrive before a backlogged callback.
                state
                    .inputs
                    .downs
                    .retain(|down| !down.intercepted || down.player != player.gameprofile.id);
            }
        }
        if !enabled && (down || watching || !restore_place) {
            super::items::sync_selected(player);
        }
        if let Some(tracked) = world.entity_tracker.get_tracked_entity(player.entity_id()) {
            tracked.update_players(&world.players.load(), world);
        }
        refresh_spectators(world, player);
        true
    }
}
