//! Staff observation at the tick boundary: capture the staff character, check
//! readiness, apply the spectator camera or teleport, and restore. The
//! control plane's state machine (`atoll_moderation::observe`) decides when
//! each step may run; these hooks only carry it out on this server.

use std::sync::{Arc, atomic::Ordering::Relaxed};

use atoll_moderation::observe::{GameMode, Snapshot};
use atoll_types::InstanceId;
use pumpkin_core::entity::player::Player;
use pumpkin_util::{GameMode as Engine, math::vector3::Vector3};
use uuid::Uuid;

use super::TickContext;

fn mode(engine: Engine) -> GameMode {
    match engine {
        Engine::Survival => GameMode::Survival,
        Engine::Creative => GameMode::Creative,
        Engine::Adventure => GameMode::Adventure,
        Engine::Spectator => GameMode::Spectator,
    }
}

fn engine(mode: GameMode) -> Engine {
    match mode {
        GameMode::Survival => Engine::Survival,
        GameMode::Creative => Engine::Creative,
        GameMode::Adventure => Engine::Adventure,
        GameMode::Spectator => Engine::Spectator,
    }
}

fn world_name(player: &Player) -> String {
    player.world().dimension.minecraft_name.to_owned()
}

impl TickContext<'_> {
    fn present(&self, uuid: Uuid) -> Option<Arc<Player>> {
        self.server
            .get_player_by_uuid(uuid)
            .filter(|p| !p.client.closed() && p.client_loaded.load(Relaxed))
    }

    /// Capture the staff character's state on this server before anything
    /// changes. `server` names this instance in the snapshot.
    pub fn observer_snapshot(&self, staff: Uuid, server: InstanceId) -> Option<Snapshot> {
        let player = self.present(staff)?;
        let entity = &player.living_entity.entity;
        let position = entity.pos.load();
        Some(Snapshot {
            server,
            world: world_name(&player),
            position: [position.x, position.y, position.z],
            rotation: [entity.yaw.load(), entity.pitch.load()],
            game_mode: mode(player.gamemode.load()),
            own_camera: player.camera_target_id.load().is_none(),
            visible: !entity.invisible.load(Relaxed),
        })
    }

    /// Both the staff character and the target are loaded on this server.
    /// Nothing changes; the camera moves only in [Self::apply_observation].
    pub fn observation_ready(&self, staff: Uuid, target: Uuid) -> bool {
        staff != target && self.present(staff).is_some() && self.present(target).is_some()
    }

    /// Hide the staff character and move it to the target. Spectate also
    /// switches to spectator mode and attaches the camera to the target.
    /// Returns false, changing nothing, if either player is missing.
    pub fn apply_observation(&self, staff: Uuid, target: Uuid, spectate: bool) -> bool {
        let (Some(observer), Some(observed)) = (self.present(staff), self.present(target)) else {
            return false;
        };
        if !Arc::ptr_eq(&observer.world(), &observed.world()) {
            return false;
        }
        let entity = &observed.living_entity.entity;
        let to = entity.pos.load();
        if spectate && !observer.set_gamemode(Engine::Spectator) {
            return false;
        }
        observer.living_entity.entity.set_invisible(true);
        let offset = if spectate { 0.0 } else { 1.5 };
        observer.request_teleport(
            Vector3::new(to.x + offset, to.y, to.z),
            entity.yaw.load(),
            entity.pitch.load(),
        );
        if spectate {
            observer.set_camera_entity_id(observed.entity_id());
        }
        true
    }

    /// Put the staff character back exactly as the snapshot says. Returns
    /// false if it is not on this server and world, so the host can move it.
    pub fn restore_observer(&self, staff: Uuid, snapshot: &Snapshot) -> bool {
        let Some(player) = self.present(staff) else {
            return false;
        };
        if world_name(&player) != snapshot.world {
            return false;
        }
        if snapshot.own_camera {
            player.reset_camera();
        }
        let wanted = engine(snapshot.game_mode);
        if player.gamemode.load() != wanted && !player.set_gamemode(wanted) {
            return false;
        }
        player.living_entity.entity.set_invisible(!snapshot.visible);
        let [x, y, z] = snapshot.position;
        let [yaw, pitch] = snapshot.rotation;
        player.request_teleport(Vector3::new(x, y, z), yaw, pitch);
        true
    }
}
