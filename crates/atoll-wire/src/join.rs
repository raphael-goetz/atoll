use std::{borrow::Cow, io::Cursor};

use pumpkin_data::packet::{
    PacketId,
    clientbound::{config, login},
};
use pumpkin_nbt::{
    Error as NbtError,
    deserializer::{NbtDataSource, NbtReadHelperJava},
    tag::NbtTag,
};
use pumpkin_protocol::{
    Property,
    java::client::login::{CLoginDisconnect, CSetCompression, FLAG_COMPRESSION},
    ser::{NetworkReadExt, NetworkReadSliceExt},
};
use pumpkin_util::text::TextComponent;
use uuid::Uuid;

use crate::{WireError, decode, packs, play::component, read_varint};

/// Server responses during offline login.
#[derive(Debug, PartialEq, Eq)]
pub enum LoginPacket {
    /// Pending compression threshold. It takes effect after login acknowledgement.
    SetCompression(usize),
    /// The server assigned a profile and selected the transport options.
    Success {
        /// Authoritative profile ID, also used in player spawn packets.
        uuid: Uuid,
        /// Whether the pending compression threshold must be applied.
        compression: bool,
    },
    /// The server requires an encrypted connection.
    EncryptionRequest,
    /// The server refused the connection.
    Disconnect(String),
}

/// Read an ID-prefixed login response on the pinned protocol.
pub fn decode_login(packet: &[u8]) -> Result<LoginPacket, WireError> {
    let mut input = packet;
    let id = read_varint(&mut input)?;
    if id == login::LOGIN_DISCONNECT {
        let reason = decode::<CLoginDisconnect>(packet)?.json_reason;
        let text = serde_json::from_str::<TextComponent>(&reason)
            .map(TextComponent::get_text)
            .unwrap_or(reason);
        return Ok(LoginPacket::Disconnect(text));
    }
    if id == login::KEY {
        return Ok(LoginPacket::EncryptionRequest);
    }
    if id == login::SETUP_COMPRESSION {
        let threshold = decode::<CSetCompression>(packet)?.threshold.0;
        return Ok(LoginPacket::SetCompression(
            usize::try_from(threshold).map_err(|_| WireError::Invalid("negative threshold"))?,
        ));
    }
    if id != login::LOGIN_FINISHED {
        return Err(WireError::Invalid("unsupported login packet"));
    }

    // CLoginSuccess has a writer only. Walk the variable-length profile to
    // reach the session ID and options added in Java 26.2 and 26.4.
    let uuid = input.get_uuid().map_err(WireError::codec)?;
    input
        .get_str_bounded_borrowed(16)
        .map_err(WireError::codec)?;
    for _ in 0..count(&mut input)? {
        Property::read(&mut input).map_err(WireError::codec)?;
    }
    let _session = input.get_uuid().map_err(WireError::codec)?;
    let options = input.get_u8().map_err(WireError::codec)?;
    if options & !FLAG_COMPRESSION != 0 || !input.is_empty() {
        return Err(WireError::Invalid("unsupported login options"));
    }
    Ok(LoginPacket::Success {
        uuid,
        compression: options & FLAG_COMPRESSION != 0,
    })
}

fn count(input: &mut &[u8]) -> Result<usize, WireError> {
    usize::try_from(read_varint(input)?).map_err(|_| WireError::Invalid("negative list length"))
}

// Pumpkin lets an unexpected EOF stand in for a compound's end tag. A framed
// registry must include every end tag, even when the last child ends in zero.
struct RegistryNbt<'a>(Cursor<&'a [u8]>);

impl<'a> NbtDataSource<'a> for RegistryNbt<'a> {
    fn read_u8(&mut self) -> Result<u8, NbtError> {
        self.0
            .read_u8()
            .map_err(|_| NbtError::Incomplete(std::io::Error::other("missing registry NBT byte")))
    }

    fn read_bytes(&mut self, buf: &mut [u8]) -> Result<(), NbtError> {
        self.0.read_bytes(buf)
    }

    fn seek_relative(&mut self, offset: i64) -> Result<(), NbtError> {
        NbtDataSource::seek_relative(&mut self.0, offset)
    }

    fn read_string(&mut self, len: usize) -> Result<Cow<'a, str>, NbtError> {
        self.0.read_string(len)
    }

    fn read_byte_array(&mut self, len: usize) -> Result<Cow<'a, [i8]>, NbtError> {
        self.0.read_byte_array(len)
    }
}

/// Configuration packets needed to enter play on an offline Java server.
#[derive(Debug, PartialEq, Eq)]
pub enum ConfigPacket {
    /// Reply with the client's cached packs.
    KnownPacks,
    /// Apply a server-provided resource pack and report progress by UUID.
    PackPush(packs::Push),
    /// Remove one resource pack, or clear the stack when the UUID is absent.
    PackPop(Option<Uuid>),
    /// One complete dynamic registry, consumed without retaining its NBT.
    RegistryData,
    /// Echo this value in a configuration keep-alive.
    KeepAlive(i64),
    /// Respond with a configuration pong.
    Ping(i32),
    /// Acknowledge and switch to the play packet table.
    Finish,
    /// The server ended configuration with a reason.
    Disconnect(String),
    /// A framed packet that requires no action from the headless client.
    Other,
}

