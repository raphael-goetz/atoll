//! A viewer's choice belongs to the server. A guest cannot read it or
//! override it, and changing matches or reconnecting keeps it on this server.

use std::{collections::HashSet, sync::Arc};

use pumpkin_core::{
    entity::player::Player,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        player::player_command_preprocess::PlayerCommandPreprocessEvent,
    },
    server::Server,
};
use pumpkin_util::text::TextComponent;
use uuid::Uuid;

use super::{Services, lock};

#[derive(Default)]
pub(super) struct Preference {
    disabled: HashSet<Uuid>,
}

impl Services {
    pub(crate) fn listen_for_preferences(&self, server: &Server) {
        server
            .plugin_manager
            .register_blocking::<PlayerCommandPreprocessEvent, _>(
                Arc::new(self.clone()),
                EventPriority::Highest,
                None,
            );
    }

    pub(crate) fn pictures_enabled(&self, player: &Player) -> bool {
        !lock(&self.0)
            .pictures
            .disabled
            .contains(&player.gameprofile.id)
    }

    fn set_pictures(&self, id: Uuid, enabled: bool) {
        let mut services = lock(&self.0);
        if enabled {
            services.pictures.disabled.remove(&id);
        } else {
            services.pictures.disabled.insert(id);
        }
    }
}

impl EventRwHandler<PlayerCommandPreprocessEvent> for Services {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerCommandPreprocessEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.cancelled {
                return;
            }
            let enabled = match event.command.trim() {
                "pictures off" => false,
                "pictures on" => true,
                _ => return,
            };
            event.cancelled = true;
            self.set_pictures(event.player.gameprofile.id, enabled);
            event.player.send_system_message(&TextComponent::text(if enabled {
                "Game pictures and lightning are on. Automatic scenes are on."
            } else {
                "Game pictures and lightning are off on this server. Automatic scenes are off. Use /pictures on to restore them."
            }));
        })
    }
}
