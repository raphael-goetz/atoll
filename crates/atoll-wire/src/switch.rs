//! Control packets for a proxy-owned play → configuration → play transition.
//!
//! The two packet tables reuse IDs. Callers must supply the phase of the link
//! they read, even while the other link is in a different phase.

use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

use pumpkin_data::{
    packet::{PacketId, clientbound as cb, serverbound as sb},
    translation::java,
};
use pumpkin_protocol::{
    ServerPacket,
    java::{
        client::{
            config::CConfigResetChat,
            login::CLoginDisconnect,
            play::{CPlayDisconnect, CStartConfiguration},
        },
        server::{config, play},
    },
    ser::NetworkReadSliceExt,
};
use pumpkin_util::text::{TextComponent, TextContent};
use uuid::Uuid;

use crate::{
    CURRENT_MC_VERSION, WireError, decode, decode_config, edge, encode, packs, read_varint,
    write_varint,
};

/// Request a return to configuration. The client still uses play until its acknowledgement.
pub fn start_configuration() -> Result<Vec<u8>, WireError> {
    encode(&CStartConfiguration)
}

/// Last play packet sent by the client before switching packet tables.
pub fn configuration_acknowledged() -> Result<Vec<u8>, WireError> {
    encode(&play::SConfigurationAcknowledged)
}

/// Start a fresh last-seen window for a new backend's signature cache.
/// Never send this while a switch can still roll back to the original play stream.
pub fn reset_chat() -> Result<Vec<u8>, WireError> {
    encode(&CConfigResetChat)
}

/// A translated play disconnect indicating an orderly server shutdown.
pub fn shutdown() -> Result<Vec<u8>, WireError> {
    #[allow(deprecated)] // The replacement macro requires a direct pumpkin-macros dependency.
    let reason = TextComponent::translate(java::MULTIPLAYER_DISCONNECT_SERVER_SHUTDOWN, []);
    encode(&CPlayDisconnect::new(&reason))
}

/// A packet from the authenticated client. Forward allowed chat packets and
/// receipts unchanged, in order, only to the backend for that play phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientPacket<'a> {
    /// An unsigned command, without a leading slash.
    Command(&'a str),
    /// The client has left play.
    Acknowledged,
    /// The client has accepted the current configuration.
    Finish,
    /// Reply to the destination's known-packs request.
    KnownPacks,
    /// A resource pack report belonging to the proxy-owned offer.
    PackResponse {
        /// Correlation ID from the push.
        uuid: Uuid,
        /// Progress or terminal result, including unrecognized codes.
        status: packs::Status,
    },
    /// Echoed challenge, in the specified phase.
    KeepAlive(i64),
    /// Play-phase control traffic needed while the world is loading.
    LoadReply,
    /// The client explicitly acknowledged loading the current world.
    PlayerLoaded,
    /// The client asked to leave the death screen.
    Respawn,
    /// Public chat carrying last-seen metadata.
    Chat,
    /// A signed command or slash-prefixed chat that Pumpkin dispatches as a
    /// command. Check its route before forwarding the original packet.
    ChatCommand(&'a str),
    /// Standalone last-seen offset.
    ChatAck,
    /// Initial or renewed signing session.
    ChatSession,
    /// An ordinary packet, including any settings or channel update already recorded.
    Other,
}

/// A packet from a managed backend. The wire bytes remain owned by the caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendPacket {
    /// The destination is ready for its configuration acknowledgement.
    Finish,
    /// Begin the known-packs exchange.
    KnownPacks,
    /// Backend push or pop that would change the proxy-owned pack stack.
    ResourcePack,
    /// One dynamic registry. A proxy can stage the registry stream until Finish.
    Registry,
    /// The backend asked to reset the client's chat state.
    ResetChat,
    /// Join Game, the start of the new world.
    Login,
    /// Player chat containing a connection-local message index.
    Chat,
    /// A kick in the current phase. Forward terminal kicks verbatim.
    Disconnect {
        /// Only a recognized transient server condition permits fallback.
        recoverable: bool,
    },
    /// A packet outside the proxy control flow.
    Other,
}

