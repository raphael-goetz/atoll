//! Staff observation at the tick boundary: capture the staff character, check
//! readiness, apply the spectator camera or teleport, and restore. The
//! control plane's state machine (`atoll_moderation::observe`) decides when
//! each step may run; these hooks only carry it out on this server.

use std::sync::{Arc, atomic::Ordering::Relaxed};

use atoll_moderation::observe::{GameMode, HostCommand, HostReply, Mode, Snapshot};
use atoll_types::InstanceId;
use pumpkin_core::{
    entity::player::Player, plugin::player::player_teleport::TeleportCause, world::World,
};
use pumpkin_data::effect::StatusEffect;
use pumpkin_util::{
    GameMode as Engine,
    math::{vector2::Vector2, vector3::Vector3},
};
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

// The engine refuses to set the current mode again, and refuses every other
// change in a static world, such as a lobby.
fn switch(player: &Arc<Player>, wanted: Engine) -> bool {
    player.gamemode.load() == wanted || player.set_observer_gamemode(wanted)
}

/// Game mode, body and list entry of a player that is not observing.
fn normal(player: &Arc<Player>, wanted: Engine) -> bool {
    if !switch(player, wanted) {
        return false;
    }
    // Not from the snapshot: a potion may have run out, or been drunk, since.
    let living = &player.living_entity;
    living
        .entity
        .set_invisible(living.has_effect(&StatusEffect::INVISIBILITY));
    if !player.tab_list_listed.load(Relaxed) {
        player.set_tab_list_listed(true);
    }
    true
}

/// Compute the return pose from the loaded spawn column. Match worlds keep
/// that column loaded, so this never waits for chunk generation on a tick.
pub(crate) fn spawn_pose(world: &World) -> (Vector3<f64>, f32, f32) {
    if let Some(settings) = world.level.static_world {
        (settings.spawn_position(), 0.0, 0.0)
    } else {
        let (spawn, yaw, pitch) = world.get_spawn_location();
        let column = Vector2::new(spawn.0.x, spawn.0.z);
        let top = world.get_top_block(column);
        // The top block below a ceiling is the ceiling.
        let y = if world.dimension.has_ceiling || top <= world.dimension.min_y {
            spawn.0.y
        } else {
            top + 1
        };
        let position = Vector3::new(
            f64::from(column.x) + 0.5,
            f64::from(y),
            f64::from(column.y) + 0.5,
        );
        (position, yaw, pitch)
    }
}

/// Record the spawn of `world` as the place of a spectator without a usable
/// one. The next request takes it there.
async fn keep_spawn(player: Arc<Player>, world: Arc<World>, mode: Engine) {
    if world.level.static_world.is_none() {
        let chunk = world.get_spawn_location().0.chunk_position();
        world.level.get_or_fetch_chunk(chunk, |_| ()).await;
    }
    let (position, yaw, _) = spawn_pose(&world);
    // It may have gone home or become a normal player in the meantime.
    if player.is_spectator() {
        player.keep_place(&world, position, yaw, mode);
    }
}

fn world_name(player: &Player) -> String {
    player.world().dimension.minecraft_name.to_owned()
}

