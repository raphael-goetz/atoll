use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::block::entities::piston::PistonBlockEntity;
use pumpkin_data::BlockDirection;
use pumpkin_data::translation;
use pumpkin_protocol::PositionFlag;
use pumpkin_protocol::java::client::play::{
    CHeadRot, CPlayerPosition, CUpdateEntityPos, CUpdateEntityPosRot, CUpdateEntityRot,
};
use pumpkin_protocol::java::server::play::SPlayerInput;
use pumpkin_util::GameMode;
use pumpkin_util::math::{vector3::Vector3, wrap_degrees};
use pumpkin_util::text::TextComponent;

use crate::entity::{EntityBase, MoverType};
use crate::net::{ClientPlatform, DisconnectReason};
use crate::plugin::player::player_input::PlayerInputEvent;
use crate::plugin::player::player_move::PlayerMoveEvent;
use crate::plugin::player::player_toggle_flight_event::PlayerToggleFlightEvent;
use crate::plugin::player::player_toggle_sneak_event::PlayerToggleSneakEvent;
use crate::plugin::player::player_toggle_sprint_event::PlayerToggleSprintEvent;
use crate::server::Server;
use crate::world::chunker;
use crate::world::entity_tracker::encode_pos;

use super::Player;
use super::statistics::StatisticCategory;

/// One client move this tick, from Java `ServerboundMovePlayerPacket` or Bedrock `PlayerAuthInput`.
#[derive(Clone, Copy)]
pub struct ClientMove {
    pub position: Option<Vector3<f64>>,
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    pub head_yaw: Option<f32>,
    pub on_ground: bool,
    pub horizontal_collision: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientMoveOutcome {
    Applied,
    Rejected,
    Ignored,
}

impl Player {
    const fn clamp_horizontal(pos: f64) -> f64 {
        pos.clamp(-3.0E7, 3.0E7)
    }

    const fn clamp_vertical(pos: f64) -> f64 {
        pos.clamp(-2.0E7, 2.0E7)
    }

    fn packed_rot(degrees: f32) -> u8 {
        (degrees * 256.0 / 360.0).rem_euclid(256.0) as u8
    }

    /// Vanilla `ServerGamePacketListenerImpl.handlePlayerInput`
    pub fn apply_client_input(&self, server: &Arc<Server>, input: i8) {
        let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) else {
            return;
        };
        let mut input_event = PlayerInputEvent::new(player.clone(), format!("{input:b}"));
        input_event = server.plugin_manager.fire_blocking(server, input_event);
        if input_event.cancelled {
            return;
        }

        self.last_input.store(input, Ordering::Relaxed);

        let sneak = input & SPlayerInput::SNEAK != 0;
        if sneak
            && self.gamemode.load() == GameMode::Spectator
            && let Some(id) = self.camera_target_id.load()
        {
            self.reset_camera_if(id);
        }

