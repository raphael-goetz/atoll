//! Connection-bound events. A late leave from a replaced socket cannot
//! interrupt the player's new scene.

use std::sync::{Arc, Weak};

use pumpkin_core::{
    entity::player::Player,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        player::{
            player_changed_world::PlayerChangedWorldEvent, player_input::PlayerInputEvent,
            player_leave::PlayerLeaveEvent, player_respawn::PlayerRespawnEvent,
        },
        server::server_tick_end::ServerTickEndEvent,
    },
    server::Server,
};
use pumpkin_protocol::java::server::play::SPlayerInput;

use super::{Runtime, SceneEnd};

struct Hooks(Weak<Runtime>);

pub(super) fn install(server: &Server, runtime: &Arc<Runtime>) {
    let manager = &server.plugin_manager;
    let hooks = Arc::new(Hooks(Arc::downgrade(runtime)));
    manager.register_blocking::<ServerTickEndEvent, _>(hooks.clone(), EventPriority::Normal, None);
    manager.register_blocking::<PlayerInputEvent, _>(hooks.clone(), EventPriority::Highest, None);
    manager.register_blocking::<PlayerLeaveEvent, _>(hooks.clone(), EventPriority::Lowest, None);
    manager.register_blocking::<PlayerRespawnEvent, _>(hooks.clone(), EventPriority::Lowest, None);
    manager.register_blocking::<PlayerChangedWorldEvent, _>(hooks, EventPriority::Lowest, None);
}

impl EventRwHandler<ServerTickEndEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        if let Some(runtime) = self.0.upgrade() {
            runtime.tick(server);
        }
        Box::pin(async {})
    }
}

impl Hooks {
    fn interrupt(&self, player: &Arc<Player>, reason: SceneEnd) -> bool {
        let Some(runtime) = self.0.upgrade() else {
            return false;
        };
        let mut state = runtime.state();
        let viewer = player.gameprofile.id;
        let Some(p) = state
            .playing
            .get(&viewer)
            .filter(|p| Arc::ptr_eq(&p.player, player))
        else {
            return false;
        };
        if reason == SceneEnd::Skipped && !p.timeline.skippable() {
            return p
                .camera
                .attached()
                .is_some_and(|id| player.camera_target_id.load() == Some(id));
        }
        state.end(&runtime, viewer, reason)
    }
}

impl EventRwHandler<PlayerInputEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInputEvent,
    ) -> BoxFuture<'a, ()> {
        // Pumpkin exposes the held input mask in binary. Consume sneak
        // before it can detach a spectator or dismount a furniture seat.
        if !event.cancelled
            && u8::from_str_radix(&event.input, 2)
                .is_ok_and(|keys| keys & SPlayerInput::SNEAK as u8 != 0)
            && self.interrupt(&event.player, SceneEnd::Skipped)
        {
            event.cancelled = true;
        }
        Box::pin(async {})
    }
}

impl EventRwHandler<PlayerLeaveEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerLeaveEvent,
    ) -> BoxFuture<'a, ()> {
        self.interrupt(&event.player, SceneEnd::Disconnected);
        Box::pin(async {})
    }
}

impl EventRwHandler<PlayerRespawnEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerRespawnEvent,
    ) -> BoxFuture<'a, ()> {
        self.interrupt(&event.player, SceneEnd::Death);
        Box::pin(async {})
    }
}

impl EventRwHandler<PlayerChangedWorldEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerChangedWorldEvent,
    ) -> BoxFuture<'a, ()> {
        self.interrupt(&event.player, SceneEnd::Transfer);
        Box::pin(async {})
    }
}
