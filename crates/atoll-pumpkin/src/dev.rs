//! Development overlays are packet-only. A toggle belongs to a connection,
//! never to the UUID of its next login. Ordinary distros have no viewer table.

mod geometry;
mod wire;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, Weak, atomic::Ordering::Relaxed},
};

use atoll_types::PlayerId;
use pumpkin_core::{
    entity::player::Player,
    net::{MAX_PENDING_BYTES, java::JavaClient},
};
use pumpkin_protocol::{ConnectionState, java::client::play::CActionBar};
use pumpkin_util::{
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
    text::TextComponent,
};
use uuid::Uuid;

use crate::{MatchId, RunningEngine};
use geometry::{Frame, Layer, Nearby};
use wire::Displays;

pub use geometry::DebugRegion;

#[derive(Default)]
pub(crate) struct Overlays(Mutex<HashMap<PlayerId, Viewer>>);

struct Viewer {
    owner: Weak<Player>,
    world: Uuid,
    displays: Displays,
}

fn playing(player: &Player) -> Option<&JavaClient> {
    player
        .client
        .java()
        .filter(|java| !java.is_closed() && java.connection_state.load() == ConnectionState::Play)
}

impl RunningEngine {
    /// Process-local entity numbers are allocated anew for each Java login.
    pub fn debug_connections(&self, limit: usize) -> Vec<i32> {
        if self.overlays.is_none() {
            return Vec::new();
        }
        let mut ids = self
            .server
            .get_all_players()
            .into_iter()
            .filter(|p| playing(p).is_some())
            .map(|p| p.entity_id())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.truncate(limit);
        ids
    }

    /// Enable or clear diagnostics for one connected Java viewer. The host
    /// checks the staff grant before calling this development-only method.
    pub fn toggle_debug(&self, connection: i32, enabled: bool) -> bool {
        let Some(overlays) = &self.overlays else {
            return false;
        };
        let Some(owner) = self
            .server
            .get_all_players()
            .into_iter()
            .find(|p| p.entity_id() == connection && playing(p).is_some())
        else {
            return false;
        };
        let player = PlayerId(owner.gameprofile.id);
        let connection = Arc::downgrade(&owner);
        let mut viewers = overlays.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !enabled {
            if viewers
                .get(&player)
                .is_some_and(|v| v.owner.ptr_eq(&connection))
                && let Some(mut viewer) = viewers.remove(&player)
                && let Some(owner) = viewer.owner.upgrade()
                && let Some(java) = playing(&owner)
            {
                viewer
                    .displays
                    .clear(|packet| java.try_enqueue_packet_data(packet));
                let _ = java.try_send_packet(&CActionBar::new(&TextComponent::text("")));
            }
            return true;
        }
        if viewers
            .get(&player)
            .is_none_or(|v| !v.owner.ptr_eq(&connection))
        {
            viewers.insert(
                player,
                Viewer {
                    owner: connection,
                    world: owner.world().uuid,
                    displays: Displays::default(),
                },
            );
        }
        true
    }

    /// Skip preparing the entire overlay when nobody requested it.
    pub fn debug_active(&self) -> bool {
        self.overlays.as_ref().is_some_and(|overlays| {
            !overlays
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        })
    }

    /// Refresh the action bar and nearby outlines for the current connections.
    /// The host supplies a line for the viewer's match at the reporting
    /// cadence, outside simulation. The callback must return immediately.
    pub fn render_debug(
        &self,
        line: impl Fn(Option<MatchId>) -> String,
        regions: &[DebugRegion<'_>],
    ) {
        let Some(overlays) = &self.overlays else {
            return;
        };
        let mut viewers = overlays.0.lock().unwrap_or_else(PoisonError::into_inner);
        viewers.retain(|id, viewer| {
            let Some(player) = self.server.get_player_by_uuid(id.0) else {
                return false;
            };
            let Some(java) = playing(&player) else {
                return false;
            };
            if !viewer.owner.ptr_eq(&Arc::downgrade(&player)) {
                return false;
            }
            let world = player.world();
            let send = |packet| java.try_enqueue_packet_data(packet);
            if viewer.world != world.uuid {
                viewer.displays.clear(send);
                viewer.world = world.uuid;
            }
            // Avoid adding a frame to a congested connection. Withdraw stale
            // edges in a single packet and resume once the writer catches up.
            // Pumpkin closes the connection on overflow or writer failure.
            if java.pending_bytes.load(Relaxed) >= MAX_PENDING_BYTES / 2 {
                viewer.displays.clear(send);
                return !java.is_closed();
            }
            let mut frame = self.debug_frame(&player);
            let slot = self
                .arena
                .as_ref()
                .and_then(|arena| arena.match_of(world.uuid));
            if self.arena.is_none() || slot.is_some() {
                frame.regions(world.dimension.minecraft_name, regions);
            }
            viewer.displays.update(&frame, send);
            let mut status = line(slot);
            status.truncate(status.floor_char_boundary(512));
            let text = TextComponent::text(status);
            let sent = java.try_send_packet(&CActionBar::new(&text));
            if !sent {
                viewer.displays.clear(send);
            }
            sent
        });
    }

    fn debug_frame(&self, player: &Player) -> Frame {
        let eye = player.eye_position();
        let mut frame = Frame::new(eye);
        let mut interactions = Nearby::new(eye);
        // Furniture is an actor too. The pairing gate includes audience,
        // pack, world and tracking state for both kinds of interaction.
        self.ticks.actors.debug_interactions(player, |volume| {
            let [x, y, z] = volume.position;
            let half = f64::from(volume.width) / 2.;
            interactions.add(BoundingBox::new_array(
                [x - half, y, z - half],
                [x + half, y + f64::from(volume.height), z + half],
            ));
        });
        frame.boxes(interactions, Layer::Interaction);

        let world = player.world();
        // These three runtimes own only the main overworld.
        if self
            .server
            .worlds
            .load()
            .first()
            .is_none_or(|w| w.uuid != world.uuid)
        {
            return frame;
        }
        if let Some(mobs) = self.mobs() {
            let mut bodies = Nearby::new(eye);
            mobs.debug_bodies(|bounds| bodies.add(bounds));
            frame.boxes(bodies, Layer::Collision);
        }
        let mut furniture = Nearby::new(eye);
        self.furniture.debug_cells(|[x, y, z]| {
            furniture.add(BoundingBox::from_block(&BlockPos::new(x, y, z)));
        });
        frame.boxes(furniture, Layer::Collision);
        if let Some(blocks) = self.blocks.runtime() {
            let mut cells = Nearby::new(eye);
            let Vector3 { x, y, z } = BlockPos::floored(eye.x, eye.y, eye.z).0;
            blocks.debug_cells([x, y, z], |[x, y, z]| {
                cells.add(BoundingBox::from_block(&BlockPos::new(x, y, z)));
            });
            for bounds in cells.iter() {
                let pos = bounds.min_block_pos();
                if let Some(id) = world.get_block_state_id_if_loaded(&pos) {
                    let state = id.to_state();
                    for shape in state.get_block_outline_shapes_at(&pos) {
                        frame.outline(shape.at_pos(pos), Layer::Interaction);
                    }
                    for shape in state.get_block_collision_shapes_at(&pos) {
                        frame.outline(shape.at_pos(pos), Layer::Collision);
                    }
                }
            }
        }
        frame
    }
}
