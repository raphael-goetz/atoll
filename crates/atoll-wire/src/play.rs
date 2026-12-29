use pumpkin_data::{
    data_component_impl::{CustomDataImpl, ItemModelImpl},
    entity::EntityType,
    meta_data_type::MetaDataType,
    packet::{CURRENT_MC_VERSION, PacketId, clientbound::play as id},
};
use pumpkin_protocol::{
    PositionFlag, ServerPacket,
    codec::item_stack_seralizer::ItemStackSerializer,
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

/// Item display fields of one entity data update. Absent fields were not sent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DisplayData {
    /// Ticks until the transformation interpolation starts. Resent to restart it.
    pub start_delta: Option<i32>,
    /// Transformation interpolation length in ticks.
    pub duration: Option<i32>,
    /// Position and rotation interpolation length, separate from the transform.
    pub teleport_duration: Option<i32>,
    /// Translation in blocks.
    pub translation: Option<[f32; 3]>,
    /// Scale per axis.
    pub scale: Option<[f32; 3]>,
    /// Rotation applied after scaling, as an XYZW quaternion.
    pub left_rotation: Option<[f32; 4]>,
    /// Rotation applied before scaling, as an XYZW quaternion.
    pub right_rotation: Option<[f32; 4]>,
    /// Packed block and sky light override.
    pub brightness: Option<i32>,
    /// View range multiplier.
    pub view_range: Option<f32>,
    /// Release item ID, or the namespaced vanilla material of a plain stack.
    pub item: Option<String>,
    /// Java item display context (head is 5, fixed is 8).
    pub item_transform: Option<u8>,
    /// `minecraft:item_model` component of the displayed stack.
    pub item_model: Option<String>,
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
    /// Replacements offered for a line in the chat field.
    Completions(Vec<String>),
    /// The commands this player can type, as the tree of the packet.
    Commands(Vec<u8>),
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
    /// An item display entered view.
    DisplaySpawned {
        /// World-local entity ID.
        entity_id: i32,
        /// Entity UUID.
        uuid: Uuid,
        /// Anchor in blocks, in X, Y, Z order.
        position: [f64; 3],
    },
    /// An entity other than a player or an item display entered view.
    OtherSpawned {
        /// World-local entity ID.
        entity_id: i32,
        /// Vanilla entity key without namespace, such as `slime`.
        kind: &'static str,
    },
    /// Item display fields of an entity data update.
    DisplayData {
        /// World-local entity ID.
        entity_id: i32,
        /// Fields present in this update.
        data: DisplayData,
    },
    /// An invisible clickable entity entered view.
    InteractionSpawned {
        /// World-local entity ID.
        entity_id: i32,
        /// Center of the base in blocks, in X, Y, Z order.
        position: [f64; 3],
    },
    /// The clickable size of an interaction entity.
    InteractionData {
        /// World-local entity ID.
        entity_id: i32,
        /// Edge length of the square base in blocks.
        width: f32,
        /// Height in blocks.
        height: f32,
    },
    /// A play packet outside this client's observation set.
    Other,
}

// Decode item display and interaction entries. Only interactions carry floats
// at both 8 and 9. Other entities and entry types are left to
// the server, since skipping them would need every metadata codec.
fn display_data(input: &mut &[u8]) -> Result<PlayPacket, WireError> {
    let entity_id = read_varint(input)?;
    let kind = |t: MetaDataType| t.id(CURRENT_MC_VERSION);
    let floats = |input: &mut &[u8], out: &mut [f32]| {
        out.iter_mut().try_for_each(|value| {
            *value = input.get_f32_be().map_err(WireError::codec)?;
            Ok::<_, WireError>(())
        })
    };
    let mut data = DisplayData::default();
    let mut display = false;
    let (mut width, mut height) = (None, None);
    loop {
        let index = input.get_u8().map_err(WireError::codec)?;
        if index == 0xff {
            break;
        }
        let r#type = read_varint(input)?;
        if r#type == kind(MetaDataType::INT) {
            let value = read_varint(input)?;
            match index {
                8 => data.start_delta = Some(value),
                9 => data.duration = Some(value),
                10 => {
                    data.teleport_duration = Some(value);
                    display = true;
                }
                16 => data.brightness = Some(value),
                _ => {}
            }
        } else if r#type == kind(MetaDataType::FLOAT) {
            let value = input.get_f32_be().map_err(WireError::codec)?;
            match index {
                8 => width = Some(value),
                9 => height = Some(value),
                17 => data.view_range = Some(value),
                _ => {}
            }
        } else if r#type == kind(MetaDataType::BYTE) && index == 24 {
            data.item_transform = Some(input.get_u8().map_err(WireError::codec)?);
            display = true;
        } else if r#type == kind(MetaDataType::BYTE) || r#type == kind(MetaDataType::BOOLEAN) {
            input.get_u8().map_err(WireError::codec)?;
        } else if r#type == kind(MetaDataType::VECTOR3) {
            let mut value = [0.; 3];
            floats(input, &mut value)?;
            match index {
                11 => data.translation = Some(value),
                12 => data.scale = Some(value),
                _ => continue,
            }
            display = true;
        } else if r#type == kind(MetaDataType::QUATERNION) {
            let mut value = [0.; 4];
            floats(input, &mut value)?;
            match index {
                13 => data.left_rotation = Some(value),
                14 => data.right_rotation = Some(value),
                _ => continue,
            }
            display = true;
        } else if r#type == kind(MetaDataType::ITEM_STACK) && index == 23 {
            let stack = ItemStackSerializer::read_with_version(input, &CURRENT_MC_VERSION)
                .map_err(WireError::codec)?;
            data.item = Some(
                stack
                    .0
                    .get_data_component::<CustomDataImpl>()
                    .and_then(|component| {
                        component
                            .data
                            .get_string("atoll:id")
                            .map(|id| id.to_string())
                    })
                    .unwrap_or_else(|| format!("minecraft:{}", stack.0.item.registry_key)),
            );
            data.item_model = stack
                .0
                .get_data_component::<ItemModelImpl>()
                .map(|model| model.id.to_string());
            display = true;
        } else {
            return Ok(PlayPacket::Other);
        }
    }
    if !input.is_empty() {
        return Err(WireError::Invalid("trailing entity data"));
    }
    if display {
        return Ok(PlayPacket::DisplayData { entity_id, data });
    }
    Ok(match (width, height) {
        (Some(width), Some(height)) => PlayPacket::InteractionData {
            entity_id,
            width,
            height,
        },
        _ => PlayPacket::Other,
    })
}

