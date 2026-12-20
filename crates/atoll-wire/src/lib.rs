//! Minecraft Java Edition protocol helpers for Atoll clients and proxies.
//!
//! Packets here include the VarInt packet ID and payload. [`write_frame`] and
//! [`read_frame`] add or remove the length prefix and optional compression.
//! [`ping`] performs a complete server list ping over TCP.

use std::{fmt::Display, io};

use pumpkin_protocol::VarInt;

mod frame;
mod status;

pub use frame::{read_frame, write_frame};
pub use status::{Status, decode_status_response, ping, status_handshake, status_request};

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
