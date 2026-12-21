use pumpkin_data::{
    entity::EntityType,
    packet::{CURRENT_MC_VERSION, PacketId, clientbound::play as id},
};
use pumpkin_protocol::{
    PositionFlag, ServerPacket,
    java::client::play::{CPlayerPosition, CSpawnEntity, CUpdateEntityPos, CUpdateEntityPosRot},
    ser::{NetworkReadExt, NetworkReadSliceExt},
};
use uuid::Uuid;

use crate::{WireError, packs, read_varint};

/// A server correction of the local player's position and view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionSync {
    /// Echo this value in the teleport acknowledgement.
    pub teleport_id: i32,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    relative_axes: [bool; 3],
    relative_yaw: bool,
    relative_pitch: bool,
}

impl PositionSync {
    /// Apply relative components to the last client pose. Angles are in degrees.
    #[must_use]
    pub fn resolve(&self, position: [f64; 3], yaw: f32, pitch: f32) -> ([f64; 3], f32, f32) {
        let mut target = self.position;
        for i in 0..3 {
            if self.relative_axes[i] {
                target[i] += position[i];
            }
        }
        (
            target,
            self.yaw + if self.relative_yaw { yaw } else { 0.0 },
            self.pitch + if self.relative_pitch { pitch } else { 0.0 },
        )
    }
}

/// Clientbound play data used by a headless client on the pinned protocol.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayPacket {
    /// Pause gameplay and acknowledge a return to the configuration packet table.
    StartConfiguration,
    /// Apply a server-provided resource pack and report progress by UUID.
    PackPush(packs::Push),
    /// Remove one resource pack, or clear the stack when the UUID is absent.
    PackPop(Option<Uuid>),
    /// The server has admitted the local player to the world.
    Login {
        /// World-local ID of the client.
        entity_id: i32,
    },
    /// Echo the token to keep the connection alive.
    KeepAlive(i64),
    /// Echo the ID in a play pong.
    Ping(i32),
    /// Acknowledge the batch to allow more chunks to be sent.
    ChunkBatchFinished,
    /// Confirm the teleport after resolving the target.
    PositionSync(PositionSync),
    /// Player chat or unsigned chat with server-side formatting.
    Chat {
        /// Absent for disguised chat, including offline Pumpkin chat.
        sender: Option<Uuid>,
        /// Raw player text or the server's decorated unsigned message.
        text: String,
    },
    /// Plain text of a system message.
    SystemMessage(String),
    /// A boss bar appeared with this identifier.
    BossbarAdded(Uuid),
    /// A boss bar with this identifier was hidden or removed.
    BossbarRemoved(Uuid),
    /// Server-supplied disconnect reason.
    Disconnect(String),
    /// The local player's health in half hearts. Zero or less means dead.
    Health(f32),
    /// A remote player has come into view.
    EntitySpawned {
        /// World-local ID used in movement packets.
        entity_id: i32,
        /// Player identity.
        uuid: Uuid,
        /// Absolute coordinates in blocks, in X, Y, Z order.
        position: [f64; 3],
    },
    /// An entity moved relative to its last known position.
    EntityDelta {
        /// World-local entity ID.
        entity_id: i32,
        /// Signed displacement in blocks, in X, Y, Z order.
        delta: [f64; 3],
    },
    /// Absolute entity movement, including moves too large for a delta.
    EntityPosition {
        /// World-local entity ID.
        entity_id: i32,
        /// Absolute coordinates in blocks, in X, Y, Z order.
        position: [f64; 3],
    },
    /// Forget the cached positions of these world-local IDs.
    EntitiesRemoved(Vec<i32>),
    /// A play packet outside this client's observation set.
    Other,
}

pub(crate) fn component(input: &mut &[u8]) -> Result<String, WireError> {
    Ok(input
        .get_component(&CURRENT_MC_VERSION)
        .map_err(WireError::codec)?
        .get_text())
}

