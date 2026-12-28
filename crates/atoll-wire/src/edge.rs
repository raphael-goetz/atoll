//! Server-side Java codecs and the small set of packets inspected by the proxy.
//! All functions consume or produce packets including their ID, without framing.

use pumpkin_data::{
    packet::{clientbound, serverbound},
    translation,
};
use pumpkin_protocol::{
    ClientPacket, ConnectionState, KnownPack, ServerPacket, VarInt,
    java::{
        client::{
            config::{CFinishConfig, CKnownPacks},
            login::{
                CApplyOptions, CEncryptionRequest, CLoginDisconnect, CLoginPluginRequest,
                CSetCompression, FLAG_COMPRESSION, FLAG_ENCRYPTION,
            },
            status::{CPingResponse, CStatusResponse},
        },
        server::{
            handshake::SHandShake,
            login::{SEncryptionResponse, SLoginPluginResponse, SLoginStart, SOptionsApplied},
            status::{SStatusPingRequest, SStatusRequest},
        },
    },
    ser::NetworkReadSliceExt,
};
use pumpkin_util::version::JavaMinecraftVersion;
use serde_json::json;
use uuid::Uuid;

use crate::{
    GAME_VERSION, LoginPacket, PROTOCOL_VERSION, WireError, decode, decode_login, encode,
    exchange::SERVER_NAME, read_varint,
};

/// The client's requested entry path. No intent proves identity or admission.
#[derive(Debug, PartialEq, Eq)]
pub enum Intent {
    /// Status works across versions.
    Status,
    /// The advertised gameplay protocol.
    Login(i32),
    /// A native transfer must authenticate and pass admission again.
    Transfer(i32),
}

/// Check the handshake and discard the untrusted virtual host.
pub fn handshake(packet: &[u8]) -> Result<Intent, WireError> {
    handshake_with_host(packet).map(|(intent, _)| intent)
}

/// Return the virtual host for routing, without the marker that mod loaders
/// append to it after a NUL. Never use this client input as a dial address.
pub fn handshake_with_host(packet: &[u8]) -> Result<(Intent, String), WireError> {
    let hello = decode::<SHandShake>(packet)?;
    let host = hello.server_address.split('\0').next().unwrap_or_default();
    if hello.server_address.encode_utf16().nth(255).is_some() || host.chars().any(char::is_control)
    {
        return Err(WireError::Invalid("invalid handshake hostname"));
    }
    let intent = match hello.next_state {
        ConnectionState::Status => Intent::Status,
        ConnectionState::Login => Intent::Login(hello.protocol_version.0),
        ConnectionState::Transfer => Intent::Transfer(hello.protocol_version.0),
        _ => return Err(WireError::Invalid("unsupported handshake intent")),
    };
    Ok((intent, host.to_owned()))
}

/// Validate a status request and respond with the pinned version and current counts.
pub fn status_response(
    packet: &[u8],
    motd: &str,
    online: u32,
    max: u32,
) -> Result<Vec<u8>, WireError> {
    decode::<SStatusRequest>(packet)?;
    let status = json!({
        "version": { "name": GAME_VERSION, "protocol": PROTOCOL_VERSION },
        "description": { "text": motd },
        "players": { "online": online, "max": max },
    });
    encode(&CStatusResponse::new(status.to_string()))
}

/// A complete server list presentation. The caller supplies validated text
/// components. The protocol number is never part of the presentation.
#[derive(Clone, Debug)]
pub struct ServerStatus {
    /// Java text component of both lines.
    pub description: serde_json::Value,
    /// Version label for clients of another protocol, or the pinned version.
    pub version: Option<String>,
    /// Displayed online and maximum counts. Absent for a hidden count.
    pub players: Option<(u32, u32)>,
    /// PNG data URI of 64 by 64 pixels.
    pub favicon: Option<String>,
}

/// Validate a status request before answering it with [`status_packet`].
pub fn status_request(packet: &[u8]) -> Result<(), WireError> {
    decode::<SStatusRequest>(packet).map(drop)
}

/// Encode authored presentation data as the answer to a status request. Fails
/// if the complete text exceeds the 32,767 bytes a client accepts.
pub fn status_packet(status: &ServerStatus) -> Result<Vec<u8>, WireError> {
    let version = status.version.as_deref().unwrap_or(GAME_VERSION);
    let mut body = json!({
        "version": { "name": version, "protocol": PROTOCOL_VERSION },
        "description": status.description,
    });
    if let Some((online, max)) = status.players {
        body["players"] = json!({ "online": online, "max": max });
    }
    if let Some(icon) = &status.favicon {
        body["favicon"] = json!(icon);
    }
    encode(&CStatusResponse::new(body.to_string()))
}