/// Why this kick was sent, for a log. Only a translation key: free text can name
/// a person or quote a ban.
pub fn kick_key(packet: &[u8]) -> Option<String> {
    let mut fields = packet;
    let id = PacketId(read_varint(&mut fields).ok()?);
    if id != cb::play::DISCONNECT && id != cb::config::DISCONNECT {
        return None;
    }
    match fields
        .get_component(&CURRENT_MC_VERSION)
        .ok()?
        .0
        .content
        .as_ref()
    {
        TextContent::Translate { translate, .. } => Some(translate.to_string()),
        TextContent::Text { text } if text == "Server stopped" => Some(text.to_string()),
        _ => None,
    }
}

fn respawns(packet: &[u8]) -> bool {
    decode::<play::SClientCommand>(packet)
        .is_ok_and(|command| command.action_id.0 == play::SClientCommand::PERFORM_RESPAWN)
}

fn recoverable(reason: &TextComponent, in_play: bool) -> bool {
    if !reason.0.extra.is_empty() {
        return false;
    }
    match reason.0.content.as_ref() {
        TextContent::Translate {
            translate, with, ..
        } if with.is_empty() => matches!(
            translate.as_ref(),
            java::MULTIPLAYER_DISCONNECT_SERVER_SHUTDOWN
                | java::MULTIPLAYER_DISCONNECT_SERVER_FULL
                | java::DISCONNECT_TIMEOUT
        ),
        // The pinned engine's shutdown path uses this exact literal in
        // vendor/pumpkin/crates/pumpkin-core/src/lib.rs.
        TextContent::Text { text } => {
            text == "Server stopped" || (in_play && text == "The match was reset or closed.")
        }
        _ => false,
    }
}

/// Apply the same strict kick policy to a login refusal, whose component is JSON.
pub fn recoverable_login(packet: &[u8]) -> Result<bool, WireError> {
    let reason = decode::<CLoginDisconnect>(packet)?.json_reason;
    Ok(serde_json::from_str::<TextComponent>(&reason)
        .is_ok_and(|reason| recoverable(&reason, false)))
}

/// Inspect one backend packet without decoding ordinary gameplay or world data.
pub fn backend(packet: &[u8], in_play: bool) -> Result<BackendPacket, WireError> {
    let mut fields = packet;
    let id = PacketId(read_varint(&mut fields)?);
    if in_play {
        edge::check_play(packet, false)?;
    } else {
        edge::config_finished(packet, false)?;
    }
    match (in_play, id) {
        (true, cb::play::TRANSFER) | (false, cb::config::TRANSFER) => {
            Err(WireError::Invalid("backend transfer forbidden"))
        }
        (true, cb::play::COOKIE_REQUEST | cb::play::STORE_COOKIE)
        | (false, cb::config::COOKIE_REQUEST | cb::config::STORE_COOKIE)
            if fields.get_str_borrowed().map_err(WireError::codec)? == crate::migration::KEY =>
        {
            Err(WireError::Invalid("reserved edge cookie"))
        }
        (true, cb::play::DISCONNECT) | (false, cb::config::DISCONNECT) => {
            // Unknown rich-text forms must never turn a ban into fallback.
            let transient = fields
                .get_component(&CURRENT_MC_VERSION)
                .is_ok_and(|reason| fields.is_empty() && recoverable(&reason, in_play));
            Ok(BackendPacket::Disconnect {
                recoverable: transient,
            })
        }
        (true, cb::play::LOGIN) => {
            crate::decode_play(packet)?;
            Ok(BackendPacket::Login)
        }
        (true, cb::play::PLAYER_CHAT) => Ok(BackendPacket::Chat),
        (true, cb::play::RESOURCE_PACK_PUSH | cb::play::RESOURCE_PACK_POP)
        | (false, cb::config::RESOURCE_PACK_PUSH | cb::config::RESOURCE_PACK_POP) => {
            Ok(BackendPacket::ResourcePack)
        }
        (false, cb::config::RESET_CHAT) => {
            exhausted(fields)?;
            Ok(BackendPacket::ResetChat)
        }
        (false, cb::config::SELECT_KNOWN_PACKS) => {
            decode_config(packet)?;
            Ok(BackendPacket::KnownPacks)
        }
        (false, cb::config::REGISTRY_DATA) => {
            decode_config(packet)?;
            Ok(BackendPacket::Registry)
        }
        (false, cb::config::FINISH_CONFIGURATION) => Ok(BackendPacket::Finish),
        _ => Ok(BackendPacket::Other),
    }
}

