//! One thin, full-bright block display per edge. No real entity, collision,
//! registry mutation, global broadcast or dependency on the current pack.

use bytes::Bytes;
use pumpkin_core::entity::Entity;
use pumpkin_data::{Block, entity::EntityType, tracked_data::block_display as field};
use pumpkin_protocol::{VarInt, java::client::play::CSpawnEntity};
use pumpkin_util::math::vector3::Vector3;
use uuid::Uuid;

use super::geometry::{Frame, Layer, Line};
use crate::actors::{Entries, encode, position, remove};

const WIDTH: f32 = 0.028;

fn spawn(id: i32, line: Line) -> Option<Bytes> {
    encode(&CSpawnEntity::new(
        VarInt(id),
        Uuid::new_v4(),
        VarInt(i32::from(EntityType::BLOCK_DISPLAY.id)),
        line.from,
        0.,
        0.,
        0.,
        VarInt(0),
        Vector3::default(),
    ))
}

fn metadata(id: i32, line: Line) -> Option<Bytes> {
    let block = match line.layer {
        Layer::Interaction => Block::LIME_CONCRETE,
        Layer::Collision => Block::ORANGE_CONCRETE,
        Layer::Region => Block::LIGHT_BLUE_CONCRETE,
    };
    let mut entries = Entries::new();
    let state = block.default_state.id.as_u16();
    entries.put(field::DATA_BLOCK_STATE_ID, VarInt(i32::from(state)))?;
    entries.put(field::DATA_BRIGHTNESS_OVERRIDE_ID, VarInt(0xf000f0))?;
    let delta = line.to - line.from;
    let half = WIDTH / 2.;
    // Every edge is vertical or lies in the XZ plane. Horizontal edges can
    // have arbitrary bearings, including the closing edge of a map polygon.
    let (angle, scale, translation) = if delta.y == 0. {
        let angle = -delta.z.atan2(delta.x) as f32;
        (
            angle,
            Vector3::new(delta.x.hypot(delta.z) as f32, WIDTH, WIDTH),
            Vector3::new(-half * angle.sin(), -half, -half * angle.cos()),
        )
    } else {
        (
            0.,
            Vector3::new(WIDTH, delta.y as f32, WIDTH),
            Vector3::new(-half, 0., -half),
        )
    };
    let (sin, cos) = (angle / 2.).sin_cos();
    entries.put(field::DATA_TRANSLATION_ID, translation)?;
    entries.put(field::DATA_SCALE_ID, scale)?;
    entries.put(field::DATA_LEFT_ROTATION_ID, [0., sin, 0., cos])?;
    entries.finish(id)
}

/// IDs are reserved from the same pool as real entities and are only sent
/// down one connection. Reuse existing displays for moving outlines.
#[derive(Default)]
pub(super) struct Displays(Vec<(i32, Line)>);

impl Displays {
    fn trim(&mut self, keep: usize, mut send: impl FnMut(Bytes) -> bool) {
        if keep < self.0.len() {
            let ids: Vec<_> = self.0.drain(keep..).map(|(id, _)| id).collect();
            if let Some(packet) = remove(&ids) {
                send(packet);
            }
        }
    }

    pub(super) fn clear(&mut self, send: impl FnMut(Bytes) -> bool) {
        self.trim(0, send);
    }

    pub(super) fn update(&mut self, frame: &Frame, mut send: impl FnMut(Bytes) -> bool) {
        self.trim(frame.lines.len(), &mut send);
        for (index, &line) in frame.lines.iter().enumerate() {
            if let Some((id, previous)) = self.0.get_mut(index) {
                if line == *previous {
                    continue;
                }
                let Vector3 { x, y, z } = line.from;
                if line.from != previous.from && !position(*id, [x, y, z]).is_some_and(&mut send) {
                    return;
                }
                if !metadata(*id, line).is_some_and(&mut send) {
                    return;
                }
                *previous = line;
            } else {
                let id = Entity::reserve_ids(1);
                if let (Some(add), Some(data)) = (spawn(id, line), metadata(id, line)) {
                    if !send(add) {
                        return;
                    }
                    // Track the ID as soon as the spawn is queued, even if
                    // the writer then fails partway through this frame.
                    self.0.push((id, line));
                    if !send(data) {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use atoll_wire::{PlayPacket, decode_play};
    use pumpkin_util::math::boundingbox::BoundingBox;

    use super::*;

    #[test]
    fn interrupted_frame_clears_exactly_the_queued_spawns() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut frame = Frame::new(Vector3::default());
        frame.outline(BoundingBox::full_block(), Layer::Collision);
        let mut displays = Displays::default();
        let mut packets = Vec::new();
        displays.update(&frame, |data| {
            packets.push(data);
            packets.len() < 2
        });
        assert_eq!(packets.len(), 2);
        let PlayPacket::OtherSpawned { entity_id, .. } = decode_play(&packets[0])? else {
            return Err("expected a display spawn".into());
        };
        displays.clear(|data| {
            packets.push(data);
            true
        });
        assert_eq!(packets.len(), 3);
        assert_eq!(
            decode_play(&packets[2])?,
            PlayPacket::EntitiesRemoved(vec![entity_id])
        );
        Ok(())
    }

    #[test]
    fn only_the_viewer_that_received_an_outline_removes_its_displays()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut frame = Frame::new(Vector3::default());
        frame.outline(BoundingBox::full_block(), Layer::Collision);
        let mut first = Displays::default();
        let mut second = Displays::default();
        let mut packets = Vec::new();
        first.update(&frame, |packet| {
            packets.push(packet);
            true
        });
        let mut ids = Vec::new();
        assert_eq!(packets.len(), 24);
        for [spawn, _] in packets.as_chunks::<2>().0 {
            let PlayPacket::OtherSpawned {
                entity_id,
                kind: "block_display",
            } = decode_play(spawn)?
            else {
                return Err("expected a vanilla block display".into());
            };
            ids.push(entity_id);
        }
        first.update(&frame, |_| panic!("unchanged outline resent"));
        second.clear(|_| panic!("sent a removal to an uninvolved player"));
        packets.clear();
        first.clear(|packet| {
            packets.push(packet);
            true
        });
        assert_eq!(packets.len(), 1);
        assert_eq!(decode_play(&packets[0])?, PlayPacket::EntitiesRemoved(ids));
        first.clear(|_| panic!("second clear repeated removal"));
        Ok(())
    }
}
