//! Java client packets for offline login, configuration and play.
//!
//! Each writer returns the packet ID and payload for [`crate::write_frame`].

use std::time::{SystemTime, UNIX_EPOCH};

use pumpkin_data::packet::serverbound::play::CLIENT_INFORMATION;
use pumpkin_protocol::{
    ConnectionState, VarInt,
    java::server::{
        config,
        handshake::SHandShake,
        login::{SLoginAcknowledged, SLoginStart},
        play,
    },
};
use pumpkin_util::math::vector3::Vector3;
use uuid::Uuid;

use crate::{WireError, encode};

/// Select login and advertise the requested Java protocol number.
pub fn login_handshake(host: &str, port: u16, protocol: i32) -> Result<Vec<u8>, WireError> {
    encode(&SHandShake {
        protocol_version: VarInt(protocol),
        server_address: host.into(),
        server_port: port,
        next_state: ConnectionState::Login,
    })
}

/// Request fresh admission at the receiving proxy after a native transfer.
pub fn transfer_handshake(host: &str, port: u16, protocol: i32) -> Result<Vec<u8>, WireError> {
    encode(&SHandShake {
        protocol_version: VarInt(protocol),
        server_address: host.into(),
        server_port: port,
        next_state: ConnectionState::Transfer,
    })
}

/// Introduce the client. An offline server assigns its own UUID from the name.
pub fn login_start(name: &str, uuid: Uuid) -> Result<Vec<u8>, WireError> {
    if name.is_empty() || name.len() > 16 || name.chars().any(|c| c.is_control() || c == ' ') {
        return Err(WireError::Invalid("invalid player name"));
    }
    encode(&SLoginStart {
        name: name.into(),
        uuid,
    })
}

/// Acknowledge login success. On the pinned protocol compression starts *after* this frame.
pub fn login_acknowledged() -> Result<Vec<u8>, WireError> {
    encode(&SLoginAcknowledged)
}

/// Request a four-chunk view radius, full chat and server listing.
///
/// Like a real client, the packet ends with the particle preference that the
/// pinned codec does not model. Vanilla servers require it.
pub fn client_information() -> Result<Vec<u8>, WireError> {
    client_information_with("en_us", ClientSettings::default(), false)
}

/// Which chat a client asks for, in wire order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChatMode {
    /// All chat.
    #[default]
    Enabled,
    /// "Commands Only": system messages, but no player chat.
    Commands,
    /// "Hidden": no player chat either.
    Hidden,
}

/// The settings of [`client_information_with`] that a test varies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientSettings {
    /// View radius in chunks. Servers send the smaller one of this and their own.
    pub view_distance: i8,
    /// The player's chat visibility.
    pub chat_mode: ChatMode,
    /// Ask for filtered text. A real client copies this from the profanity
    /// filter of the Microsoft account.
    pub text_filtering: bool,
}

impl Default for ClientSettings {
    fn default() -> Self {
        Self {
            view_distance: 4,
            chat_mode: ChatMode::default(),
            text_filtering: false,
        }
    }
}

/// [`client_information`] with this language, such as `de_de`, and settings,
/// for configuration or, as after a change in the options screen, for play.
pub fn client_information_with(
    locale: &str,
    settings: ClientSettings,
    in_play: bool,
) -> Result<Vec<u8>, WireError> {
    let mut packet = encode(&config::SClientInformationConfig {
        locale,
        view_distance: settings.view_distance,
        chat_mode: VarInt(settings.chat_mode as i32),
        chat_colors: true,
        skin_parts: 0x7f,
        main_hand: VarInt(1),
        text_filtering: settings.text_filtering,
        server_listing: true,
    })?;
    // Particle status "all".
    crate::write_varint(&mut packet, 0)?;
    if !in_play {
        return Ok(packet);
    }
    // Both states use the same fields under different packet IDs.
    let mut fields = packet.as_slice();
    crate::read_varint(&mut fields)?;
    let mut play = Vec::new();
    crate::write_varint(&mut play, CLIENT_INFORMATION.0)?;
    play.extend_from_slice(fields);
    Ok(play)
}