/// Validate a complete opening packet before giving up the old backend.
/// Pumpkin opens with its brand. Also support the registry negotiation and
/// liveness packets that can precede it on other managed endpoints.
pub fn valid_start(packet: &[u8]) -> Result<(), WireError> {
    let mut fields = packet;
    match PacketId(read_varint(&mut fields)?) {
        cb::config::CUSTOM_PAYLOAD => {
            let channel = fields.get_str_borrowed().map_err(WireError::codec)?;
            if channel != "minecraft:brand" {
                return Err(WireError::Invalid("expected a configuration brand"));
            }
            fields.get_str_borrowed().map_err(WireError::codec)?;
            exhausted(fields)
        }
        cb::config::UPDATE_ENABLED_FEATURES => {
            let count = read_varint(&mut fields)?;
            if count < 0 {
                return Err(WireError::Invalid("negative enabled feature count"));
            }
            for _ in 0..count {
                fields.get_str_borrowed().map_err(WireError::codec)?;
            }
            exhausted(fields)
        }
        cb::config::SELECT_KNOWN_PACKS
        | cb::config::REGISTRY_DATA
        | cb::config::KEEP_ALIVE
        | cb::config::PING => {
            decode_config(packet)?;
            Ok(())
        }
        _ => Err(WireError::Invalid(
            "unexpected initial configuration packet",
        )),
    }
}

fn exhausted(fields: &[u8]) -> Result<(), WireError> {
    if fields.is_empty() {
        Ok(())
    } else {
        Err(WireError::Invalid("trailing switch packet data"))
    }
}

const REGISTER: &str = "minecraft:register";
const UNREGISTER: &str = "minecraft:unregister";
const MAX_CHANNELS: usize = 128;
const MAX_CHANNEL_BYTES: usize = 128;

/// Encode a client plugin registration or removal for the indicated phase.
pub fn registration(
    channels: &[&str],
    register: bool,
    in_play: bool,
) -> Result<Vec<u8>, WireError> {
    if channels.is_empty()
        || channels.len() > MAX_CHANNELS
        || channels.iter().any(|name| !valid_channel(name))
    {
        return Err(WireError::Invalid("invalid plugin registration"));
    }
    let channel = if register { REGISTER } else { UNREGISTER };
    let names = channels.join("\0");
    let data = names.as_bytes();
    if in_play {
        encode(&play::SCustomPayload { channel, data })
    } else {
        encode(&config::SPluginMessage { channel, data })
    }
}

fn valid_channel(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_CHANNEL_BYTES && !name.chars().any(char::is_control)
}

/// How long a play packet can wait for the server to confirm its player.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hold {
    /// Not at all. The client says it once and waits for the answer, so
    /// holding it back would leave the player in place for good.
    Pass,
    /// It says nothing once its moment has passed.
    Drop,
    /// A step of the player, by packet number and whether it ends on the
    /// ground. Only the newest one of an unbroken way matters.
    Move(i32, bool),
    /// As long as necessary, in order.
    Keep,
}

/// Bounded, per-connection state that a new backend needs. No chat messages,
/// receipt offsets, arbitrary custom payloads or old registry replies are cached.
#[derive(Default)]
pub struct ClientState {
    settings: Option<Vec<u8>>,
    full_chat: Option<bool>,
    locale: String,
    brand: Option<Vec<u8>>,
    channels: BTreeSet<Box<str>>,
    session: Option<(i64, Vec<u8>)>,
}

impl ClientState {
    /// The client's current language, defaulting to English before its first update.
    #[must_use]
    pub fn locale(&self) -> &str {
        if self.locale.is_empty() {
            "en_us"
        } else {
            &self.locale
        }
    }

    /// Whether the client shows player chat, not only commands or nothing.
    /// Unknown until the first client settings packet. Play updates return
    /// [`ClientPacket::LoadReply`]. The packet's text filtering flag has no
    /// accessor: a network's filter applies to every player alike.
    #[must_use]
    pub fn full_chat(&self) -> Option<bool> {
        self.full_chat
    }

    /// The latest unexpired session announcement, for the new backend in play.
    /// The backend still validates the key against the forwarded identity.
    #[must_use]
    pub fn chat_session(&self) -> Option<&[u8]> {
        let (expiry, bytes) = self.session.as_ref()?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis();
        (u128::try_from(*expiry).ok()? > now).then_some(bytes)
    }

    /// Generate one configuration snapshot for a newly attached destination.
    pub fn configuration(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.settings.iter().chain(&self.brand).cloned()
    }

