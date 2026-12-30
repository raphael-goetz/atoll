//! Native chat for a server without Mojang Managed Chat. No client-supplied
//! author, XUID, platform, filter result or translation enters dispatch.

use std::{borrow::Cow, io};

use pumpkin_protocol::{
    bedrock::server::{SText, TextPacketType},
    packet::Packet,
    serial::PacketReadSlice,
};

use super::{encode, invalid, split};

/// Extract only literal, ordinary player text. Other packet IDs are unrelated.
/// Refuse client attempts to send system messages or whispers directly.
pub fn incoming_chat(packet: &[u8]) -> io::Result<Option<&str>> {
    let (SText::PACKET_ID, mut body) = split(packet)? else {
        return Ok(None);
    };
    // Validate the union tag before decoding any variable-size branch.
    if !body.starts_with(&[0, 1, TextPacketType::Chat as u8]) {
        return Err(invalid());
    }
    let text = SText::read_slice(&mut body)?;
    let Cow::Borrowed(message) = text.message else {
        return Err(invalid());
    };
    if !body.is_empty() || crate::chat::validate(message).is_err() {
        return Err(invalid());
    }
    Ok(Some(message))
}

/// A filtered player message retains player-chat presentation and the verified
/// Xbox sender, when known. Use the approved display in both text fields.
pub fn player_chat(name: &str, body: &str, xuid: Option<u64>) -> io::Result<Vec<u8>> {
    encode(&SText::chat_with_xuid(
        body.into(),
        name.into(),
        xuid.map(|id| id.to_string()).unwrap_or_default(),
        Some(body.into()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_literal_body_can_enter_chat() -> io::Result<()> {
        let packet = player_chat("Claimed", "hello", Some(42))?;
        assert_eq!(incoming_chat(&packet)?, Some("hello"));
        assert!(incoming_chat(&super::super::message("spoof")?).is_err());
        for body in ["two\nlines".to_owned(), "§aFake".into(), "🌊".repeat(129)] {
            assert!(incoming_chat(&player_chat("Sender", &body, None)?).is_err());
        }
        let mut extra = packet.clone();
        extra.push(0);
        assert!(incoming_chat(&extra).is_err());
        let mut invalid_category = packet;
        invalid_category[2] = 0;
        assert!(incoming_chat(&invalid_category).is_err());
        Ok(())
    }
}

