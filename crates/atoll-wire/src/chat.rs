//! Proxy-owned chat. The proxy terminates secure chat: it reads a client's
//! public chat packet, never forwards its signature and delivers the approved
//! text as unsigned chat that no recipient can attribute to a signing key.

use pumpkin_data::world::RAW;
use pumpkin_protocol::{
    codec::var_int::VarInt,
    java::{client::play::CDisguisedChatMessage, server::play::SChatMessage},
};
use pumpkin_util::text::TextComponent;

use crate::{WireError, decode, encode};

/// The fields of a public chat packet that the proxy keeps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Incoming<'a> {
    /// Validated body, at most 256 UTF-16 code units, no control characters.
    pub body: &'a str,
    /// Client timestamp in milliseconds.
    pub timestamp: i64,
    /// Whether the client attached a signature. It is dropped, never forwarded.
    pub signed: bool,
    /// Last-seen acknowledgement offset owed to the current backend.
    pub offset: i32,
}

/// Decode and validate public chat like the pinned engine's chat handler.
pub fn incoming(packet: &[u8]) -> Result<Incoming<'_>, WireError> {
    let chat = decode::<SChatMessage>(packet)?;
    if chat.message.encode_utf16().nth(256).is_some()
        || chat
            .message
            .chars()
            .any(|c| c == '§' || c < ' ' || c == '\u{7f}')
    {
        return Err(WireError::Invalid("invalid chat message"));
    }
    if chat.message_count.0 < 0 {
        return Err(WireError::Invalid("negative chat acknowledgement"));
    }
    Ok(Incoming {
        body: chat.message,
        timestamp: chat.timestamp,
        signed: chat.signature.is_some(),
        offset: chat.message_count.0,
    })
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
    use crate::{PlayPacket, decode_play, serverbound};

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
