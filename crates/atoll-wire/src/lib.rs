//! Minecraft Java Edition protocol helpers for Atoll clients and proxies.
//!
//! Packets here include the VarInt packet ID and payload. [`write_frame`] and
//! [`read_frame`] add or remove the length prefix and optional compression.
//! [`ping`] performs a complete server list ping over TCP.
//! Use [`serverbound`] for client actions and [`decode_login`], [`decode_config`]
//! and [`decode_play`] to read packets in the corresponding connection state.

use std::{fmt::Display, io};

use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::{ClientPacket, ServerPacket, VarInt};

pub mod bedrock;
pub mod blocks;
pub mod chat;
pub mod commands;
pub mod edge;
pub mod effects;
pub mod exchange;
pub mod figures;
mod frame;
pub mod hud;
pub mod items;
mod join;
pub mod limbo;
pub mod menus;
pub mod migration;
pub mod pack_gate;
pub mod packs;
mod play;
pub mod player;
pub mod serverbound;
pub mod sounds;
pub mod stats;
mod status;
pub mod switch;

pub use frame::{ChunkCache, FrameReader, FrameWriter, RelayFrame, read_frame, write_frame};
pub use join::{ConfigPacket, LoginPacket, decode_config, decode_login};
pub use play::{DisplayData, PlayPacket, PositionSync, decode_play, is_position_sync};
pub use status::{
    Status, decode_status_response, ping, status_handshake, status_handshake_with_protocol,
    status_request,
};

/// Protocol advertised by the pinned Pumpkin release.
pub const PROTOCOL_VERSION: i32 = pumpkin_data::game_version::PROTOCOL_VERSION;

/// Java Edition release name from the same generated version record.
pub const GAME_VERSION: &str = pumpkin_data::game_version::NAME;

/// Failures during Java packet encoding, transport or decoding.
#[derive(Debug, thiserror::Error)]
pub enum WireError {
    /// The transport failed or closed prematurely.
    #[error("Java connection failed: {0}")]
    Io(#[from] io::Error),
    /// A packet could not be encoded or decoded by the pinned codec.
    #[error("Java packet codec failed: {0}")]
    Codec(String),
    /// The frame length, compression or packet sequence was invalid.
    #[error("invalid Java packet: {0}")]
    Invalid(&'static str),
    /// The status JSON was malformed or lacked required server details.
    #[error("invalid server status: {0}")]
    Status(#[from] serde_json::Error),
}

impl WireError {
    fn codec(error: impl Display) -> Self {
        Self::Codec(error.to_string())
    }
}

fn encode(packet: &impl ClientPacket) -> Result<Vec<u8>, WireError> {
    let mut bytes = Vec::new();
    packet
        .write_packet(&CURRENT_MC_VERSION, &mut bytes)
        .map_err(WireError::codec)?;
    Ok(bytes)
}

fn decode<'a, P: ServerPacket<'a>>(mut packet: &'a [u8]) -> Result<P, WireError> {
    if read_varint(&mut packet)? != P::to_id(CURRENT_MC_VERSION) {
        return Err(WireError::Invalid("unexpected packet ID"));
    }
    let result = P::read(&mut packet, &CURRENT_MC_VERSION).map_err(WireError::codec)?;
    if !packet.is_empty() {
        return Err(WireError::Invalid("trailing packet data"));
    }
    Ok(result)
}

/// Write one signed Java VarInt to a byte sink.
pub fn write_varint(output: &mut impl io::Write, value: i32) -> Result<(), WireError> {
    VarInt(value).encode(output).map_err(WireError::codec)
}

/// Consume one signed Java VarInt, leaving the remaining packet bytes unread.
pub fn read_varint(input: &mut &[u8]) -> Result<i32, WireError> {
    Ok(VarInt::decode(input).map_err(WireError::codec)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_varints_round_trip() -> Result<(), WireError> {
        let values = [0, 1, 127, 128, 255, 16_384, i32::MAX, -1, i32::MIN];
        let mut bytes = vec![];
        for value in values {
            write_varint(&mut bytes, value)?;
        }
        let mut input = bytes.as_slice();
        for value in values {
            assert_eq!(read_varint(&mut input)?, value);
        }
        assert!(input.is_empty());
        Ok(())
    }

    #[test]
    fn rejects_truncated_and_overflowing_varints() {
        for mut bytes in [&[0x80][..], &[0x80; 5], &[0xff, 0xff, 0xff, 0xff, 0x10]] {
            assert!(read_varint(&mut bytes).is_err());
        }
    }
}