/// Read a clientbound play packet, including its ID, after removing frame headers.
///
/// Only observed fields are decoded. World settings after the login ID and
/// chat metadata after the message body are left to the server.
pub fn decode_play(mut input: &[u8]) -> Result<PlayPacket, WireError> {
    let packet_id = PacketId(read_varint(&mut input)?);
    let packet = match packet_id {
        id::START_CONFIGURATION => PlayPacket::StartConfiguration,
        id::RESOURCE_PACK_PUSH => PlayPacket::PackPush(packs::read_push(&mut input)?),
        id::RESOURCE_PACK_POP => PlayPacket::PackPop(packs::read_pop(&mut input)?),
        id::LOGIN => {
            return Ok(PlayPacket::Login {
                entity_id: input.get_i32_be().map_err(WireError::codec)?,
            });
        }
        id::KEEP_ALIVE => PlayPacket::KeepAlive(input.get_i64_be().map_err(WireError::codec)?),
        id::PING => PlayPacket::Ping(input.get_i32_be().map_err(WireError::codec)?),
        id::CHUNK_BATCH_FINISHED => {
            if read_varint(&mut input)? < 0 {
                return Err(WireError::Invalid("negative chunk batch size"));
            }
            PlayPacket::ChunkBatchFinished
        }
        id::PLAYER_POSITION => {
            let sync =
                CPlayerPosition::read(&mut input, &CURRENT_MC_VERSION).map_err(WireError::codec)?;
            let relative = |flag| sync.relatives.contains(&flag);
            PlayPacket::PositionSync(PositionSync {
                teleport_id: sync.teleport_id.0,
                position: [sync.position.x, sync.position.y, sync.position.z],
                yaw: sync.yaw,
                pitch: sync.pitch,
                relative_axes: [PositionFlag::X, PositionFlag::Y, PositionFlag::Z].map(relative),
                relative_yaw: relative(PositionFlag::YRot),
                relative_pitch: relative(PositionFlag::XRot),
            })
        }
        id::DISGUISED_CHAT => {
            return Ok(PlayPacket::Chat {
                sender: None,
                text: component(&mut input)?,
            });
        }
        id::PLAYER_CHAT => {
            let _global_index = read_varint(&mut input)?;
            let sender = input.get_uuid().map_err(WireError::codec)?;
            let _sender_index = read_varint(&mut input)?;
            if input.get_bool().map_err(WireError::codec)? {
                input.read_slice_borrowed(256).map_err(WireError::codec)?; // Optional message signature.
            }
            return Ok(PlayPacket::Chat {
                sender: Some(sender),
                text: input
                    .get_str_bounded_borrowed(256)
                    .map_err(WireError::codec)?
                    .to_owned(),
            });
        }
        id::BOSS_EVENT => {
            let uuid = input.get_uuid().map_err(WireError::codec)?;
            return Ok(match read_varint(&mut input)? {
                0 => PlayPacket::BossbarAdded(uuid),
                1 => PlayPacket::BossbarRemoved(uuid),
                _ => PlayPacket::Other,
            });
        }
        id::SYSTEM_CHAT => {
            let text = component(&mut input)?;
            let _overlay = input.get_bool().map_err(WireError::codec)?;
            PlayPacket::SystemMessage(text)
        }
        id::DISCONNECT => PlayPacket::Disconnect(component(&mut input)?),
        id::SET_HEALTH => {
            let health = input.get_f32_be().map_err(WireError::codec)?;
            let _food = read_varint(&mut input)?;
            let _saturation = input.get_f32_be().map_err(WireError::codec)?;
            PlayPacket::Health(health)
        }
        id::ADD_ENTITY => {
            let spawn = CSpawnEntity::read_packet_data(&mut input, &CURRENT_MC_VERSION)
                .map_err(WireError::codec)?;
            if spawn.r#type.0 != i32::from(EntityType::PLAYER.id) {
                return Ok(PlayPacket::Other);
            }
            PlayPacket::EntitySpawned {
                entity_id: spawn.entity_id.0,
                uuid: spawn.entity_uuid,
                position: [spawn.position.x, spawn.position.y, spawn.position.z],
            }
        }
        id::MOVE_ENTITY_POS | id::MOVE_ENTITY_POS_ROT => {
            let (entity_id, delta) = if packet_id == id::MOVE_ENTITY_POS {
                let movement = CUpdateEntityPos::read(&mut input, &CURRENT_MC_VERSION)
                    .map_err(WireError::codec)?;
                (movement.entity_id, movement.delta)
            } else {
                let movement = CUpdateEntityPosRot::read(&mut input, &CURRENT_MC_VERSION)
                    .map_err(WireError::codec)?;
                (movement.entity_id, movement.delta)
            };
            PlayPacket::EntityDelta {
                entity_id: entity_id.0,
                delta: [delta.x, delta.y, delta.z].map(|d| f64::from(d) / 4096.0),
            }
        }
        id::ENTITY_POSITION_SYNC => {
            let entity_id = read_varint(&mut input)?;
            // Since 26.3 the path precedes the coordinates. Pumpkin sends linear paths.
            if read_varint(&mut input)? != 0 {
                return Err(WireError::Invalid("unsupported stepped entity path"));
            }
            let position = [
                input.get_f64_be().map_err(WireError::codec)?,
                input.get_f64_be().map_err(WireError::codec)?,
                input.get_f64_be().map_err(WireError::codec)?,
            ];
            let _rotation = [
                input.get_f32_be().map_err(WireError::codec)?,
                input.get_f32_be().map_err(WireError::codec)?,
                input.get_f32_be().map_err(WireError::codec)?,
            ];
            let _on_ground = input.get_bool().map_err(WireError::codec)?;
            PlayPacket::EntityPosition {
                entity_id,
                position,
            }
        }
        id::REMOVE_ENTITIES => {
            let count = read_varint(&mut input)?;
            if count < 0 || count as usize > input.len() {
                return Err(WireError::Invalid("invalid entity removal count"));
            }
            let ids = (0..count)
                .map(|_| read_varint(&mut input))
                .collect::<Result<_, _>>()?;
            PlayPacket::EntitiesRemoved(ids)
        }
        _ => return Ok(PlayPacket::Other),
    };
    if !input.is_empty() {
        return Err(WireError::Invalid("trailing play packet data"));
    }
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use pumpkin_protocol::{
        VarInt,
        java::client::play::{
            CChunkBatchEnd, CDisguisedChatMessage, CEntityPositionSync, CKeepAlive,
            CPlayDisconnect, CPlayPing, CPlayerChatMessage, CRemoveEntities, CSystemChatMessage,
            FilterType,
        },
    };
    use pumpkin_util::{math::vector3::Vector3, text::TextComponent};

    use super::*;
    use crate::encode;

    #[test]
    fn resolves_mixed_absolute_and_relative_teleports() -> Result<(), WireError> {
        let packet = CPlayerPosition::new(
            VarInt(1234),
            Vector3::new(0.5, 65.0, -0.5),
            Vector3::new(0.0, 0.0, 0.0),
            15.0,
            -45.0,
            vec![PositionFlag::X, PositionFlag::Z, PositionFlag::YRot],
        );
        let PlayPacket::PositionSync(sync) = decode_play(&encode(&packet)?)? else {
            panic!("expected position sync");
        };
        assert_eq!(sync.teleport_id, 1234);
        assert_eq!(
            sync.resolve([1.0, 64.0, 2.0], 20.0, 30.0),
            ([1.5, 65.0, 1.5], 35.0, -45.0)
        );
        Ok(())
    }

    #[test]
    fn distinguishes_unsigned_chat_system_and_disconnect() -> Result<(), WireError> {
        let body = TextComponent::text("hello ").add_child(TextComponent::text("atoll").bold());
        let chat = CDisguisedChatMessage::new(&body, VarInt(1), &body, None);
        assert_eq!(
            decode_play(&encode(&chat)?)?,
            PlayPacket::Chat {
                sender: None,
                text: "hello atoll".into()
            }
        );
        assert_eq!(
            decode_play(&encode(&CSystemChatMessage::new(&body, false))?)?,
            PlayPacket::SystemMessage("hello atoll".into())
        );
        assert_eq!(
            decode_play(&encode(&CPlayDisconnect::new(&body))?)?,
            PlayPacket::Disconnect("hello atoll".into())
        );
        Ok(())
    }

    #[test]
    fn reads_player_chat_with_or_without_a_signature() -> Result<(), WireError> {
        let sender = Uuid::from_u128(42);
        for signature in [None, Some(vec![0; 256].into_boxed_slice())] {
            let chat = CPlayerChatMessage::new(
                VarInt(1),
                sender,
                VarInt(3),
                signature,
                "chat".into(),
                0,
                0,
                Box::default(),
                None,
                FilterType::PassThrough,
                VarInt(1),
                TextComponent::text("Bot"),
                None,
            );
            assert_eq!(
                decode_play(&encode(&chat)?)?,
                PlayPacket::Chat {
                    sender: Some(sender),
                    text: "chat".into()
                }
            );
        }
        Ok(())
    }

    #[test]
    fn distinguishes_play_replies() -> Result<(), WireError> {
        assert_eq!(
            decode_play(&encode(&CPlayPing::new(-42))?)?,
            PlayPacket::Ping(-42)
        );
        assert_eq!(
            decode_play(&encode(&CChunkBatchEnd::new(4))?)?,
            PlayPacket::ChunkBatchFinished
        );
        Ok(())
    }

    #[test]
    fn decodes_player_tracking_in_block_units() -> Result<(), WireError> {
        let entity = VarInt(300);
        let uuid = Uuid::from_u128(42);
        let position = Vector3::new(0.5, 64.0, -1.0);
        let velocity = Vector3::new(0.0, 0.0, 0.0);
        let spawn = CSpawnEntity::new(
            entity,
            uuid,
            VarInt(i32::from(EntityType::PLAYER.id)),
            position,
            0.0,
            0.0,
            0.0,
            VarInt(0),
            velocity,
        );
        assert_eq!(
            decode_play(&encode(&spawn)?)?,
            PlayPacket::EntitySpawned {
                entity_id: 300,
                uuid,
                position: [0.5, 64.0, -1.0]
            }
        );
        let delta = Vector3::new(4096, -2048, 1024);
        for packet in [
            encode(&CUpdateEntityPos::new(entity, delta, true))?,
            encode(&CUpdateEntityPosRot::new(entity, delta, 64, 0, false))?,
        ] {
            assert_eq!(
                decode_play(&packet)?,
                PlayPacket::EntityDelta {
                    entity_id: 300,
                    delta: [1.0, -0.5, 0.25]
                }
            );
        }
        let sync = CEntityPositionSync::new(entity, position, velocity, 0.0, 0.0, 0.0, true);
        assert_eq!(
            decode_play(&encode(&sync)?)?,
            PlayPacket::EntityPosition {
                entity_id: 300,
                position: [0.5, 64.0, -1.0]
            }
        );
        assert_eq!(
            decode_play(&encode(&CRemoveEntities::new(&[entity]))?)?,
            PlayPacket::EntitiesRemoved(vec![300])
        );
        Ok(())
    }

    #[test]
    fn rejects_truncated_and_oversized_packets() -> Result<(), WireError> {
        let mut packet = encode(&CKeepAlive::new(i64::MIN))?;
        assert_eq!(decode_play(&packet)?, PlayPacket::KeepAlive(i64::MIN));
        assert!(decode_play(&packet[..packet.len() - 1]).is_err());
        packet.push(0);
        assert!(decode_play(&packet).is_err());
        let mut removal = Vec::new();
        crate::write_varint(&mut removal, id::REMOVE_ENTITIES.0)?;
        crate::write_varint(&mut removal, i32::MAX)?;
        assert!(decode_play(&removal).is_err());
        Ok(())
    }
}
