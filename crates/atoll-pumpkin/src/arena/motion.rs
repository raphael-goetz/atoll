//! Sample a swing counter instead of putting every click into the input queue.

use std::sync::{Arc, Weak};

use pumpkin_core::{
    entity::{EntityBase, player::Player},
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        player::player_animation::{PlayerAnimationEvent, PlayerAnimationType},
    },
    server::Server,
};

use super::{Arena, MatchActions};

struct Swings(Weak<Arena>);

pub(super) fn listen(server: &Server, arena: &Arc<Arena>) {
    server
        .plugin_manager
        .register_blocking::<PlayerAnimationEvent, _>(
            Arc::new(Swings(Arc::downgrade(arena))),
            EventPriority::Highest,
            None,
        );
}

impl EventRwHandler<PlayerAnimationEvent> for Swings {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerAnimationEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !event.cancelled
                && event.animation_type == PlayerAnimationType::ArmSwingMain
                && let Some(arena) = self.0.upgrade()
                && let Some(id) = arena.match_of(event.player.world().uuid)
                && let Some(actions) = arena.game_actions(id)
            {
                actions.players.swing(&event.player);
            }
        })
    }
}

impl MatchActions<'_> {
    pub(crate) fn motion(&self, player: &Player) -> (bool, bool, u32) {
        let entity = player.get_entity();
        (
            entity.is_sneaking(),
            entity.is_sprinting(),
            self.players.swings(player),
        )
    }
}