pub(crate) fn component(input: &mut &[u8]) -> Result<String, WireError> {
    Ok(input
        .get_component(&CURRENT_MC_VERSION)
        .map_err(WireError::codec)?
        .get_text())
}

/// Whether a play packet moves the client, even if its body does not decode. A
/// server ignores the movement of a client that does not confirm such a packet.
#[must_use]
pub fn is_position_sync(mut packet: &[u8]) -> bool {
    read_varint(&mut packet).is_ok_and(|id| PacketId(id) == id::PLAYER_POSITION)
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
        id::COMMANDS => return Ok(PlayPacket::Commands(input.to_vec())),
        id::COMMAND_SUGGESTIONS => {
            for _ in ["request", "start", "length"] {
                read_varint(&mut input)?;
            }
            let mut offers = Vec::new();
            for _ in 0..read_varint(&mut input)? {
                offers.push(
                    input
                        .get_str_borrowed()
                        .map_err(WireError::codec)?
                        .to_owned(),
                );
                if input.get_bool().map_err(WireError::codec)? {
                    component(&mut input)?;
                }
            }
            PlayPacket::Completions(offers)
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
            if spawn.r#type.0 == i32::from(EntityType::ITEM_DISPLAY.id) {
                return Ok(PlayPacket::DisplaySpawned {
                    entity_id: spawn.entity_id.0,
                    uuid: spawn.entity_uuid,
                    position: [spawn.position.x, spawn.position.y, spawn.position.z],
                });
            }
            if spawn.r#type.0 == i32::from(EntityType::INTERACTION.id) {
                return Ok(PlayPacket::InteractionSpawned {
                    entity_id: spawn.entity_id.0,
                    position: [spawn.position.x, spawn.position.y, spawn.position.z],
                });
            }
            if spawn.r#type.0 != i32::from(EntityType::PLAYER.id) {
                let kind = u16::try_from(spawn.r#type.0)
                    .ok()
                    .and_then(EntityType::from_raw);
                return Ok(PlayPacket::OtherSpawned {
                    entity_id: spawn.entity_id.0,
                    kind: kind.map_or("unknown", |kind| kind.resource_name),
                });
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
        id::SET_ENTITY_DATA => {
            return display_data(&mut input);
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

    /// Nothing here reads the tree, so nothing may count its bytes as left over.
    #[test]
    fn a_command_tree_arrives_whole() -> Result<(), WireError> {
        use pumpkin_protocol::java::client::play::CCommands;
        let frame = encode(&CCommands::new(Vec::new().into(), VarInt(0)))?;
        let mut body = &frame[..];
        assert_eq!(read_varint(&mut body)?, id::COMMANDS);
        assert!(!body.is_empty());
        assert_eq!(decode_play(&frame)?, PlayPacket::Commands(body.to_vec()));
        Ok(())
    }

    #[test]
    fn a_display_can_change_just_its_item_context() -> Result<(), WireError> {
        use pumpkin_protocol::java::client::play::CSetEntityMetadata;
        let metadata = [24, MetaDataType::BYTE.id(CURRENT_MC_VERSION) as u8, 8, 0xff];
        let packet = CSetEntityMetadata::new(54.into(), Box::new(metadata));
        assert_eq!(
            decode_play(&encode(&packet)?)?,
            PlayPacket::DisplayData {
                entity_id: 54,
                data: DisplayData {
                    item_transform: Some(8),
                    ..DisplayData::default()
                },
            }
        );
        Ok(())
    }

    #[test]
    fn a_display_can_send_just_the_movement_window() -> Result<(), WireError> {
        use pumpkin_protocol::java::client::play::CSetEntityMetadata;
        let metadata = [10, MetaDataType::INT.id(CURRENT_MC_VERSION) as u8, 59, 0xff];
        let packet = CSetEntityMetadata::new(300.into(), Box::new(metadata));
        assert_eq!(
            decode_play(&encode(&packet)?)?,
            PlayPacket::DisplayData {
                entity_id: 300,
                data: DisplayData {
                    teleport_duration: Some(59),
                    ..DisplayData::default()
                }
            }
        );
        Ok(())
    }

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