/// Return the exact nonce from the server list ping.
pub fn pong(packet: &[u8]) -> Result<Vec<u8>, WireError> {
    encode(&CPingResponse::new(
        decode::<SStatusPingRequest>(packet)?.payload,
    ))
}

/// Let the client's language pack render the version error before a locale is known.
pub fn incompatible_version() -> Result<Vec<u8>, WireError> {
    let component = json!({
        "translate": translation::java::MULTIPLAYER_DISCONNECT_INCOMPATIBLE,
        "with": [GAME_VERSION],
        "fallback": "Incompatible client! Please use %s"
    });
    encode(&CLoginDisconnect::new(component.to_string()))
}

/// Construct a plain login refusal.
pub fn login_disconnect(reason: &str) -> Result<Vec<u8>, WireError> {
    encode(&CLoginDisconnect::new(json!({"text":reason}).to_string()))
}

/// Read the claimed login name. Never trust a client-supplied profile ID.
pub fn login_name(packet: &[u8]) -> Result<String, WireError> {
    let name = decode::<SLoginStart>(packet)?.name;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(WireError::Invalid("invalid login name"));
    }
    Ok(name.into_string())
}

/// Online encryption request for Java 26.4 and later.
pub fn encryption_request(salt: i64, public_key: &[u8]) -> Result<Vec<u8>, WireError> {
    encode(&CEncryptionRequest::new(
        salt,
        SERVER_NAME,
        public_key,
        &[],
        true,
    ))
}

/// Read the per-connection salt and DER public key, requiring online authentication.
pub fn decode_encryption_request(packet: &[u8]) -> Result<(i64, &[u8]), WireError> {
    let request = decode::<CEncryptionRequest>(packet)?;
    if !request.should_authenticate || request.server_id != SERVER_NAME {
        return Err(WireError::Invalid("unexpected authentication options"));
    }
    Ok((request.salt, request.public_key))
}

/// Send a DER-encoded ephemeral key and a transcript signature.
pub fn encryption_response(client_key: &[u8], signature: [u8; 32]) -> Result<Vec<u8>, WireError> {
    encode(&SEncryptionResponse::KeyExchange {
        client_key: client_key.into(),
        signature,
    })
}

/// Decode a pinned key exchange response.
pub fn decode_encryption_response(packet: &[u8]) -> Result<(Box<[u8]>, [u8; 32]), WireError> {
    match decode::<SEncryptionResponse>(packet)? {
        SEncryptionResponse::KeyExchange {
            client_key,
            signature,
        } => Ok((client_key, signature)),
        _ => Err(WireError::Invalid("expected a session key exchange")),
    }
}

/// Compatibility fixture using the last RSA encryption packet layout.
/// This layout is never selected by a stock client on the pinned protocol.
pub fn rsa_request(public_key: &[u8], challenge: &[u8; 4]) -> Result<Vec<u8>, WireError> {
    let mut packet = Vec::new();
    CEncryptionRequest::new(0, "", public_key, challenge, true)
        .write_packet(&JavaMinecraftVersion::V_26_3, &mut packet)
        .map_err(WireError::codec)?;
    Ok(packet)
}

/// Ciphertexts from the explicit RSA compatibility exchange.
pub struct RsaResponse {
    /// Encrypted shared secret.
    pub secret: Box<[u8]>,
    /// Encrypted verification challenge.
    pub token: Box<[u8]>,
}

/// Read a legacy response only for an explicitly selected RSA exchange.
pub fn decode_rsa_response(mut packet: &[u8]) -> Result<RsaResponse, WireError> {
    if read_varint(&mut packet)? == serverbound::login::KEY
        && let SEncryptionResponse::Rsa {
            shared_secret,
            verify_token,
        } = SEncryptionResponse::read(&mut packet, &JavaMinecraftVersion::V_26_3)
            .map_err(WireError::codec)?
        && packet.is_empty()
    {
        return Ok(RsaResponse {
            secret: shared_secret,
            token: verify_token,
        });
    }
    Err(WireError::Invalid("invalid RSA response"))
}

/// Request the switch to an encrypted stream.
pub fn apply_encryption() -> Result<Vec<u8>, WireError> {
    encode(&CApplyOptions::new(FLAG_ENCRYPTION))
}

/// Last plaintext packet before encryption begins.
pub fn options_applied() -> Result<Vec<u8>, WireError> {
    encode(&SOptionsApplied)
}

/// Announce the threshold. Compression begins after login acknowledgement.
pub fn set_compression(threshold: i32) -> Result<Vec<u8>, WireError> {
    encode(&CSetCompression::new(VarInt(threshold)))
}