    /// The pinned backend creates its channel table in play. Send the latest
    /// set after Join Game, including changes made during configuration.
    pub fn play_registration(&self) -> Result<Option<Vec<u8>>, WireError> {
        if self.channels.is_empty() {
            return Ok(None);
        }
        let names: Vec<_> = self.channels.iter().map(AsRef::as_ref).collect();
        registration(&names, true, true).map(Some)
    }

    /// What to do with this play packet while the server has not confirmed the
    /// player yet. Records nothing: a packet that goes on still passes
    /// [`Self::observe`].
    #[must_use]
    pub fn hold(packet: &[u8]) -> Hold {
        let mut fields = packet;
        match read_varint(&mut fields).map(PacketId) {
            Ok(sb::play::PLAYER_LOADED | sb::play::KEEP_ALIVE) => Hold::Pass,
            Ok(sb::play::CLIENT_COMMAND) if respawns(packet) => Hold::Pass,
            Ok(sb::play::CLIENT_TICK_END) => Hold::Drop,
            Ok(
                id @ (sb::play::MOVE_PLAYER_POS
                | sb::play::MOVE_PLAYER_POS_ROT
                | sb::play::MOVE_PLAYER_ROT
                | sb::play::MOVE_PLAYER_STATUS_ONLY),
                // All of them end with the flags. The lowest bit is the ground.
            ) => Hold::Move(id.0, packet.last().is_some_and(|flags| flags & 1 != 0)),
            // A swing uses the player's position and aim to detect an air
            // click. Keep it in order, just like a dismount between steps.
            _ => Hold::Keep,
        }
    }