/// Decode configuration control packets and consume the dynamic registries.
///
/// Registry entries have optional unnamed NBT. Read one entry at a time so
/// that a headless client never needs to hold an entire decoded registry.
pub fn decode_config(mut input: &[u8]) -> Result<ConfigPacket, WireError> {
    let packet = match PacketId(read_varint(&mut input)?) {
        config::SELECT_KNOWN_PACKS => {
            let packs = count(&mut input)?;
            if packs > 64 {
                return Err(WireError::Invalid("too many known packs"));
            }
            for _ in 0..packs {
                let _namespace = input.get_str_borrowed().map_err(WireError::codec)?;
                let _id = input.get_str_borrowed().map_err(WireError::codec)?;
                let _version = input.get_str_borrowed().map_err(WireError::codec)?;
            }
            ConfigPacket::KnownPacks
        }
        config::RESOURCE_PACK_PUSH => ConfigPacket::PackPush(packs::read_push(&mut input)?),
        config::RESOURCE_PACK_POP => ConfigPacket::PackPop(packs::read_pop(&mut input)?),
        config::REGISTRY_DATA => {
            let _registry = input.get_str_borrowed().map_err(WireError::codec)?;
            for _ in 0..count(&mut input)? {
                let _entry = input.get_str_borrowed().map_err(WireError::codec)?;
                if input.get_bool().map_err(WireError::codec)? {
                    let mut source = RegistryNbt(Cursor::new(input));
                    let tag = NbtTag::deserialize(&mut NbtReadHelperJava::new(&mut source))
                        .map_err(WireError::codec)?;
                    if matches!(tag, NbtTag::End) {
                        return Err(WireError::Invalid("missing registry data"));
                    }
                    input = &input[source.0.position() as usize..];
                }
            }
            ConfigPacket::RegistryData
        }
        config::KEEP_ALIVE => {
            ConfigPacket::KeepAlive(input.get_i64_be().map_err(WireError::codec)?)
        }
        config::PING => ConfigPacket::Ping(input.get_i32_be().map_err(WireError::codec)?),
        config::FINISH_CONFIGURATION => ConfigPacket::Finish,
        config::DISCONNECT => ConfigPacket::Disconnect(component(&mut input)?),
        _ => return Ok(ConfigPacket::Other),
    };
    if !input.is_empty() {
        return Err(WireError::Invalid("trailing configuration data"));
    }
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use pumpkin_protocol::{
        VarInt,
        java::client::{
            config::{CConfigDisconnect, CConfigPing, CFinishConfig},
            login::CLoginSuccess,
        },
        ser::NetworkWriteExt,
    };

    use super::*;
    use crate::{encode, write_varint};

    #[test]
    fn login_reads_profile_and_deferred_compression() -> Result<(), WireError> {
        let packet = encode(&CSetCompression::new(VarInt(256)))?;
        assert_eq!(decode_login(&packet)?, LoginPacket::SetCompression(256));
        let id = Uuid::from_u128(42);
        let property = Property {
            name: "test".into(),
            value: "value".into(),
            signature: None,
        };
        let mut packet = encode(&CLoginSuccess::new(
            &id,
            "Bot",
            &[property],
            false,
            Uuid::nil(),
            FLAG_COMPRESSION,
        ))?;
        assert_eq!(
            decode_login(&packet)?,
            LoginPacket::Success {
                uuid: id,
                compression: true
            }
        );
        packet.pop();
        assert!(decode_login(&packet).is_err());
        Ok(())
    }

    #[test]
    fn registry_requires_complete_entries_with_optional_data() -> Result<(), WireError> {
        let mut packet = Vec::new();
        write_varint(&mut packet, config::REGISTRY_DATA.0)?;
        packet
            .write_string("test:registry")
            .map_err(WireError::codec)?;
        write_varint(&mut packet, 2)?;
        packet
            .write_string("test:first")
            .map_err(WireError::codec)?;
        packet.extend([1, 10, 0]); // present, empty compound
        packet
            .write_string("test:second")
            .map_err(WireError::codec)?;
        packet.push(0); // absent
        assert_eq!(decode_config(&packet)?, ConfigPacket::RegistryData);
        packet.pop();
        assert!(decode_config(&packet).is_err());
        packet.push(1);
        assert!(decode_config(&packet).is_err());
        packet.extend([10, 10, 0, 0, 0]); // only the nested compound has ended
        assert!(decode_config(&packet).is_err());
        packet.push(0);
        assert_eq!(decode_config(&packet)?, ConfigPacket::RegistryData);
        Ok(())
    }

    #[test]
    fn configuration_control_and_disconnect() -> Result<(), WireError> {
        assert_eq!(
            decode_config(&encode(&CConfigPing::new(7))?)?,
            ConfigPacket::Ping(7)
        );
        assert_eq!(
            decode_config(&encode(&CFinishConfig)?)?,
            ConfigPacket::Finish
        );
        assert_eq!(
            decode_config(&encode(&CConfigDisconnect::new("closed"))?)?,
            ConfigPacket::Disconnect("closed".into())
        );
        Ok(())
    }
}