        let entity = self.get_entity();
        if entity.is_sneaking() != sneak {
            send_cancellable_blocking! {{
                server;
                PlayerToggleSneakEvent::new(player, sneak);
                'after: {
                    entity.set_sneaking(event.is_sneaking);
                    if event.is_sneaking {
                        dismount_if_riding(entity);
                    }
                }
            }}
        } else if sneak {
            dismount_if_riding(entity);
        }
    }

    /// Vanilla `ServerboundPlayerCommandPacket` start/stop sprinting
    pub fn apply_sprint_input(&self, server: &Arc<Server>, sprinting: bool) {
        if self.get_entity().is_sprinting() == sprinting {
            return;
        }
        let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) else {
            return;
        };
        send_cancellable_blocking! {{
            server;
            PlayerToggleSprintEvent::new(player, sprinting);
            'after: {
                self.set_sprinting(event.is_sprinting);
                self.update_player_pose();
            }
        }}
    }

    /// Vanilla `ServerboundPlayerAbilitiesPacket` flying bit
    pub fn apply_flight_input(&self, server: &Arc<Server>, flying: bool) {
        let (is_flying, allow_flying) = {
            let abilities = self
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (abilities.flying, abilities.allow_flying)
        };
        let new_flying = flying && allow_flying;
        if is_flying == new_flying {
            return;
        }
        let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) else {
            return;
        };
        send_cancellable_blocking! {{
            server;
            PlayerToggleFlightEvent::new(player, new_flying);
            'after: {
                if event.is_flying {
                    self.living_entity.entity.fall_distance.store(0.0);
                }
                self.abilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).flying = event.is_flying;
                self.send_abilities_update();
            }
            'cancelled: {
                self.send_abilities_update();
            }
        }}
    }

    /// Snap the client back. Vanilla `ServerGamePacketListenerImpl.teleport` used when a move is refused.
    pub fn reject_client_move(&self) {
        self.send_position_correction();
    }

    pub(super) fn send_position_correction(&self) {
        self.correct_position(false);
    }

    fn correct_position(&self, preserve_look: bool) {
        let entity = self.get_entity();
        let position = entity.pos.load();
        let teleport_id = self.start_teleport(position);
        match self.client.as_ref() {
            ClientPlatform::Java(_) => {
                let (yaw, pitch, flags) = if preserve_look {
                    // The client may have turned again while the correction was in flight.
                    (0.0, 0.0, vec![PositionFlag::YRot, PositionFlag::XRot])
                } else {
                    (entity.yaw.load(), entity.pitch.load(), Vec::new())
                };
                self.send_teleport_packet(&CPlayerPosition::new(
                    teleport_id.into(),
                    position,
                    Vector3::new(0.0, 0.0, 0.0),
                    yaw,
                    pitch,
                    flags,
                ));
            }
            ClientPlatform::Bedrock(client) => {
                self.send_bedrock_teleport(client);
            }
            ClientPlatform::SimulatedPlayer(_) => {
                *self
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
        }
    }

    /// Vanilla `handlePlayerPositionChange`. Does not write `Entity.velocity`; that stays server
    /// owned (`deltaMovement`). Client motion this tick is `Entity.movement`.
    #[allow(clippy::too_many_lines)]
    pub fn apply_client_move(
        &self,
        server: &Arc<Server>,
        requested: ClientMove,
    ) -> ClientMoveOutcome {
        if !self.has_client_loaded() {
            return ClientMoveOutcome::Ignored;
        }

        if requested
            .position
            .is_some_and(|p| !(p.x.is_finite() && p.y.is_finite() && p.z.is_finite()))
            || requested.yaw.is_some_and(|yaw| !yaw.is_finite())
            || requested.pitch.is_some_and(|pitch| !pitch.is_finite())
            || requested.head_yaw.is_some_and(|yaw| !yaw.is_finite())
        {
            self.kick_invalid_movement();
            return ClientMoveOutcome::Rejected;
        }

        // P140: movement from the client must not drive the body while
        // the host controls the view. Server teleports remain authoritative.
        if self.is_out_of_level()
            || self
                .private_camera
                .load()
                .is_some_and(|id| self.camera_target_id.load() == Some(id))
        {
            return ClientMoveOutcome::Ignored;
        }

        // Vanilla `absSnapRotationTo` while awaiting a teleport: look only.
        let teleport_id = self.teleport_id_count.load(Ordering::Relaxed);
        if self.is_awaiting_teleport() {
            self.apply_and_broadcast_look(requested);
            return ClientMoveOutcome::Ignored;
        }

        let entity = self.get_entity();
        let last_pos = entity.pos.load();
        let mut target = requested.position.map(|pos| {
            Vector3::new(
                Self::clamp_horizontal(pos.x),
                Self::clamp_vertical(pos.y),
                Self::clamp_horizontal(pos.z),
            )
        });

        if self.is_movement_locked.load(Ordering::Relaxed) {
            self.apply_and_broadcast_look(requested);
            if target.is_none_or(|pos| pos == last_pos) {
                return ClientMoveOutcome::Applied;
            }
            self.correct_position(true);
            return ClientMoveOutcome::Rejected;
        }

        if entity.has_vehicle() {
            // Vanilla passenger: rotation only, keep the vehicle's position.
            entity.on_ground.store(false, Ordering::Relaxed);
            entity.horizontal_collision.store(false, Ordering::Relaxed);
            self.apply_and_broadcast_look(requested);
            entity.movement.store(Vector3::default());
            return ClientMoveOutcome::Applied;
        }

        if self.sleeping_since.load().is_some()
            && let Some(pos) = target
            && (pos - last_pos).length_squared() > 1.0
        {
            self.reject_client_move();
            return ClientMoveOutcome::Rejected;
        }

        if let Some(pos) = target
            && pos != last_pos
            && server.plugin_manager.has_handlers::<PlayerMoveEvent>()
        {
            let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) else {
                return ClientMoveOutcome::Ignored;
            };
            let mut cancelled = false;
            send_cancellable_blocking! {{
                server;
                PlayerMoveEvent::new(player, last_pos, pos);
                'after: {
                    target = Some(event.to);
                }
                'cancelled: {
                    cancelled = true;
                }
            }}
            if cancelled {
                self.reject_client_move();
                return ClientMoveOutcome::Rejected;
            }
        }

        let pos = target.unwrap_or(last_pos);
        // Check the final destination before publishing movement or requesting
        // any chunks there. A client cannot walk through a static world's border.
        if let Some(pos) = target {
            let world = self.world();
            if let Some(settings) = world.level.static_world {
                if pos.y < f64::from(world.dimension.min_y) {
                    self.return_to_static_spawn(&world, settings);
                    return ClientMoveOutcome::Rejected;
                }
                if !settings.inside_border(pos) {
                    self.reject_client_move();
                    return ClientMoveOutcome::Rejected;
                }
            }
        }
        // A move handler can teleport us. Serialize the position and its Java
        // delta with commit_teleport, but never hold the sender across callbacks.
        let sender = self.lock_chunk_sender();
        if self.teleport_id_count.load(Ordering::Relaxed) != teleport_id
            || entity.pos.load() != last_pos
        {
            return ClientMoveOutcome::Ignored;
        }
        let was_on_ground = entity.on_ground.load(Ordering::Relaxed);
        entity.set_pos(pos);

        let delta = Vector3::new(pos.x - last_pos.x, pos.y - last_pos.y, pos.z - last_pos.z);
        let pos_changed = delta.length_squared() > 0.0;
        let rot_changed = self.look_changed(requested);
        self.apply_look(requested);
        self.broadcast_client_move(sender, last_pos, pos, requested.on_ground, rot_changed);

        let distance = last_pos.squared_distance_to_vec(&pos).sqrt();
        let cm = (distance * 100.0) as i32;
        if cm > 0 {
            let stat = self.get_movement_statistic();
            self.increment_stat(StatisticCategory::Custom, stat as i32, cm);
        }

        // Vanilla `onGround && !isOnGround && movedUpwards` -> `jumpFromGround`
        if was_on_ground && !requested.on_ground && delta.y > 0.0 {
            self.jump();
        }

        entity
            .on_ground
            .store(requested.on_ground, Ordering::Relaxed);
        entity
            .horizontal_collision
            .store(requested.horizontal_collision, Ordering::Relaxed);
        if requested.on_ground && entity.is_fall_flying() && self.glide_stop_allowed() {
            entity.set_fall_flying(false);
        }

        if let ClientPlatform::Java(client) = self.client.as_ref() {
            let allow_flight = server
                .management_hub
                .settings
                .allow_flight
                .load(Ordering::Relaxed);
            let may_fly = self
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .allow_flying;
            let eligible = !self.is_spectator()
                && !allow_flight
                && !may_fly
                && !self
                    .living_entity
                    .has_effect(&pumpkin_data::effect::StatusEffect::LEVITATION)
                && !entity.is_fall_flying()
                && !self.living_entity.is_auto_spin_attack()
                && self
                    .world()
                    .no_blocks_around(self, entity.bounding_box.load());
            client.record_flight(last_pos.y, pos.y, eligible);
        }

        self.do_check_fall_damage(delta, requested.on_ground, requested.horizontal_collision);
        if delta.y > 0.0 {
            self.living_entity.entity.fall_distance.store(0.0);
        }
        if requested.on_ground
            || self.living_entity.has_landed_in_liquid()
            || self.on_climbable()
            || self.is_spectator()
            || entity.is_fall_flying()
            || self.living_entity.is_auto_spin_attack()
        {
            self.living_entity.try_reset_current_impulse_context();
        }

        if pos_changed && let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) {
            chunker::update_position(&player);
        }
        if delta.length_squared() > 1.0E-5 {
            self.update_last_action_time();
        }
        entity.emit_client_movement(self, delta);
        self.progress_motion(delta);

        ClientMoveOutcome::Applied
    }

    /// Vanilla `ServerPlayer.move` for the movers the client runs too: a moving block or a
    /// shulker pushed this player. The server copy moves and watchers see it, so the next client
    /// move continues from here. Java clients run the same move themselves; Bedrock clients get
    /// no moving blocks, so they get a piston push as motion.
    pub fn apply_pushed_move(&self, mover: MoverType, movement: Vector3<f64>) {
        let entity = self.get_entity();
        if entity.has_vehicle() || self.is_spectator() {
            return;
        }
        let movement = if mover == MoverType::Piston {
            entity.limit_piston_movement(movement)
        } else {
            movement
        };
        if movement == Vector3::default() {
            return;
        }
        // Keeps the client's ground and support on a sideways push, which honey drags need.
        let movement = entity.adjust_movement_for_collisions(movement, self);
        let sender = self.lock_chunk_sender();
        let last_pos = entity.pos.load();
        let pos = last_pos + movement;
        entity.set_pos(pos);
        self.broadcast_client_move(
            sender,
            last_pos,
            pos,
            entity.on_ground.load(Ordering::Relaxed),
            false,
        );
        // The client's next move can repeat this position, which skips the update there.
        if let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) {
            chunker::update_position(&player);
        }
        // TODO: The client keeps this displacement as velocity and slides on with friction.
        // It needs a correction that moves the player once, like `CCorrectPlayerMovePrediction`.
        if mover == MoverType::Piston && self.client.bedrock().is_some() {
            entity
                .push_impulse
                .store(entity.push_impulse.load() + movement);
        }
    }

    /// A moving slime block launched this player along `direction`. Java clients launch
    /// themselves, Bedrock clients get the velocity vanilla's client would set.
    pub fn apply_piston_launch(&self, direction: BlockDirection) {
        let Some(client) = self.client.bedrock() else {
            return;
        };
        if self.get_entity().has_vehicle() || self.is_spectator() {
            return;
        }
        let velocity = PistonBlockEntity::launched_velocity(client.client_delta.load(), direction);
        if let Some(velocity) = self.fire_velocity_event(velocity) {
            self.send_own_velocity(velocity);
        }
    }

    fn look_changed(&self, requested: ClientMove) -> bool {
        let entity = self.get_entity();
        requested
            .yaw
            .is_some_and(|yaw| (wrap_degrees(yaw) % 360.0 - entity.yaw.load()).abs() > f32::EPSILON)
            || requested.pitch.is_some_and(|pitch| {
                (wrap_degrees(pitch).clamp(-90.0, 90.0) - entity.pitch.load()).abs() > f32::EPSILON
            })
            || requested.head_yaw.is_some_and(|head_yaw| {
                (wrap_degrees(head_yaw) % 360.0 - entity.head_yaw.load()).abs() > f32::EPSILON
            })
    }

    /// Look without position: teleport pending, movement locked or riding.
    pub(super) fn apply_and_broadcast_look(&self, requested: ClientMove) {
        let sender = self.lock_chunk_sender();
        let rot_changed = self.look_changed(requested);
        self.apply_look(requested);
        if rot_changed {
            let entity = self.get_entity();
            let pos = entity.pos.load();
            let on_ground = entity.on_ground.load(Ordering::Relaxed);
            self.broadcast_client_move(sender, pos, pos, on_ground, true);
        }
    }

    fn apply_look(&self, requested: ClientMove) {
        let entity = self.get_entity();
        match (requested.yaw, requested.pitch) {
            (Some(yaw), Some(pitch)) => {
                entity.set_rotation(wrap_degrees(yaw) % 360.0, wrap_degrees(pitch));
            }
            (Some(yaw), None) => {
                entity.set_rotation(wrap_degrees(yaw) % 360.0, entity.pitch.load());
            }
            (None, Some(pitch)) => {
                entity.set_rotation(entity.yaw.load(), wrap_degrees(pitch));
            }
            (None, None) => {}
        }
        if let Some(head_yaw) = requested.head_yaw {
            entity.head_yaw.store(wrap_degrees(head_yaw) % 360.0);
        }
    }

    fn kick_invalid_movement(&self) {
        self.client.try_kick(
            DisconnectReason::Kicked,
            &TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                [],
            ),
        );
    }

    pub(crate) fn broadcast_client_move(
        &self,
        sender: std::sync::MutexGuard<'_, crate::net::ChunkSender>,
        last_pos: Vector3<f64>,
        pos: Vector3<f64>,
        on_ground: bool,
        rot_changed: bool,
    ) {
        let pos_changed = pos != last_pos;
        if !pos_changed && !rot_changed {
            return;
        }
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let entity_id = entity.entity_id;
        let yaw = Self::packed_rot(entity.yaw.load());
        let pitch = Self::packed_rot(entity.pitch.load());
        let head = Self::packed_rot(entity.head_yaw.load());
        let delta = packed_delta(last_pos, pos);
        let teleport = delta.is_none();

        match delta {
            None => self.sync_position_to_trackers(on_ground),
            Some(delta) if pos_changed && rot_changed => world.send_to_tracking_players(
                entity,
                &CUpdateEntityPosRot::new(entity_id.into(), delta, yaw, pitch, on_ground),
            ),
            Some(delta) if pos_changed => world.send_to_tracking_players(
                entity,
                &CUpdateEntityPos::new(entity_id.into(), delta, on_ground),
            ),
            Some(_) => world.send_to_tracking_players(
                entity,
                &CUpdateEntityRot::new(entity_id.into(), yaw, pitch, on_ground),
            ),
        }

        if rot_changed {
            world.send_to_tracking_players(entity, &CHeadRot::new(entity_id.into(), head));
        }
        drop(sender);
        self.broadcast_bedrock_move(teleport, on_ground);
    }

    pub(super) fn broadcast_bedrock_move(&self, teleport: bool, on_ground: bool) {
        if let Some(tracked) = self
            .world()
            .entity_tracker
            .get_tracked_entity(self.entity_id())
            && tracked.has_bedrock_watchers()
        {
            tracked.send_bedrock_player_move(self, teleport, on_ground);
        }
    }
}