/// Report no cached packs so that the server sends complete registries.
pub fn known_packs() -> Result<Vec<u8>, WireError> {
    encode(&config::SKnownPacks {
        known_packs: Vec::new(),
    })
}

/// Acknowledge the end of configuration and transition to play.
pub fn finish_configuration() -> Result<Vec<u8>, WireError> {
    encode(&config::SAcknowledgeFinishConfig)
}

/// Echo a keep-alive during configuration.
pub fn config_keep_alive(id: i64) -> Result<Vec<u8>, WireError> {
    encode(&config::SKeepAlive { keep_alive_id: id })
}

/// Echo a ping during configuration.
pub fn config_pong(id: i32) -> Result<Vec<u8>, WireError> {
    encode(&config::SConfigPong { id })
}

/// Echo a keep-alive during play.
pub fn keep_alive(id: i64) -> Result<Vec<u8>, WireError> {
    encode(&play::SKeepAlive { keep_alive_id: id })
}

/// Echo a ping during play.
pub fn pong(id: i32) -> Result<Vec<u8>, WireError> {
    encode(&play::SPlayPong { id })
}

/// Acknowledge a chunk batch and keep Pumpkin's initial delivery rate.
pub fn chunk_batch_received() -> Result<Vec<u8>, WireError> {
    encode(&play::SChunkBatch {
        chunks_per_tick: 9.0,
    })
}

/// Confirm the teleport ID and the absolute pose accepted by the client.
pub fn confirm_teleport(
    id: i32,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
) -> Result<Vec<u8>, WireError> {
    validate_rotation(yaw, pitch)?;
    encode(&play::SConfirmTeleport {
        teleport_id: VarInt(id),
        position: coordinates(position)?,
        yaw,
        pitch,
    })
}

/// Tell the server the client has finished loading the world.
pub fn player_loaded() -> Result<Vec<u8>, WireError> {
    encode(&play::SPlayerLoaded)
}

/// Acknowledge a nonnegative offset in the current play session's chat window.
pub fn chat_ack(offset: i32) -> Result<Vec<u8>, WireError> {
    if offset < 0 {
        return Err(WireError::Invalid("negative chat acknowledgement"));
    }
    encode(&play::SChatAck {
        offset: VarInt(offset),
    })
}

/// Encode an unsigned offline message up to 256 Java UTF-16 code units.
pub fn chat(text: &str) -> Result<Vec<u8>, WireError> {
    chat_fixture(text, None)
}

/// Encode offline protocol fixtures with or without the signature field.
/// The synthetic timestamp and salt cannot establish signing provenance.
pub fn chat_fixture(text: &str, signature: Option<&[u8; 256]>) -> Result<Vec<u8>, WireError> {
    if text.encode_utf16().nth(256).is_some()
        || text.chars().any(|c| c == '§' || c < ' ' || c == '\u{7f}')
    {
        return Err(WireError::Invalid("invalid chat message"));
    }
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(WireError::codec)?;
    encode(&play::SChatMessage {
        message: text,
        timestamp: i64::try_from(elapsed.as_millis()).map_err(WireError::codec)?,
        salt: 0,
        signature: signature.map(<[u8; 256]>::as_slice),
        message_count: VarInt(0),
        acknowledged: &[0; 3],
        checksum: 0,
    })
}

/// Encode an unsigned command, stripping one optional leading slash.
pub fn command(text: &str) -> Result<Vec<u8>, WireError> {
    command_verbatim(text.strip_prefix('/').unwrap_or(text))
}

/// Ask to complete a line in the chat field, with its slash.
pub fn completion(id: i32, line: &str) -> Result<Vec<u8>, WireError> {
    encode(&play::SCommandSuggestion {
        id: VarInt(id),
        command: line,
    })
}