impl TickContext<'_> {
    /// Carry out one step of an observation on this server. `server` names
    /// this instance in a snapshot.
    pub fn observe(&self, command: HostCommand, server: InstanceId) -> HostReply {
        match command {
            HostCommand::Snapshot { staff } => {
                HostReply::Snapshot(self.observer_snapshot(staff.0, server))
            }
            HostCommand::Expect { staff, expected } => {
                self.server.expect_observer(staff.0, expected);
                HostReply::Done(true)
            }
            HostCommand::Ready { staff, target } => {
                HostReply::Done(self.observation_ready(staff.0, target.0))
            }
            HostCommand::Apply {
                staff,
                target,
                mode,
            } => HostReply::Done(self.apply_observation(staff.0, target.0, mode == Mode::Spectate)),
            HostCommand::Release { staff } => HostReply::Done(self.release_observer(staff.0)),
            HostCommand::Restore {
                staff,
                snapshot,
                place: true,
            } => HostReply::Done(self.restore_observer(staff.0, &snapshot)),
            HostCommand::Restore {
                staff,
                snapshot,
                place: false,
            } => HostReply::Done(self.leave_observer(staff.0, &snapshot, server)),
        }
    }

    fn release_observer(&self, staff: Uuid) -> bool {
        self.present(staff)
            .inspect(|player| player.reset_camera())
            .is_some()
    }

    // The engine stops waiting for a client's report after three seconds. A
    // client that never sends one must not hold up a restore. That also runs
    // out on the death screen, where a respawn would undo every step, so the
    // dead are not present. A respawn asks for the report before it revives.
    fn present(&self, uuid: Uuid) -> Option<Arc<Player>> {
        self.server
            .get_player_by_uuid(uuid)
            .filter(|p| !p.client.closed() && p.has_client_loaded())
            .filter(|p| !p.living_entity.is_dead_or_dying())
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
    /// Records the staff character's own place and mode here, which every save
    /// keeps from now on. The camera moves only in [Self::apply_observation].
    pub fn observation_ready(&self, staff: Uuid, target: Uuid) -> bool {
        let Some(observer) = self.present(staff).filter(|_| staff != target) else {
            return false;
        };
        observer.keep_state();
        self.present(target).is_some()
    }

    /// Make the staff character a hidden spectator, which cannot touch
    /// anything, and move it to the target. Spectate also attaches the camera
    /// to the target. Returns false, changing nothing, if either is missing.
    pub fn apply_observation(&self, staff: Uuid, target: Uuid, spectate: bool) -> bool {
        let (Some(observer), Some(observed)) = (self.present(staff), self.present(target)) else {
            return false;
        };
        if !Arc::ptr_eq(&observer.world(), &observed.world()) {
            return false;
        }
        observer.keep_state();
        let entity = &observed.living_entity.entity;
        let to = entity.pos.load();
        if !switch(&observer, Engine::Spectator) {
            return false;
        }
        observer.living_entity.entity.set_invisible(true);
        observer.set_tab_list_listed(false);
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

    /// Put the staff character back exactly as the snapshot says. In another
    /// world of this server the move to the recorded world starts first, and
    /// the character stays the hidden spectator it is until it arrives there.
    /// Returns false until then, so the host asks again.
    pub fn restore_observer(&self, staff: Uuid, snapshot: &Snapshot) -> bool {
        let Some(player) = self.present(staff) else {
            return false;
        };
        if snapshot.own_camera {
            player.reset_camera();
        }
        let [x, y, z] = snapshot.position;
        let position = Vector3::new(x, y, z);
        let [yaw, pitch] = snapshot.rotation;
        let here = player.world();
        let Some(home) = self.world(&here, &snapshot.world) else {
            return false;
        };
        if !Arc::ptr_eq(&here, &home) {
            // The engine ignores a second move while the first one runs.
            drop(self.server.spawn_task(async move {
                player
                    .teleport_world(home, position, Some(yaw), Some(pitch))
                    .await;
            }));
            return false;
        }
        player.request_teleport(position, yaw, pitch);
        if !normal(&player, engine(snapshot.game_mode)) {
            return false;
        }
        player.release_state();
        true
    }

    /// The way home is given up: make the staff character a normal player of
    /// this server, at its own recorded place and in its recorded mode. A
    /// spectator without a record goes to the spawn in the default mode. The
    /// character stays a hidden spectator until it has arrived; false asks
    /// the host to try again. A character that logged in again and is no
    /// spectator keeps both its mode and its place, because the observation
    /// did not bring it here.
    fn leave_observer(&self, staff: Uuid, snapshot: &Snapshot, server: InstanceId) -> bool {
        let Some(player) = self.present(staff) else {
            return false;
        };
        player.reset_camera();
        let current = player.gamemode.load();
        // The snapshot's mode belongs to the snapshot's server alone. After a
        // fresh login nothing is recorded, and the character has its own mode.
        let home = (snapshot.server == server).then(|| engine(snapshot.game_mode));
        if !player.is_observing() {
            let own = home.unwrap_or(current);
            if current != Engine::Spectator || home == Some(Engine::Spectator) {
                if !normal(&player, own) {
                    return false;
                }
                player.release_state();
                return true;
            }
        }
        let default = self.server.basic_config.default_gamemode;
        let own = player.kept_gamemode().or(home).unwrap_or(default);
        let here = player.world();
        let place = player
            .kept_place()
            .and_then(|(world, position, yaw, pitch)| {
                Some((self.world(&here, &world)?, position, yaw, pitch))
            });
        let Some((world, position, yaw, pitch)) = place else {
            let spawn = self.server.find_respawn_dimension();
            let spawn = self
                .world(&here, spawn.dimension.minecraft_name)
                .unwrap_or(spawn);
            drop(self.server.spawn_task(keep_spawn(player, spawn, own)));
            return false;
        };
        if !Arc::ptr_eq(&here, &world) {
            drop(self.server.spawn_task(async move {
                let moved = player
                    .teleport_world_with_cause(
                        world,
                        position,
                        Some(yaw),
                        Some(pitch),
                        TeleportCause::Unknown,
                    )
                    .await;
                // Refused, and not merely overtaken by another request: the
                // spawn of the world it is in is always in reach.
                if !moved
                    && Arc::ptr_eq(&player.world(), &here)
                    && here.get_online_player_by_uuid(staff).is_some()
                {
                    keep_spawn(player, here, own).await;
                }
            }));
            return false;
        }
        // Within one tick, so it never stands in its own mode where the
        // spectator flew.
        player.request_teleport(position, yaw, pitch);
        if !normal(&player, own) {
            return false;
        }
        player.release_state();
        true
    }

    // Match worlds of one server share a dimension: the current one first.
    fn world(&self, here: &Arc<World>, dimension: &str) -> Option<Arc<World>> {
        if here.dimension.minecraft_name == dimension {
            return Some(Arc::clone(here));
        }
        let worlds = self.server.worlds.load();
        worlds
            .iter()
            .find(|world| world.dimension.minecraft_name == dimension)
            .cloned()
    }
}