/// Request modern forwarding through the pinned Velocity login query.
pub fn forwarding_request(id: i32) -> Result<Vec<u8>, WireError> {
    encode(&CLoginPluginRequest::new(
        VarInt(id),
        "velocity:player_info",
        &[4],
    ))
}

/// Ask the client whether it already has the pinned vanilla core pack.
pub fn known_packs() -> Result<Vec<u8>, WireError> {
    encode(&CKnownPacks::new(&[KnownPack {
        namespace: "minecraft",
        id: "core",
        version: GAME_VERSION,
    }]))
}

/// End a configuration exchange and request the client's acknowledgement.
pub fn finish_configuration() -> Result<Vec<u8>, WireError> {
    encode(&CFinishConfig)
}

/// Extract the single outstanding Velocity query ID and the maximum requested
/// version. Original implementations omitted the version byte and only support v1.
pub fn forwarding_query(mut packet: &[u8]) -> Result<(i32, u8), WireError> {
    if read_varint(&mut packet)? != clientbound::login::CUSTOM_QUERY {
        return Err(WireError::Invalid("backend did not request forwarding"));
    }
    let id = read_varint(&mut packet)?;
    if packet
        .get_str_bounded_borrowed(64)
        .map_err(WireError::codec)?
        != "velocity:player_info"
    {
        return Err(WireError::Invalid("unknown login query"));
    }
    let version = match packet {
        [] => 1,
        [v] if *v > 0 => *v,
        _ => return Err(WireError::Invalid("invalid Velocity version request")),
    };
    Ok((id, version))
}

/// Reply to exactly the indicated login plugin query.
pub fn plugin_response(id: i32, data: Option<Vec<u8>>) -> Result<Vec<u8>, WireError> {
    encode(&SLoginPluginResponse {
        message_id: VarInt(id),
        data: data.map(Vec::into_boxed_slice),
    })
}

/// Validate the backend's profile and negotiated flags. Preserve its session
/// identifier and properties, changing only the client's compression bit.
pub fn adapt_login_success(
    packet: &mut [u8],
    expected_id: Uuid,
    expected_name: &str,
    backend_compression: bool,
    client_compression: bool,
) -> Result<(), WireError> {
    if decode_login(packet)?
        != (LoginPacket::Success {
            uuid: expected_id,
            compression: backend_compression,
        })
    {
        return Err(WireError::Invalid("backend login mismatch"));
    }
    let mut fields = &*packet;
    read_varint(&mut fields)?;
    fields = &fields[16..]; // UUID already checked by decode_login.
    if fields
        .get_str_bounded_borrowed(16)
        .map_err(WireError::codec)?
        != expected_name
    {
        return Err(WireError::Invalid("backend profile mismatch"));
    }
    let options = packet
        .last_mut()
        .ok_or(WireError::Invalid("missing options"))?;
    *options = if client_compression {
        FLAG_COMPRESSION
    } else {
        0
    };
    Ok(())
}

/// Inspect only the packet ID and phase transition during configuration.
pub fn config_finished(mut packet: &[u8], from_client: bool) -> Result<bool, WireError> {
    let id = read_varint(&mut packet)?;
    let (last, finish) = if from_client {
        (
            serverbound::config::ACCEPT_CODE_OF_CONDUCT,
            serverbound::config::FINISH_CONFIGURATION,
        )
    } else {
        (
            clientbound::config::COMMANDS,
            clientbound::config::FINISH_CONFIGURATION,
        )
    };
    if !(0..=last.0).contains(&id) || (id == finish && !packet.is_empty()) {
        return Err(WireError::Invalid("invalid configuration packet"));
    }
    Ok(id == finish)
}