/// Re-encode an already parsed Java command without signatures or receipts.
/// A remaining leading slash belongs to the command name.
pub fn command_verbatim(command: &str) -> Result<Vec<u8>, WireError> {
    encode(&play::SChatCommand { command })
}

/// Send an absolute player position with no horizontal collision.
pub fn move_player(position: [f64; 3], on_ground: bool) -> Result<Vec<u8>, WireError> {
    encode(&play::SPlayerPosition {
        position: coordinates(position)?,
        collision: u8::from(on_ground),
    })
}

/// Send a player rotation in degrees with no horizontal collision.
pub fn look(yaw: f32, pitch: f32, on_ground: bool) -> Result<Vec<u8>, WireError> {
    validate_rotation(yaw, pitch)?;
    encode(&play::SPlayerRotation {
        yaw,
        pitch,
        ground: on_ground,
        horizontal_collision: false,
    })
}

/// Send an absolute position and rotation in one packet, as a moving client does.
pub fn move_look(
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    on_ground: bool,
) -> Result<Vec<u8>, WireError> {
    validate_rotation(yaw, pitch)?;
    encode(&play::SPlayerPositionRotation {
        position: coordinates(position)?,
        yaw,
        pitch,
        collision: u8::from(on_ground),
    })
}

/// The sneak key in the held movement keys.
pub const SNEAK: i8 = play::SPlayerInput::SNEAK;

/// Report held movement keys as a bit set of [`play::SPlayerInput`] flags.
pub fn input(flags: i8) -> Result<Vec<u8>, WireError> {
    encode(&play::SPlayerInput { input: flags })
}

/// Start or stop sprinting for the client's own entity.
pub fn sprint(entity_id: i32, start: bool) -> Result<Vec<u8>, WireError> {
    encode(&play::SPlayerCommand {
        entity_id: VarInt(entity_id),
        action: if start {
            play::Action::StartSprinting
        } else {
            play::Action::StopSprinting
        },
        jump_boost: VarInt(0),
    })
}

/// Swing the main hand.
pub fn swing() -> Result<Vec<u8>, WireError> {
    encode(&play::SSwingArm { hand: VarInt(0) })
}

/// Attack an entity by its world-local ID.
pub fn attack(entity_id: i32) -> Result<Vec<u8>, WireError> {
    encode(&play::SAttack {
        entity_id: VarInt(entity_id),
    })
}

/// Use an entity by its world-local ID with the main hand. The packet also
/// claims a hit position, which a server must not trust, and says whether the
/// player sneaks, which a server takes over from it.
pub fn interact(entity_id: i32, claimed: [f64; 3], sneaking: bool) -> Result<Vec<u8>, WireError> {
    encode(&play::SInteract {
        entity_id: VarInt(entity_id),
        r#type: VarInt(play::ActionType::InteractAt as i32),
        target_position: Some(coordinates(claimed)?),
        hand: Some(VarInt(0)),
        sneaking,
    })
}

/// Ask to respawn after death.
pub fn respawn() -> Result<Vec<u8>, WireError> {
    encode(&play::SClientCommand::new(VarInt(
        play::SClientCommand::PERFORM_RESPAWN,
    )))
}

/// Mark the end of a client tick. Clients on the pinned version send one every tick.
pub fn client_tick_end() -> Result<Vec<u8>, WireError> {
    encode(&play::SClientTickEnd)
}

fn coordinates([x, y, z]: [f64; 3]) -> Result<Vector3<f64>, WireError> {
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return Err(WireError::Invalid("non-finite player position"));
    }
    Ok(Vector3::new(x, y, z))
}

