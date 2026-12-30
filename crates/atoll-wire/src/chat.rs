//! Proxy-owned chat. The proxy terminates secure chat: it reads a client's
//! chat and command packets, discards their signatures and delivers the approved
//! text as unsigned chat that no recipient can attribute to a signing key.

use pumpkin_data::{
    packet::{PacketId, serverbound as sb},
    world::RAW,
};
use pumpkin_protocol::{
    codec::var_int::VarInt,
    java::{
        client::play::CDisguisedChatMessage,
        server::play::{SChatCommandSigned, SChatMessage},
    },
};
use pumpkin_util::text::TextComponent;

use crate::{WireError, decode, encode, read_varint};

/// The fields the proxy keeps from chat and signed commands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Incoming<'a> {
    /// Validated body or command, at most 256 UTF-16 code units, no controls.
    /// Slash-prefixed chat keeps the leading slash here.
    pub body: &'a str,
    /// Client timestamp in milliseconds.
    pub timestamp: i64,
    /// Whether the client attached a signature. It is dropped, never forwarded.
    pub signed: bool,
    /// Last-seen acknowledgement offset owed to the current backend.
    pub offset: i32,
}

/// Decode either packet that carries a last-seen update with its text.
/// Apply the pinned engine's chat length and character checks to both.
pub fn incoming(packet: &[u8]) -> Result<Incoming<'_>, WireError> {
    let mut fields = packet;
    let chat = match PacketId(read_varint(&mut fields)?) {
        sb::play::CHAT => {
            let message = decode::<SChatMessage>(packet)?;
            Incoming {
                body: message.message,
                timestamp: message.timestamp,
                signed: message.signature.is_some(),
                offset: message.message_count.0,
            }
        }
        sb::play::CHAT_COMMAND_SIGNED => {
            let command = decode::<SChatCommandSigned>(packet)?;
            Incoming {
                body: command.command,
                timestamp: command.timestamp,
                signed: !command.argument_signatures.is_empty(),
                offset: command.message_count.0,
            }
        }
        _ => return Err(WireError::Invalid("expected chat or signed command")),
    };
    validate(chat.body)?;
    if chat.offset < 0 {
        return Err(WireError::Invalid("negative chat acknowledgement"));
    }
    Ok(chat)
}

/// Both editions use the same text limits before entering the chat policy.
pub(crate) fn validate(body: &str) -> Result<(), WireError> {
    if body.encode_utf16().nth(256).is_some()
        || body
            .chars()
            .any(|c| c == '§' || c < ' ' || c == '\u{7f}')
    {
        return Err(WireError::Invalid("invalid chat message"));
    }
    Ok(())
}

/// Unsigned chat rendered with the engine's raw chat type, which shows only
/// the supplied text. Every Atoll backend sends the same chat type registry.
pub fn deliver(text: &str) -> Result<Vec<u8>, WireError> {
    let body = TextComponent::text(text.to_owned());
    let sender = TextComponent::text(String::new());
    encode(&CDisguisedChatMessage::new(
        &body,
        VarInt(i32::from(RAW) + 1),
        &sender,
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PlayPacket, decode_play, serverbound,
        switch::{ClientPacket, ClientState},
    };
    use pumpkin_protocol::java::server::play::{ArgumentSignature, SChatAck};

    #[test]
    fn signed_and_slash_commands_keep_offsets_and_drop_signatures() -> Result<(), WireError> {
        let mut state = ClientState::default();
        let signed = SChatCommandSigned {
            command: "/wand",
            timestamp: 5,
            salt: 3,
            argument_signatures: vec![ArgumentSignature {
                name: "message",
                signature: &[7; 256],
            }],
            message_count: VarInt(2),
            acknowledged: &[1, 0, 0],
            checksum: 27,
        };
        let slash = SChatMessage {
            message: "//wand",
            timestamp: 5,
            salt: 3,
            signature: Some(&[7; 256]),
            message_count: VarInt(3),
            acknowledged: &[1, 0, 0],
            checksum: 27,
        };
        for (packet, offset) in [(encode(&signed)?, 2), (encode(&slash)?, 3)] {
            let input = incoming(&packet)?;
            assert!(input.signed);
            assert_eq!(input.offset, offset);
            let ack = serverbound::chat_ack(input.offset)?;
            assert_eq!(decode::<SChatAck>(&ack)?.offset.0, offset);
            let ClientPacket::ChatCommand(command) = state.observe(&packet, true)? else {
                return Err(WireError::Invalid("expected signed command"));
            };
            let plain = serverbound::command_verbatim(command)?;
            assert_eq!(state.observe(&plain, true)?, ClientPacket::Command("/wand"));
            assert!(incoming(&plain).is_err());
        }
        let public = encode(&SChatMessage {
            message: "ordinary chat",
            ..slash
        })?;
        assert_eq!(state.observe(&public, true)?, ClientPacket::Chat);
        assert_eq!(
            incoming(&public)?,
            Incoming {
                body: "ordinary chat",
                timestamp: 5,
                signed: true,
                offset: 3,
            }
        );
        let bad = encode(&SChatCommandSigned {
            message_count: VarInt(-1),
            ..signed
        })?;
        assert!(incoming(&bad).is_err());
        let mut truncated = public;
        truncated.pop();
        assert!(incoming(&truncated).is_err());
        Ok(())
    }

    #[test]
    fn reads_offline_chat_and_delivers_unsigned_text() -> Result<(), WireError> {
        let packet = serverbound::chat("hello network")?;
        let chat = incoming(&packet)?;
        assert_eq!(chat.body, "hello network");
        assert!(!chat.signed);
        assert_eq!(
            decode_play(&deliver("[Global] <Name> hello")?)?,
            PlayPacket::Chat {
                sender: None,
                text: "[Global] <Name> hello".into()
            }
        );
        Ok(())
    }
}