/// Check the pinned play packet table without parsing gameplay or chunk payloads.
pub fn check_play(mut packet: &[u8], from_client: bool) -> Result<(), WireError> {
    let id = read_varint(&mut packet)?;
    let valid = if from_client {
        (0..=serverbound::play::CUSTOM_CLICK_ACTION.0).contains(&id)
            && id != serverbound::play::CONFIGURATION_ACKNOWLEDGED
    } else {
        (0..=clientbound::play::SHOW_DIALOG.0).contains(&id)
            && id != clientbound::play::START_CONFIGURATION
    };
    if !valid {
        return Err(WireError::Invalid("unexpected play packet"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use pumpkin_protocol::java::client::login::CLoginSuccess;

    use super::*;
    use crate::{serverbound as actions, write_varint};

    #[test]
    fn transfer_preserves_intent_and_validates_the_routing_host() -> Result<(), WireError> {
        let host = "play.example.invalid";
        let packet = actions::transfer_handshake(host, 25565, PROTOCOL_VERSION)?;
        assert_eq!(handshake(&packet)?, Intent::Transfer(PROTOCOL_VERSION));
        assert_eq!(
            handshake_with_host(&packet)?,
            (Intent::Transfer(PROTOCOL_VERSION), host.to_owned())
        );
        let invalid =
            actions::transfer_handshake("play\n.example.invalid", 25565, PROTOCOL_VERSION)?;
        assert!(handshake_with_host(&invalid).is_err());
        Ok(())
    }

    #[test]
    fn rsa_layout_stays_separate_from_pinned_key_exchange() -> Result<(), WireError> {
        let version = JavaMinecraftVersion::V_26_3;
        let token: [u8; 4] = rand::random();
        let packet = rsa_request(&[7; 294], &token)?;
        assert!(decode_encryption_request(&packet).is_err());
        let mut fields = packet.as_slice();
        assert_eq!(read_varint(&mut fields)?, clientbound::login::KEY);
        let request = CEncryptionRequest::read(&mut fields, &version).map_err(WireError::codec)?;
        assert!(fields.is_empty() && request.should_authenticate && request.server_id.is_empty());
        assert_eq!(request.verify_token, token);
        assert_eq!(request.public_key, &[7; 294]);
        let mut reply = Vec::new();
        SEncryptionResponse::Rsa {
            shared_secret: vec![5; 256].into_boxed_slice(),
            verify_token: vec![6; 256].into_boxed_slice(),
        }
        .write_packet(&version, &mut reply)
        .map_err(WireError::codec)?;
        assert!(decode_encryption_response(&reply).is_err());
        let response = decode_rsa_response(&reply)?;
        assert_eq!(response.secret.as_ref(), &[5; 256]);
        assert_eq!(response.token.as_ref(), &[6; 256]);
        reply.push(0);
        assert!(decode_rsa_response(&reply).is_err());
        Ok(())
    }

    #[test]
    fn only_a_velocity_query_can_authorize_forwarding() -> Result<(), WireError> {
        let channel = "velocity:player_info";
        for id in [-1, 0, i32::MAX] {
            for (data, version) in [(&[][..], 1), (&[4], 4)] {
                let query = encode(&CLoginPluginRequest::new(VarInt(id), channel, data))?;
                assert_eq!(forwarding_query(&query)?, (id, version));
            }
        }
        for (name, data) in [
            (channel, &[0][..]),
            (channel, &[4, 1]),
            ("other:query", &[4]),
        ] {
            let query = encode(&CLoginPluginRequest::new(VarInt(7), name, data))?;
            assert!(forwarding_query(&query).is_err());
        }
        assert!(forwarding_query(&apply_encryption()?).is_err());
        Ok(())
    }

    #[test]
    fn only_compression_changes_on_validated_success() -> Result<(), WireError> {
        let id = Uuid::from_u128(42);
        let mut packet = encode(&CLoginSuccess::new(
            &id,
            "Bot",
            &[],
            false,
            Uuid::nil(),
            FLAG_COMPRESSION,
        ))?;
        let original = packet.clone();
        assert!(adapt_login_success(&mut packet, Uuid::nil(), "Bot", true, false).is_err());
        assert!(adapt_login_success(&mut packet, id, "Other", true, false).is_err());
        assert!(adapt_login_success(&mut packet, id, "Bot", false, false).is_err());
        assert_eq!(packet, original);
        adapt_login_success(&mut packet, id, "Bot", true, false)?;
        assert_eq!(
            decode_login(&packet)?,
            LoginPacket::Success {
                uuid: id,
                compression: false
            }
        );
        adapt_login_success(&mut packet, id, "Bot", false, true)?;
        assert_eq!(packet, original);
        Ok(())
    }

    #[test]
    fn rejects_packets_outside_the_pinned_state() -> Result<(), WireError> {
        assert!(login_name(&actions::login_acknowledged()?).is_err());
        assert!(decode_encryption_response(&options_applied()?).is_err());
        assert!(config_finished(&[3, 0], true).is_err());
        assert!(config_finished(&actions::keep_alive(3)?, true).is_err());
        assert!(config_finished(&actions::finish_configuration()?, true)?);
        assert!(check_play(&[0x80], false).is_err());
        for (id, side) in [
            (clientbound::play::START_CONFIGURATION.0, false),
            (serverbound::play::CONFIGURATION_ACKNOWLEDGED.0, true),
            (i32::MAX, false),
        ] {
            let mut packet = Vec::new();
            write_varint(&mut packet, id)?;
            assert!(check_play(&packet, side).is_err());
        }
        Ok(())
    }
}
