//! Connection-bound events. A late leave from a replaced socket cannot
//! interrupt the player's new scene.

use std::sync::{Arc, Weak};

use pumpkin_core::{
    entity::player::Player,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        player::{
            player_changed_world::PlayerChangedWorldEvent,
            player_command_preprocess::PlayerCommandPreprocessEvent,
            player_input::PlayerInputEvent, player_leave::PlayerLeaveEvent,
            player_respawn::PlayerRespawnEvent,
        },
        server::server_tick_end::ServerTickEndEvent,
    },
    server::Server,
};
use pumpkin_protocol::java::server::play::SPlayerInput;
use pumpkin_util::{
    permission::{Permission, PermissionDefault, PermissionLvl},
    text::TextComponent,
};

use super::{Runtime, SCENE_PERMISSION, SceneEnd};

struct Hooks(Weak<Runtime>);

pub(super) fn install(server: &Server, runtime: &Arc<Runtime>) {
    let manager = &server.plugin_manager;
    let hooks = Arc::new(Hooks(Arc::downgrade(runtime)));
    manager.register_blocking::<ServerTickEndEvent, _>(hooks.clone(), EventPriority::Normal, None);
    manager.register_blocking::<PlayerInputEvent, _>(hooks.clone(), EventPriority::Highest, None);
    manager.register_blocking::<PlayerLeaveEvent, _>(hooks.clone(), EventPriority::Lowest, None);
    manager.register_blocking::<PlayerRespawnEvent, _>(hooks.clone(), EventPriority::Lowest, None);
    manager.register_blocking::<PlayerChangedWorldEvent, _>(
        hooks.clone(),
        EventPriority::Lowest,
        None,
    );
    // Installed once per engine. An embedding host can have registered a
    // stricter default already.
    let _ = server
        .permission_manager
        .register_permission(Permission::new(
            SCENE_PERMISSION,
            "Play or stop a private scene",
            PermissionDefault::Op(PermissionLvl::Three),
        ));
    manager.register_blocking::<PlayerCommandPreprocessEvent, _>(
        hooks,
        EventPriority::Highest,
        None,
    );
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
        if reason != SceneEnd::Skipped || p.timeline.skippable() {
            state.end(&runtime, viewer, reason);
        }
        true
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

impl EventRwHandler<PlayerCommandPreprocessEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PlayerCommandPreprocessEvent,
    ) -> BoxFuture<'a, ()> {
        let mut args = event.command.split_whitespace();
        if !event.cancelled
            && args.next() == Some("scene")
            && let Some(runtime) = self.0.upgrade()
        {
            event.cancelled = true;
            let response = command(&runtime, server, &event.player, &args.collect::<Vec<_>>());
            event
                .player
                .send_system_message(&TextComponent::text(response));
        }
        Box::pin(async {})
    }
}

fn command(runtime: &Runtime, server: &Server, staff: &Arc<Player>, args: &[&str]) -> String {
    if !server.permission_manager.has_permission(
        &staff.gameprofile.id,
        SCENE_PERMISSION,
        staff.permission_lvl.load(),
    ) {
        return "You cannot manage scenes.".into();
    }
    let (scene, target) = match args {
        ["play", name, rest @ ..] if rest.len() <= 1 => (Some(*name), rest.first()),
        ["stop", rest @ ..] if rest.len() <= 1 => (None, rest.first()),
        _ => return "Use /scene play <key> [player] or /scene stop [player].".into(),
    };
    let viewer = if let Some(name) = target {
        let Some(p) = server
            .get_player_by_name(name)
            .filter(|p| Arc::ptr_eq(&p.world(), &staff.world()))
        else {
            return "That viewer is not in this world.".into();
        };
        p.gameprofile.id
    } else {
        staff.gameprofile.id
    };
    let mut state = runtime.state();
    if let Some(key) = scene {
        let Some(id) = key
            .parse::<atoll_content::Key>()
            .ok()
            .and_then(|key| state.catalog.as_ref()?.keys.get(&key).copied())
        else {
            return "The scene is not in the active release.".into();
        };
        match state.play(runtime, server, viewer, id) {
            Ok(()) => "Scene started.".into(),
            Err(error) => error.to_string(),
        }
    } else if state.end(runtime, viewer, SceneEnd::Stopped) {
        "Scene stopped.".into()
    } else {
        "No scene is playing.".into()
    }
}
