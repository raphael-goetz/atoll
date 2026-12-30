//! A display paired with this connection only. A chunk that has merely been
//! scheduled or a spawn that an outgoing handler can still cancel is not ready.

use std::sync::Arc;

use atoll_content::CameraPose;
use atoll_wire::bedrock::world::camera;
use pumpkin_core::{
    entity::{Entity, player::Player},
    net::java::Enqueued,
};
use pumpkin_data::{entity::EntityType, tracked_data::item_display};
use pumpkin_protocol::{
    VarInt,
    java::client::play::{CEntityPositionSync, CRemoveEntities, CSpawnEntity},
};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::SceneError;
use crate::actors::Entries;

// One absent destination must not keep a runtime-only scene alive indefinitely.
const MAX_WAIT: u64 = 20 * 30;

#[derive(Default)]
pub(super) struct Camera {
    target: Option<Target>,
    waiting_since: Option<u64>,
    remote_view: bool,
    free: bool,
}

struct Target {
    id: i32,
    spawn: Enqueued,
    attached: bool,
}

pub(super) fn absolute(origin: [f64; 3], offset: [f32; 3]) -> Result<Vector3<f64>, SceneError> {
    let [x, y, z] = [0, 1, 2].map(|i| origin[i] + f64::from(offset[i]));
    if x.abs() > 29_999_984.0 || z.abs() > 29_999_984.0 || y.abs() > 20_000_000.0 {
        return Err(SceneError::Invalid("position outside the world"));
    }
    Ok(Vector3::new(x, y, z))
}

fn chunk(pos: Vector3<f64>) -> Vector2<i32> {
    Vector2::new(pos.x.floor() as i32 >> 4, pos.z.floor() as i32 >> 4)
}

impl Camera {
    pub(super) fn attached(&self) -> Option<i32> {
        self.target
            .as_ref()
            .filter(|target| target.attached)
            .map(|target| target.id)
    }

    pub(super) fn move_to(
        &mut self,
        player: &Arc<Player>,
        origin: [f64; 3],
        now: u64,
        from: &CameraPose,
        to: &CameraPose,
        duration: u8,
    ) -> Result<bool, SceneError> {
        if now.saturating_sub(*self.waiting_since.get_or_insert(now)) >= MAX_WAIT {
            return Err(SceneError::Timeout);
        }
        let start = absolute(origin, from.position)?;
        let end = absolute(origin, to.position)?;
        let (a, b) = (chunk(start), chunk(end));
        let watched = player.watched_section.load();
        if !watched.is_within_distance(a.x, a.y) || !watched.is_within_distance(b.x, b.y) {
            // The Bedrock publisher follows the body. Never park the viewer
            // in missing terrain or move their real character for a shot.
            if player.client.bedrock().is_some() {
                self.restore_free_view(player);
                self.waiting_since = None;
                return Ok(true);
            }
            // The body and its simulation ticket stay behind. Only move the
            // streaming center when the existing view can't supply the window.
            player.set_view_center(Some(b));
            self.remote_view = true;
        }
        let world = player.world();
        if ![a, b].iter().all(|p| world.level.is_chunk_loaded(p))
            || !player
                .chunk_sender
                .try_lock()
                .is_ok_and(|sender| sender.is_chunk_ready(&a) && sender.is_chunk_ready(&b))
        {
            return Ok(false);
        }
        if let Some(client) = player.client.bedrock() {
            let send = |packet: std::io::Result<Vec<u8>>| {
                if packet.is_ok_and(|bytes| client.try_enqueue_packet_data(bytes.into())) {
                    Ok(())
                } else {
                    Err(SceneError::Delivery)
                }
            };
            let point = |p: Vector3<f64>, pose: &CameraPose, ticks| {
                camera::point(
                    [p.x as f32, p.y as f32, p.z as f32],
                    pose.pitch,
                    pose.yaw,
                    ticks,
                )
            };
            if !self.free {
                send(camera::presets())?;
                send(point(start, from, 0))?;
                self.free = true;
            }
            if duration > 0 {
                send(point(end, to, duration))?;
            }
            self.waiting_since = None;
            return Ok(true);
        }
        let java = player.client.java().ok_or(SceneError::Offline)?;
        let target = self.target.get_or_insert_with(|| {
            let id = Entity::reserve_ids(1);
            let spawn = java.try_send_packet_tracked(&CSpawnEntity::new(
                VarInt(id),
                Uuid::new_v4(),
                VarInt(i32::from(EntityType::ITEM_DISPLAY.id)),
                start,
                from.pitch,
                from.yaw,
                from.yaw,
                VarInt(0),
                Vector3::default(),
            ));
            Target {
                id,
                spawn,
                attached: false,
            }
        });
        if !target.attached {
            if !spawn_ready(&mut target.spawn)? {
                return Ok(false);
            }
            if !player.attach_private_camera(target.id) {
                return Err(SceneError::Camera);
            }
            target.attached = true;
        }
        if duration > 0 {
            let mut metadata = Entries::new();
            let packet = metadata
                .put(
                    item_display::DATA_POS_ROT_INTERPOLATION_DURATION_ID,
                    VarInt(i32::from(duration)),
                )
                .and_then(|()| metadata.finish(target.id))
                .ok_or(SceneError::Delivery)?;
            let movement = CEntityPositionSync::new(
                VarInt(target.id),
                end,
                Vector3::default(),
                to.yaw,
                to.pitch,
                to.yaw,
                false,
            );
            if !java.try_enqueue_packet_data(packet) || !java.try_send_packet(&movement) {
                return Err(SceneError::Delivery);
            }
        }
        self.waiting_since = None;
        Ok(true)
    }