fn validate_rotation(yaw: f32, pitch: f32) -> Result<(), WireError> {
    if !yaw.is_finite() || !(-90.0..=90.0).contains(&pitch) {
        return Err(WireError::Invalid("invalid player rotation"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PROTOCOL_VERSION, decode};

    #[test]
    fn login_and_configuration_use_state_specific_packets() -> Result<(), WireError> {
        let login = login_handshake("play.example.invalid", 25565, PROTOCOL_VERSION)?;
        assert_eq!(
            crate::edge::handshake_with_host(&login)?,
            (
                crate::edge::Intent::Login(PROTOCOL_VERSION),
                "play.example.invalid".into()
            )
        );
        // Mod loaders mark their clients this way. Nothing after it is kept.
        let marked = login_handshake("play.example.invalid\0FML3\0", 25565, PROTOCOL_VERSION)?;
        assert_eq!(
            crate::edge::handshake_with_host(&marked)?.1,
            "play.example.invalid"
        );
        let injected = login_handshake("play\r.example.invalid\0", 25565, PROTOCOL_VERSION)?;
        assert!(crate::edge::handshake_with_host(&injected).is_err());
        let handshake =
            decode::<SHandShake>(&login_handshake("localhost", 25565, PROTOCOL_VERSION)?)?;
        assert_eq!(handshake.next_state, ConnectionState::Login);
        assert_eq!(handshake.protocol_version.0, PROTOCOL_VERSION);
        let uuid = Uuid::from_u128(42);
        let profile = decode::<SLoginStart>(&login_start("Bot", uuid)?)?;
        assert_eq!(profile.uuid, uuid);
        assert_eq!(&*profile.name, "Bot");
        decode::<SLoginAcknowledged>(&login_acknowledged()?)?;
        assert!(
            decode::<config::SKnownPacks>(&known_packs()?)?
                .known_packs
                .is_empty()
        );
        decode::<config::SAcknowledgeFinishConfig>(&finish_configuration()?)?;
        let id = i64::MIN + 1;
        assert_eq!(
            decode::<config::SKeepAlive>(&config_keep_alive(id)?)?.keep_alive_id,
            id
        );
        assert_eq!(
            decode::<play::SKeepAlive>(&keep_alive(id)?)?.keep_alive_id,
            id
        );
        Ok(())
    }

    #[test]
    fn unsigned_chat_respects_java_length_and_commands_keep_nested_slashes() -> Result<(), WireError>
    {
        let text = "🌊".repeat(128);
        let bytes = chat(&text)?;
        let packet = decode::<play::SChatMessage>(&bytes)?;
        assert_eq!(packet.message, text);
        assert_eq!(packet.signature, None);
        assert_eq!(packet.acknowledged, [0; 3]);
        assert!(chat(&format!("{text}!")).is_err());
        assert!(chat("two\nlines").is_err());
        assert_eq!(command("list")?, command("/list")?);
        assert_eq!(
            decode::<play::SChatCommand>(&command("//wand")?)?.command,
            "/wand"
        );
        Ok(())
    }

    #[test]
    fn a_use_of_an_entity_says_whether_the_player_sneaks() -> Result<(), WireError> {
        for sneaking in [false, true] {
            let packet = decode::<play::SInteract>(&interact(7, [0.; 3], sneaking)?)?;
            assert_eq!((packet.entity_id.0, packet.sneaking), (7, sneaking));
        }
        Ok(())
    }

    #[test]
    fn teleport_echoes_the_accepted_pose_and_moves_use_collision_flags() -> Result<(), WireError> {
        let position = [-1.25, 64.0, 3.5];
        let ack = decode::<play::SConfirmTeleport>(&confirm_teleport(300, position, 90.0, -30.0)?)?;
        assert_eq!(ack.teleport_id.0, 300);
        assert_eq!([ack.position.x, ack.position.y, ack.position.z], position);
        assert_eq!((ack.yaw, ack.pitch), (90.0, -30.0));
        let movement = decode::<play::SPlayerPosition>(&move_player(position, true)?)?;
        assert_eq!(movement.position, ack.position);
        assert_eq!(movement.collision, 1);
        assert!(move_player([f64::NAN; 3], false).is_err());
        assert!(look(f32::INFINITY, 0.0, false).is_err());
        assert!(look(0.0, 91.0, false).is_err());
        Ok(())
    }
}