/// The step between two encoded positions, which is what viewers add up. The
/// encoded step would lose a fraction every time and drift away from the player.
/// `None` for a jump, which needs the absolute position.
fn packed_delta(last_pos: Vector3<f64>, pos: Vector3<f64>) -> Option<Vector3<i16>> {
    if (pos - last_pos).length_squared() >= 64.0 {
        return None;
    }
    let axis = |last, now| i16::try_from(encode_pos(now) - encode_pos(last)).ok();
    Some(Vector3::new(
        axis(last_pos.x, pos.x)?,
        axis(last_pos.y, pos.y)?,
        axis(last_pos.z, pos.z)?,
    ))
}

fn dismount_if_riding(entity: &crate::entity::Entity) {
    if let Some(vehicle) = entity.get_vehicle() {
        vehicle.get_entity().remove_passenger(entity.entity_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_small_steps_end_where_the_player_stands() {
        let start = Vector3::new(4.5, 65.0, -4.5);
        let step = Vector3::new(0.2159, 0.0101, -0.0999);
        let mut pos = start;
        let mut seen = [start.x, start.y, start.z].map(encode_pos);
        for _ in 0..1000 {
            let next = pos + step;
            let delta = packed_delta(pos, next).expect("a step is no jump");
            for (seen, delta) in seen.iter_mut().zip([delta.x, delta.y, delta.z]) {
                *seen += i64::from(delta);
            }
            pos = next;
        }
        assert_eq!(seen, [pos.x, pos.y, pos.z].map(encode_pos));
    }

    #[test]
    fn a_step_that_does_not_fit_is_sent_as_a_jump() {
        let at = |x| Vector3::new(x, 65.0, 0.0);
        // 7.99999 blocks are shorter than a jump, but round up to 8 when encoded.
        assert_eq!(packed_delta(at(0.0), at(7.999_99)), None);
        assert_eq!(packed_delta(at(0.0), at(8.0)), None);
        assert_eq!(
            packed_delta(at(0.0), at(-7.5)),
            Some(Vector3::new(-30720, 0, 0))
        );
    }
}