    /// Validate one packet and retain only state that survives a switch.
    /// An acknowledgement is valid only when explicitly requested by the proxy.
    pub fn observe<'a>(
        &mut self,
        packet: &'a [u8],
        in_play: bool,
    ) -> Result<ClientPacket<'a>, WireError> {
        let mut fields = packet;
        let id = PacketId(read_varint(&mut fields)?);
        if in_play {
            if id == sb::play::CONFIGURATION_ACKNOWLEDGED {
                exhausted(fields)?;
                return Ok(ClientPacket::Acknowledged);
            }
            edge::check_play(packet, true)?;
        } else if edge::config_finished(packet, true)? {
            return Ok(ClientPacket::Finish);
        }
        match (in_play, id) {
            (true, sb::play::COOKIE_RESPONSE) | (false, sb::config::COOKIE_RESPONSE)
                if fields.get_str_borrowed().map_err(WireError::codec)?
                    == crate::migration::KEY =>
            {
                return Err(WireError::Invalid("reserved edge cookie"));
            }
            (true, sb::play::RESOURCE_PACK) | (false, sb::config::RESOURCE_PACK) => {
                let (uuid, status) = packs::read_response(packet, in_play)?;
                return Ok(ClientPacket::PackResponse { uuid, status });
            }
            (true, sb::play::CLIENT_INFORMATION) | (false, sb::config::CLIENT_INFORMATION) => {
                self.update_settings(fields)?;
                if in_play {
                    return Ok(ClientPacket::LoadReply);
                }
            }
            (true, sb::play::CUSTOM_PAYLOAD) => {
                let payload = decode::<play::SCustomPayload>(packet)?;
                self.update_payload(payload.channel, payload.data)?;
                if matches!(payload.channel, "minecraft:brand" | REGISTER | UNREGISTER) {
                    return Ok(ClientPacket::LoadReply);
                }
            }
            (false, sb::config::CUSTOM_PAYLOAD) => {
                let payload = decode::<config::SPluginMessage>(packet)?;
                self.update_payload(payload.channel, payload.data)?;
            }
            (false, sb::config::SELECT_KNOWN_PACKS) => {
                // The pinned reader enforces a 64-entry limit before allocating.
                decode::<config::SKnownPacks>(packet)?;
                return Ok(ClientPacket::KnownPacks);
            }
            (false, sb::config::KEEP_ALIVE) => {
                return Ok(ClientPacket::KeepAlive(
                    decode::<config::SKeepAlive>(packet)?.keep_alive_id,
                ));
            }
            (true, sb::play::KEEP_ALIVE) => {
                return Ok(ClientPacket::KeepAlive(
                    decode::<play::SKeepAlive>(packet)?.keep_alive_id,
                ));
            }
            (true, sb::play::PLAYER_LOADED) => {
                exhausted(fields)?;
                return Ok(ClientPacket::PlayerLoaded);
            }
            (true, sb::play::ACCEPT_TELEPORTATION) => {
                decode::<play::SConfirmTeleport>(packet)?;
                return Ok(ClientPacket::LoadReply);
            }
            (true, sb::play::CHUNK_BATCH_RECEIVED) => {
                decode::<play::SChunkBatch>(packet)?;
                return Ok(ClientPacket::LoadReply);
            }
            (true, sb::play::PONG) => {
                decode::<play::SPlayPong>(packet)?;
                return Ok(ClientPacket::LoadReply);
            }
            (true, sb::play::CLIENT_COMMAND) if respawns(packet) => {
                return Ok(ClientPacket::Respawn);
            }
            (true, sb::play::CHAT_COMMAND) => {
                return Ok(ClientPacket::Command(
                    decode::<play::SChatCommand>(packet)?.command,
                ));
            }
            (true, sb::play::CHAT_COMMAND_SIGNED) => {
                return Ok(ClientPacket::ChatCommand(
                    decode::<play::SChatCommandSigned>(packet)?.command,
                ));
            }
            (true, sb::play::CHAT) => {
                // Match handle_chat_message in the pinned engine. A direct
                // message sent this way must pass the same check as /msg.
                let chat = decode::<play::SChatMessage>(packet)?;
                return Ok(chat
                    .message
                    .strip_prefix('/')
                    .map_or(ClientPacket::Chat, ClientPacket::ChatCommand));
            }
            (true, sb::play::CHAT_ACK) => {
                if decode::<play::SChatAck>(packet)?.offset.0 < 0 {
                    return Err(WireError::Invalid("negative chat acknowledgement"));
                }
                return Ok(ClientPacket::ChatAck);
            }
            (true, sb::play::CHAT_SESSION_UPDATE) => {
                if packet.len() > 8 * 1024 {
                    return Err(WireError::Invalid("oversized chat session"));
                }
                let session = decode::<play::SPlayerSession>(packet)?;
                self.session = Some((session.expires_at, packet.to_vec()));
                return Ok(ClientPacket::ChatSession);
            }
            _ => {}
        }
        Ok(ClientPacket::Other)
    }

    fn update_settings(&mut self, fields: &[u8]) -> Result<(), WireError> {
        // The two states use identical fields but different packet IDs. Preserve
        // the client's exact bytes, including any trailing particle preferences.
        if fields.len() > 128 {
            return Err(WireError::Invalid("oversized client settings"));
        }
        let mut input = fields;
        let settings = config::SClientInformationConfig::read(&mut input, &CURRENT_MC_VERSION)
            .map_err(WireError::codec)?;
        if settings.locale.encode_utf16().nth(16).is_some() {
            return Err(WireError::Invalid("oversized client locale"));
        }
        self.locale = settings.locale.to_owned();
        self.full_chat = Some(settings.chat_mode.0 == 0);
        let mut bytes = Vec::new();
        write_varint(&mut bytes, sb::config::CLIENT_INFORMATION.0)?;
        bytes.extend_from_slice(fields);
        self.settings = Some(bytes);
        Ok(())
    }

    fn update_payload(&mut self, channel: &str, data: &[u8]) -> Result<(), WireError> {
        if channel == crate::pack_gate::CHANNEL {
            return Err(WireError::Invalid("reserved pack gate channel"));
        }
        if channel == "minecraft:brand" {
            if data.len() > 512 {
                return Err(WireError::Invalid("oversized client brand"));
            }
            self.brand = Some(encode(&config::SPluginMessage { channel, data })?);
        } else if matches!(channel, REGISTER | UNREGISTER) {
            if data.is_empty() || data.len() > MAX_CHANNELS * (MAX_CHANNEL_BYTES + 1) {
                return Err(WireError::Invalid("invalid plugin registration size"));
            }
            let names = std::str::from_utf8(data).map_err(WireError::codec)?;
            for (index, name) in names.split_terminator('\0').enumerate() {
                if index >= MAX_CHANNELS || !valid_channel(name) {
                    return Err(WireError::Invalid("invalid plugin registration"));
                }
                if channel == REGISTER {
                    if self.channels.len() == MAX_CHANNELS && !self.channels.contains(name) {
                        return Err(WireError::Invalid("too many plugin channels"));
                    }
                    self.channels.insert(name.into());
                } else {
                    self.channels.remove(name);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PlayPacket, decode_play, serverbound};
    use pumpkin_protocol::{
        VarInt,
        java::client::config::{
            CConfigDisconnect, CFeatureFlags, CFinishConfig, CKnownPacks, CPluginMessage,
        },
    };
    use serde_json::json;

    #[test]
    fn client_cannot_forge_proxy_pack_state() -> Result<(), WireError> {
        let channel = crate::pack_gate::CHANNEL;
        let data = b"forged";
        let mut state = ClientState::default();
        let config = encode(&config::SPluginMessage { channel, data })?;
        let play = encode(&play::SCustomPayload { channel, data })?;
        for (frame, in_play) in [(config, false), (play, true)] {
            assert!(matches!(
                state.observe(&frame, in_play),
                Err(WireError::Invalid("reserved pack gate channel"))
            ));
        }
        Ok(())
    }

    #[test]
    fn registry_bodies_are_checked_after_the_opener() -> Result<(), WireError> {
        let packet = &crate::limbo::configuration()?[1];
        assert_eq!(backend(packet, false)?, BackendPacket::Registry);
        assert!(backend(&packet[..packet.len() - 1], false).is_err());
        let mut trailing = packet.clone();
        trailing.push(0);
        assert!(backend(&trailing, false).is_err());
        Ok(())
    }

    #[test]
    fn only_a_complete_configuration_opener_allows_cutover() -> Result<(), WireError> {
        for packet in [
            encode(&CPluginMessage::new("minecraft:brand", b"\x05Atoll"))?,
            encode(&CFeatureFlags::new(&["minecraft:vanilla"]))?,
            encode(&CKnownPacks::new(&[]))?,
        ] {
            valid_start(&packet)?;
            assert!(valid_start(&packet[..packet.len() - 1]).is_err());
        }
        for packet in [
            encode(&CFinishConfig)?,
            encode(&CConfigDisconnect::new("Access denied"))?,
            start_configuration()?,
        ] {
            assert!(valid_start(&packet).is_err());
        }
        Ok(())
    }

    #[test]
    fn digging_and_vehicle_moves_keep_their_place_in_the_walk() -> Result<(), WireError> {
        let dig = encode(&play::SPlayerAction {
            status: VarInt(0),
            position: pumpkin_util::math::position::BlockPos::new(0, 64, 0),
            face: 1,
            sequence: VarInt(1),
        })?;
        let ride = encode(&play::SMoveVehicle {
            x: 1.0,
            y: 64.0,
            z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        })?;
        for packet in [
            dig,
            ride,
            serverbound::swing()?,
            serverbound::input(serverbound::SNEAK)?,
            serverbound::input(0)?,
        ] {
            assert_eq!(ClientState::hold(&packet), Hold::Keep);
        }
        Ok(())
    }

    #[test]
    fn loading_replies_require_exact_bodies() -> Result<(), WireError> {
        let mut state = ClientState::default();
        for mut frame in [
            serverbound::confirm_teleport(1, [0.0; 3], 0.0, 0.0)?,
            serverbound::chunk_batch_received()?,
            serverbound::pong(1)?,
        ] {
            assert_eq!(state.observe(&frame, true)?, ClientPacket::LoadReply);
            assert!(state.observe(&frame[..frame.len() - 1], true).is_err());
            frame.push(0);
            assert!(state.observe(&frame, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn only_a_complete_player_loaded_acknowledges_the_world() -> Result<(), WireError> {
        let mut state = ClientState::default();
        let mut loaded = serverbound::player_loaded()?;
        assert_eq!(state.observe(&loaded, true)?, ClientPacket::PlayerLoaded);
        assert_eq!(ClientState::hold(&loaded), Hold::Pass);
        loaded.push(0);
        assert!(state.observe(&loaded, true).is_err());
        let respawn = serverbound::respawn()?;
        assert_eq!(state.observe(&respawn, true)?, ClientPacket::Respawn);
        assert_eq!(ClientState::hold(&respawn), Hold::Pass);
        let tick = serverbound::client_tick_end()?;
        assert_eq!(ClientState::hold(&tick), Hold::Drop);
        assert_eq!(ClientState::hold(&serverbound::attack(1)?), Hold::Keep);
        for ground in [true, false] {
            for step in [
                serverbound::move_player([1.0; 3], ground)?,
                serverbound::look(1.0, 1.0, ground)?,
                serverbound::move_look([1.0; 3], 1.0, 1.0, ground)?,
            ] {
                assert!(matches!(ClientState::hold(&step), Hold::Move(_, end) if end == ground));
            }
        }
        for reply in [
            serverbound::confirm_teleport(1, [0.0; 3], 0.0, 0.0)?,
            serverbound::chunk_batch_received()?,
            serverbound::pong(1)?,
            registration(&["test:channel"], true, true)?,
        ] {
            assert_eq!(state.observe(&reply, true)?, ClientPacket::LoadReply);
        }
        for action in [
            serverbound::move_player([1.0; 3], true)?,
            encode(&play::SCustomPayload {
                channel: "test:action",
                data: b"action",
            })?,
        ] {
            assert_eq!(state.observe(&action, true)?, ClientPacket::Other);
        }
        Ok(())
    }

    #[test]
    fn acknowledgements_use_the_right_packet_table() -> Result<(), WireError> {
        let mut state = ClientState::default();
        let start = start_configuration()?;
        assert_eq!(decode_play(&start)?, PlayPacket::StartConfiguration);
        assert!(backend(&start, true).is_err());
        let mut ack = configuration_acknowledged()?;
        assert_eq!(state.observe(&ack, true)?, ClientPacket::Acknowledged);
        assert!(state.observe(&ack, false).is_err());
        ack.push(0);
        assert!(state.observe(&ack, true).is_err());
        assert_eq!(backend(&reset_chat()?, false)?, BackendPacket::ResetChat);
        assert_eq!(
            state.observe(&serverbound::known_packs()?, false)?,
            ClientPacket::KnownPacks
        );
        assert_eq!(
            state.observe(&serverbound::finish_configuration()?, false)?,
            ClientPacket::Finish
        );
        assert_eq!(
            state.observe(&serverbound::keep_alive(7)?, true)?,
            ClientPacket::KeepAlive(7)
        );
        assert_eq!(
            state.observe(&serverbound::command("/server hub")?, true)?,
            ClientPacket::Command("server hub")
        );
        Ok(())
    }

    #[test]
    fn replay_contains_only_current_settings_brand_and_registrations() -> Result<(), WireError> {
        use serverbound::{ChatMode, ClientSettings};
        let mut state = ClientState::default();
        assert_eq!(state.full_chat(), None);
        for in_play in [false, true] {
            for text_filtering in [false, true] {
                for (chat_mode, full) in [
                    (ChatMode::Commands, false),
                    (ChatMode::Enabled, true),
                    (ChatMode::Hidden, false),
                ] {
                    let settings = ClientSettings {
                        chat_mode,
                        text_filtering,
                        ..ClientSettings::default()
                    };
                    let packet = serverbound::client_information_with("en_us", settings, in_play)?;
                    state.observe(&packet, in_play)?;
                    assert_eq!(state.full_chat(), Some(full), "{settings:?}");
                }
            }
        }
        let mut settings = encode(&play::SClientInformationPlay {
            locale: "de_de",
            view_distance: 6,
            chat_mode: VarInt(1),
            chat_colors: false,
            skin_parts: 1,
            main_hand: VarInt(1),
            text_filtering: true,
            server_listing: false,
        })?;
        assert_eq!(state.observe(&settings, true)?, ClientPacket::LoadReply);
        assert_eq!(state.full_chat(), Some(false));
        assert!(
            state
                .observe(&settings[..settings.len() - 2], true)
                .is_err()
        );
        assert_eq!(state.full_chat(), Some(false));
        assert_eq!(state.locale(), "de_de");
        let brand = encode(&config::SPluginMessage {
            channel: "minecraft:brand",
            data: b"\x05Atoll",
        })?;
        state.observe(&brand, false)?;
        state.observe(
            &registration(&["test:one", "test:two"], true, false)?,
            false,
        )?;
        state.observe(&registration(&["test:one"], false, true)?, true)?;
        state.observe(&registration(&["test:two"], true, true)?, true)?;
        settings[0] = sb::config::CLIENT_INFORMATION.0 as u8;
        assert_eq!(state.configuration().collect::<Vec<_>>(), [settings, brand]);
        assert_eq!(
            state.play_registration()?,
            Some(registration(&["test:two"], true, true)?)
        );
        let bad = encode(&play::SCustomPayload {
            channel: REGISTER,
            data: &[b'x'; MAX_CHANNEL_BYTES + 1],
        })?;
        assert!(state.observe(&bad, true).is_err());
        Ok(())
    }

    #[test]
    fn classify_the_command_pumpkin_will_dispatch_before_forwarding() -> Result<(), WireError> {
        let mut state = ClientState::default();
        let command = "minecraft:tell Bot hello";
        assert_eq!(
            state.observe(&serverbound::command(command)?, true)?,
            ClientPacket::Command(command)
        );
        let mut signed = encode(&play::SChatCommandSigned {
            command,
            timestamp: 5,
            salt: 3,
            argument_signatures: vec![play::ArgumentSignature {
                name: "message",
                signature: &[7; 256],
            }],
            message_count: VarInt(1),
            acknowledged: &[1, 0, 0],
            checksum: 27,
        })?;
        assert_eq!(
            state.observe(&signed, true)?,
            ClientPacket::ChatCommand(command)
        );
        signed.pop();
        assert!(state.observe(&signed, true).is_err());
        let mut slash = serverbound::chat(&format!("/{command}"))?;
        assert_eq!(
            state.observe(&slash, true)?,
            ClientPacket::ChatCommand(command)
        );
        slash.push(0);
        assert!(state.observe(&slash, true).is_err());
        assert_eq!(
            state.observe(&serverbound::chat("//wand")?, true)?,
            ClientPacket::ChatCommand("/wand")
        );
        assert_eq!(
            state.observe(&serverbound::chat(" /msg")?, true)?,
            ClientPacket::Chat
        );
        Ok(())
    }

    #[test]
    fn chat_receipts_and_signed_data_are_never_replayed_as_new_messages() -> Result<(), WireError> {
        let mut state = ClientState::default();
        let mut session = play::SPlayerSession {
            session_id: Uuid::from_u128(17),
            expires_at: i64::MAX,
            public_key: vec![1; 32].into(),
            key_signature: vec![2; 256].into(),
        };
        let announcement = encode(&session)?;
        assert_eq!(
            state.observe(&announcement, true)?,
            ClientPacket::ChatSession
        );
        let chat = encode(&play::SChatMessage {
            message: "switch",
            timestamp: 5,
            salt: 3,
            signature: Some(&[7; 256]),
            message_count: VarInt(1),
            acknowledged: &[1, 0, 0],
            checksum: 27,
        })?;
        assert_eq!(state.observe(&chat, true)?, ClientPacket::Chat);
        let receipt = encode(&play::SChatAck { offset: VarInt(1) })?;
        assert_eq!(state.observe(&receipt, true)?, ClientPacket::ChatAck);
        assert!(state.configuration().next().is_none());
        assert!(state.play_registration()?.is_none());
        assert_eq!(state.chat_session(), Some(announcement.as_slice()));
        session.expires_at = 0;
        state.observe(&encode(&session)?, true)?;
        assert!(state.chat_session().is_none());
        Ok(())
    }

    #[test]
    fn arena_closure_returns_only_players_already_in_play() -> Result<(), WireError> {
        let reason = "The match was reset or closed.";
        let play = encode(&CPlayDisconnect::new(&TextComponent::text(reason)))?;
        assert_eq!(
            backend(&play, true)?,
            BackendPacket::Disconnect { recoverable: true }
        );
        assert_eq!(
            backend(&encode(&CConfigDisconnect::new(reason))?, false)?,
            BackendPacket::Disconnect { recoverable: false }
        );
        Ok(())
    }

    #[test]
    fn transient_kicks_require_a_recognized_reason() -> Result<(), WireError> {
        let recover = BackendPacket::Disconnect { recoverable: true };
        let terminal = BackendPacket::Disconnect { recoverable: false };
        assert_eq!(backend(&shutdown()?, true)?, recover);
        assert_eq!(backend(&shutdown()?[..1], true)?, terminal);
        assert_eq!(
            backend(&encode(&CConfigDisconnect::new("Server stopped"))?, false)?,
            recover
        );
        for text in [
            "Server stopped: banned",
            "multiplayer.disconnect.server_full",
            "Kicked",
        ] {
            let kick = encode(&CPlayDisconnect::new(&TextComponent::text(text)))?;
            assert_eq!(backend(&kick, true)?, terminal);
        }
        let login = |key| {
            encode(&CLoginDisconnect::new(
                json!({ "translate": key }).to_string(),
            ))
        };
        assert!(recoverable_login(&login(
            java::MULTIPLAYER_DISCONNECT_SERVER_FULL
        )?)?);
        assert!(!recoverable_login(&login(
            java::MULTIPLAYER_DISCONNECT_KICKED
        )?)?);
        Ok(())
    }
}
