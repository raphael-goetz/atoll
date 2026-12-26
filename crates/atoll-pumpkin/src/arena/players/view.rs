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
    position: Vector3<f64>,
    rotation: (f32, f32),
}

impl Watching {
    fn start(player: &Arc<Player>) -> Option<Self> {
        let saved = Self {
            mode: player.gamemode.load(),
            listed: player.tab_list_listed.load(Relaxed),
            position: player.position(),
            rotation: player.rotation(),
        };
        if !switch(player, GameMode::Spectator) {
            return None;
        }
        player.stop_interacting();
        if saved.listed {
            player.set_tab_list_listed(false);
        }
        Some(saved)
    }

    fn finish(&self, player: &Arc<Player>, place: bool) -> bool {
        if player.is_observing() || !player.is_spectator() {
            return true;
        }
        if !switch(player, self.mode) {
            return false;
        }
        if !player.tab_list_listed.load(Relaxed) && self.listed {
            player.set_tab_list_listed(true);
        }
        if place {
            player.request_teleport(self.position, self.rotation.0, self.rotation.1);
        }
        true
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
        !self.hidden && !self.hidden_from.contains(&Session::of(viewer))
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
        player: &Player,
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

    pub(super) fn glow(&self, world: &World, player: &Player, viewer: &Player, glowing: bool) {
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
        if enabled {
            if self
                .state()
                .get(player)
                .is_some_and(|actor| actor.view.watching())
            {
                return true;
            }
            let Some(saved) = Watching::start(player) else {
                return false;
            };
            self.state().actor(player).view.watching = Some(saved);
        } else {
            let saved = self.state().actor(player).view.watching.take();
            if let Some(saved) = saved
                && !saved.finish(player, restore_place)
            {
                self.state().actor(player).view.watching = Some(saved);
                return false;
            }
        }
        {
            let mut state = self.state();
            let actor = state.actor(player);
            actor.down = false;
            actor.condition.release_down(player);
        }
        if let Some(tracked) = world.entity_tracker.get_tracked_entity(player.entity_id()) {
            tracked.update_players(&world.players.load(), world);
        }
        true
    }
}