    fn restore_free_view(&mut self, player: &Player) {
        if std::mem::take(&mut self.free)
            && let Some(client) = player.client.bedrock()
            && let Ok(packet) = camera::clear()
        {
            client.try_enqueue_packet_data(packet.into());
        }
    }

    pub(super) fn release(mut self, player: &Arc<Player>) {
        self.restore_free_view(player);
        if let Some(target) = self.target {
            if target.attached {
                player.release_private_camera(target.id);
            }
            // Also withdraw a pending spawn. Writer order puts the removal
            // after it, even when cancellation won before delivery settled.
            if super::connected(player) && !matches!(target.spawn, Enqueued::Dropped) {
                player.try_send_client_packet(&CRemoveEntities::new(&[VarInt(target.id)]));
            }
        }
        if self.remote_view {
            player.set_view_center(None);
        }
    }
}

fn spawn_ready(spawn: &mut Enqueued) -> Result<bool, SceneError> {
    match spawn {
        Enqueued::Queued => Ok(true),
        Enqueued::Dropped => Err(SceneError::Delivery),
        Enqueued::Tracked(rx) => match rx.try_recv() {
            Ok(true) => Ok(true),
            Err(oneshot::error::TryRecvError::Empty) => Ok(false),
            Ok(false) | Err(oneshot::error::TryRecvError::Closed) => Err(SceneError::Delivery),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_waits_for_the_spawn_and_refuses_a_lost_target() {
        for delivered in [true, false] {
            let (send, receipt) = oneshot::channel();
            let mut spawn = Enqueued::Tracked(receipt);
            assert!(matches!(spawn_ready(&mut spawn), Ok(false)));
            assert!(send.send(delivered).is_ok());
            if delivered {
                assert!(matches!(spawn_ready(&mut spawn), Ok(true)));
            } else {
                assert!(matches!(spawn_ready(&mut spawn), Err(SceneError::Delivery)));
            }
        }
        let (send, receipt) = oneshot::channel();
        drop(send);
        assert!(spawn_ready(&mut Enqueued::Tracked(receipt)).is_err());
    }
}
