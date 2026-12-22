//! What the server tells a client about its own player: world, game mode,
//! health, death, camera and overlay text. Test bots report these.

use pumpkin_data::packet::{PacketId, clientbound::play as id};
use pumpkin_protocol::ser::{NetworkReadExt, NetworkReadSliceExt};

use crate::{WireError, play::component, read_varint};

/// `GAME_EVENT` type for a game mode change.
const CHANGE_GAME_MODE: u8 = 3;

/// One decoded packet about the client's own player.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerPacket {
    /// Play login on a server.
    Login {
        /// World-local ID of the client.
        entity_id: i32,
        /// Dimension name, such as `minecraft:overworld`.
        dimension: String,
        /// Game mode, 0 survival, 1 creative, 2 adventure, 3 spectator.
        game_mode: i32,
    },
    /// The player was put into a world, after death or a world change.
    Respawn {
        /// Dimension name.
        dimension: String,
        /// Game mode, as in [`PlayerPacket::Login`].
        game_mode: i32,
    },
    /// The game mode changed.
    GameMode(i32),
    /// The view moved to this entity. Its own ID returns it to the player.
    Camera(i32),
    /// Health in half hearts and food level.
    Health {
        /// Zero or less means dead.
        health: f32,
        /// Food level, 0 to 20.
        food: i32,
    },
    /// The death screen opened with this message.
    Death(String),
    /// Text of a system message shown above the hotbar instead of in chat.
    Overlay(String),
}

fn string(input: &mut &[u8]) -> Result<String, WireError> {
    Ok(input
        .get_str_bounded_borrowed(32767)
        .map_err(WireError::codec)?
        .to_owned())
}

// The dimension type's registry index precedes the dimension name.
fn world(input: &mut &[u8]) -> Result<(String, i32), WireError> {
    read_varint(input)?;
    Ok((string(input)?, read_varint(input)?))
}

/// Decode a clientbound play packet, including its ID, if it concerns the
/// client's own player. Fields after the observed ones are ignored.
pub fn decode(mut input: &[u8]) -> Result<Option<PlayerPacket>, WireError> {
    let packet_id = PacketId(read_varint(&mut input)?);
    let input = &mut input;
    Ok(Some(match packet_id {
        id::LOGIN => {
            let entity_id = input.get_i32_be().map_err(WireError::codec)?;
            let _hardcore = input.get_bool().map_err(WireError::codec)?;
            for _ in 0..read_varint(input)? {
                string(input)?;
            }
            // Player limit, view distance and simulation distance.
            for _ in 0..3 {
                read_varint(input)?;
            }
            // Reduced debug information, respawn screen and limited crafting.
            for _ in 0..3 {
                input.get_bool().map_err(WireError::codec)?;
            }
            let (dimension, game_mode) = world(input)?;
            PlayerPacket::Login {
                entity_id,
                dimension,
                game_mode,
            }
        }
        id::RESPAWN => {
            let (dimension, game_mode) = world(input)?;
            PlayerPacket::Respawn {
                dimension,
                game_mode,
            }
        }
        id::GAME_EVENT => {
            let event = input.get_u8().map_err(WireError::codec)?;
            let value = input.get_f32_be().map_err(WireError::codec)?;
            if event != CHANGE_GAME_MODE {
                return Ok(None);
            }
            PlayerPacket::GameMode(value as i32)
        }
        id::SET_CAMERA => PlayerPacket::Camera(read_varint(input)?),
        id::SET_HEALTH => PlayerPacket::Health {
            health: input.get_f32_be().map_err(WireError::codec)?,
            food: read_varint(input)?,
        },
        id::PLAYER_COMBAT_KILL => {
            let _player = read_varint(input)?;
            PlayerPacket::Death(component(input)?)
        }
        id::SYSTEM_CHAT => {
            let text = component(input)?;
            if !input.get_bool().map_err(WireError::codec)? {
                return Ok(None);
            }
            PlayerPacket::Overlay(text)
        }
        _ => return Ok(None),
    }))
}

#[cfg(test)]
mod tests {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::{
        VarInt,
        java::client::play::{
            CCombatDeath, CGameEvent, CLogin, CRespawn, CSetCamera, CSystemChatMessage, GameEvent,
            PlayerSpawnData,
        },
    };
    use pumpkin_util::text::TextComponent;

    use super::*;
    use crate::encode;

    fn spawn(game_mode: u8) -> PlayerSpawnData {
        PlayerSpawnData::new(
            Dimension::THE_NETHER,
            7,
            game_mode,
            -1,
            false,
            false,
            None,
            VarInt(0),
            VarInt(63),
        )
    }

    #[test]
    fn world_and_game_mode_follow_the_pinned_layout() -> Result<(), WireError> {
        let names = ["minecraft:overworld".into(), "minecraft:the_nether".into()];
        let login = CLogin::new(
            42,
            false,
            &names,
            VarInt(20),
            VarInt(8),
            VarInt(6),
            false,
            true,
            false,
            spawn(2),
            false,
            false,
        );
        let dimension = "minecraft:the_nether".to_owned();
        assert_eq!(
            decode(&encode(&login)?)?,
            Some(PlayerPacket::Login {
                entity_id: 42,
                dimension: dimension.clone(),
                game_mode: 2,
            })
        );
        assert_eq!(
            decode(&encode(&CRespawn::new(spawn(3), 0))?)?,
            Some(PlayerPacket::Respawn {
                dimension,
                game_mode: 3,
            })
        );
        Ok(())
    }

    #[test]
    fn only_overlays_and_mode_changes_are_reported() -> Result<(), WireError> {
        let text = TextComponent::text("hi");
        for (packet, expected) in [
            (
                encode(&CGameEvent::new(GameEvent::ChangeGameMode, 1.0))?,
                Some(PlayerPacket::GameMode(1)),
            ),
            (
                encode(&CGameEvent::new(GameEvent::BeginRaining, 1.0))?,
                None,
            ),
            (
                encode(&CSetCamera::new(VarInt(300)))?,
                Some(PlayerPacket::Camera(300)),
            ),
            (
                encode(&CCombatDeath::new(VarInt(1), &text))?,
                Some(PlayerPacket::Death("hi".into())),
            ),
            (
                encode(&CSystemChatMessage::new(&text, true))?,
                Some(PlayerPacket::Overlay("hi".into())),
            ),
            (encode(&CSystemChatMessage::new(&text, false))?, None),
        ] {
            assert_eq!(decode(&packet)?, expected);
        }
        Ok(())
    }
}
