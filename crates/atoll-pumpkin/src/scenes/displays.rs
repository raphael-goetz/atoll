//! A frame of packet-only props belongs to one playback on one socket.
//! No block or entity is changed in the world, even on a static lobby.

use atoll_content::SceneDisplay;
use atoll_model::rig::{Affine, Brightness, DisplayOptions};
use atoll_types::ContentId;
use bytes::Bytes;
use pumpkin_core::entity::{Entity, player::Player};
use pumpkin_data::{
    entity::EntityType, item_stack::ItemStack, tracked_data::block_display as field,
};
use pumpkin_protocol::{VarInt, java::client::play::CSpawnEntity};
use pumpkin_util::math::vector3::Vector3;
use uuid::Uuid;

use super::{SceneError, camera::absolute};
use crate::{actors, arena::presentation::Services};

fn encode(
    id: i32,
    origin: [f64; 3],
    piece: &SceneDisplay,
    stack: impl FnOnce(ContentId) -> Option<ItemStack>,
) -> Option<[Bytes; 2]> {
    match piece {
        SceneDisplay::Block {
            block,
            position,
            scale,
            brightness,
        } => {
            let state = crate::game_block_state(block.as_str())?;
            let spawn = actors::encode(&CSpawnEntity::new(
                VarInt(id),
                Uuid::new_v4(),
                VarInt(i32::from(EntityType::BLOCK_DISPLAY.id)),
                absolute(origin, *position).ok()?,
                0.,
                0.,
                0.,
                VarInt(0),
                Vector3::default(),
            ))?;
            let [x, y, z] = *scale;
            let mut data = actors::Entries::new();
            data.put(field::DATA_BLOCK_STATE_ID, VarInt(i32::from(state)))?;
            data.put(field::DATA_SCALE_ID, Vector3::new(x, y, z))?;
            if let Some(level) = *brightness {
                let light = i32::from(level);
                data.put(
                    field::DATA_BRIGHTNESS_OVERRIDE_ID,
                    VarInt((light << 4) | (light << 20)),
                )?;
            }
            Some([spawn, data.finish(id)?])
        }
        SceneDisplay::Item {
            item,
            position,
            scale,
            yaw,
            pitch,
            head,
            brightness,
        } => {
            let anchor = absolute(origin, *position).ok()?;
            let transform = Affine::trs(
                [0.; 3],
                [f64::from(*pitch), -f64::from(*yaw), 0.],
                [f64::from(*scale); 3],
            )
            .decompose()?;
            let options = DisplayOptions {
                brightness: brightness.map(|level| Brightness {
                    block: level,
                    sky: level,
                }),
                ..DisplayOptions::default()
            };
            actors::spawn_stack(
                id,
                Uuid::new_v4(),
                [anchor.x, anchor.y, anchor.z],
                transform,
                options,
                stack(*item)?,
                Some(if *head { 5 } else { 8 }),
            )
        }
    }
}

#[derive(Default)]
pub(super) struct Displays(Vec<i32>);

impl Displays {
    pub(super) fn show(
        &mut self,
        player: &Player,
        services: &Services,
        origin: [f64; 3],
        pieces: &[SceneDisplay],
    ) -> Result<(), SceneError> {
        if player.client.bedrock().is_some() {
            // A Java display is decorative and has no stock actor equivalent.
            return Ok(());
        }
        let java = player.client.java().ok_or(SceneError::Offline)?;
        self.replace(
            origin,
            pieces,
            |id| {
                let installed = services.items()?;
                if !installed.has_pack(player) {
                    return None;
                }
                installed.stack(id, 1).ok()
            },
            |packet| java.try_enqueue_packet_data(packet),
        )
    }

    fn replace(
        &mut self,
        origin: [f64; 3],
        pieces: &[SceneDisplay],
        stack: impl Fn(ContentId) -> Option<ItemStack>,
        mut send: impl FnMut(Bytes) -> bool,
    ) -> Result<(), SceneError> {
        if let Some(packet) = self.withdraw()
            && !send(packet)
        {
            return Err(SceneError::Delivery);
        }
        for piece in pieces {
            let id = Entity::reserve_ids(1);
            let [spawn, data] = encode(id, origin, piece, &stack)
                .ok_or(SceneError::Invalid("cannot draw scene display"))?;
            if !send(spawn) {
                return Err(SceneError::Delivery);
            }
            // Even a partially paired frame must be removed on interruption.
            self.0.push(id);
            if !send(data) {
                return Err(SceneError::Delivery);
            }
        }
        Ok(())
    }

    fn withdraw(&mut self) -> Option<Bytes> {
        if self.0.is_empty() {
            return None;
        }
        actors::remove(&std::mem::take(&mut self.0))
    }

    pub(super) fn release(mut self, player: &Player) {
        crate::figures::send(player, self.withdraw());
    }
}

#[cfg(test)]
mod tests {
    use atoll_wire::{PlayPacket, decode_play};
    use pumpkin_data::item::Item;
    use serde_json::json;

    use super::*;

    #[test]
    fn replacement_and_interruption_remove_only_the_displays_sent()
    -> Result<(), Box<dyn std::error::Error>> {
        let block = serde_json::from_value(json!({
            "kind":"block","block":"minecraft:black_concrete","position":[0,0,0],
            "scale":[1,3,0.02],"brightness":0
        }))?;
        let item = serde_json::from_value(json!({
            "kind":"item","item":ContentId::generate(),"position":[0.5,1.5,0.5],
            "scale":0.625,"brightness":15,"head":true
        }))?;
        let mut frame = Displays::default();
        let mut packets = vec![];
        frame.replace(
            [0.; 3],
            &[block],
            |_| None,
            |packet| {
                packets.push(packet);
                true
            },
        )?;
        let PlayPacket::OtherSpawned {
            entity_id,
            kind: "block_display",
        } = decode_play(&packets[0])?
        else {
            return Err("missing block display".into());
        };
        let result = frame.replace(
            [12., 70., 17.],
            &[item],
            |_| Some(ItemStack::new(1, &Item::PAPER)),
            |packet| {
                packets.push(packet);
                packets.len() < 5
            },
        );
        assert!(matches!(result, Err(SceneError::Delivery)));
        assert_eq!(
            decode_play(&packets[2])?,
            PlayPacket::EntitiesRemoved(vec![entity_id])
        );
        let PlayPacket::DisplaySpawned {
            entity_id,
            position,
            ..
        } = decode_play(&packets[3])?
        else {
            return Err("missing item display".into());
        };
        assert_eq!(position, [12.5, 71.5, 17.5]);
        let PlayPacket::DisplayData { data, .. } = decode_play(&packets[4])? else {
            return Err("missing item appearance".into());
        };
        assert_eq!(data.brightness, Some(0xf000f0));
        assert_eq!(data.item_transform, Some(5));
        assert_eq!(
            decode_play(&frame.withdraw().ok_or("missing cleanup")?)?,
            PlayPacket::EntitiesRemoved(vec![entity_id])
        );
        assert!(frame.withdraw().is_none());
        Ok(())
    }
}
