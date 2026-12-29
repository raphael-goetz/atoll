//! Clientbound packets for an isolated spectator in the proxy's waiting room.
//! All clients share the same vanilla registry snapshot. No level is opened.

use std::sync::LazyLock;

use pumpkin_data::{
    dimension::Dimension,
    packet::serverbound,
    registry::Registry,
    tag::{RegistryKey, get_registry_key_tags},
};
use pumpkin_protocol::{
    Property, VarInt,
    codec::bit_set::BitSet,
    java::{
        client::{
            config::{
                CConfigDisconnect, CConfigPing, CFeatureFlags, CFinishConfig, CRegistryData,
                CUpdateTags,
            },
            login::{CLoginSuccess, FLAG_COMPRESSION},
            play::{
                CCenterChunk, CChunkBatchEnd, CChunkBatchStart, CChunkData, CGameEvent, CKeepAlive,
                CLogin, CPlayDisconnect, CPlayerAbilities, CPlayerPosition, CSystemChatMessage,
                ChunkHeightmaps, GameEvent, LightData, PlayerSpawnData,
            },
        },
        server::config::SConfigPong,
    },
};
use pumpkin_util::{
    GameMode,
    math::vector3::Vector3,
    text::{TextComponent, click::ClickEvent},
};
use uuid::Uuid;

use crate::{CURRENT_MC_VERSION, WireError, decode, encode, read_varint};

/// Complete login at the edge using the verified profile and a fresh session ID.
/// Compression takes effect after the client's login acknowledgement.
pub fn login_success(
    uuid: Uuid,
    name: &str,
    compression: bool,
    properties: &[(&str, &str, Option<&str>)],
) -> Result<Vec<u8>, WireError> {
    let properties: Vec<_> = properties
        .iter()
        .map(|&(name, value, signature)| Property {
            name: name.into(),
            value: value.into(),
            signature: signature.map(Into::into),
        })
        .collect();
    encode(&CLoginSuccess::new(
        &uuid,
        name,
        &properties,
        false,
        uuid::Builder::from_random_bytes(rand::random()).into_uuid(),
        if compression { FLAG_COMPRESSION } else { 0 },
    ))
}

/// Complete configuration, ending in Finish Configuration. Send one packet at a
/// time. Every registry entry carries its data, so no known-pack reply is needed.
pub fn configuration() -> Result<&'static [Vec<u8>], WireError> {
    static PACKETS: LazyLock<Result<Vec<Vec<u8>>, WireError>> = LazyLock::new(|| {
        let mut packets = vec![encode(&CFeatureFlags::new(&["minecraft:vanilla"]))?];
        for registry in Registry::get_synced(CURRENT_MC_VERSION) {
            packets.push(encode(&CRegistryData::new(
                &registry.registry_id,
                &registry.registry_entries,
            ))?);
        }
        let tags: Vec<_> = RegistryKey::NETWORK_KEYS
            .iter()
            .copied()
            .filter(|&key| {
                get_registry_key_tags(CURRENT_MC_VERSION, key).is_some_and(|map| !map.is_empty())
            })
            .collect();
        packets.push(encode(&CUpdateTags::new(&tags))?);
        packets.push(encode(&CFinishConfig)?);
        Ok(packets)
    });
    PACKETS.as_deref().map_err(WireError::codec)
}

/// Enter play with flight enabled, a single empty chunk and an absolute teleport.
/// Each spectator is alone, so the entity and teleport IDs are world-local.
pub fn join(online_mode: bool) -> Result<Vec<Vec<u8>>, WireError> {
    let dimensions = [Dimension::OVERWORLD.minecraft_name.to_owned()];
    let login = CLogin::new(
        1,
        false,
        &dimensions,
        VarInt(1),
        VarInt(2),
        VarInt(2),
        true,
        false,
        true,
        PlayerSpawnData::new(
            Dimension::OVERWORLD,
            0,
            GameMode::Spectator as u8,
            -1,
            false,
            true,
            None,
            VarInt(0),
            VarInt(63),
        ),
        online_mode,
        true,
    );
    Ok(vec![
        encode(&login)?,
        encode(&CPlayerAbilities::new(0x07, 0.05, 0.1))?,
        encode(&CCenterChunk {
            chunk_x: VarInt(0),
            chunk_z: VarInt(0),
        })?,
        encode(&CChunkBatchStart)?,
        empty_chunk()?,
        encode(&CChunkBatchEnd::new(1))?,
        encode(&CPlayerPosition::new(
            VarInt(1),
            Vector3::new(0.5, 64.0, 0.5),
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            0.0,
            Vec::new(),
        ))?,
        encode(&CGameEvent::new(GameEvent::StartWaitingChunks, 0.0))?,
    ])
}

fn empty_chunk() -> Result<Vec<u8>, WireError> {
    let count = Dimension::OVERWORLD.height as usize / 16;
    // Protocol 779 uses two zero i16 counts (non-air and liquid), then two
    // single-value palettes (zero bits, ID zero) for air and the first biome.
    // Neither single-value palette has packed longs or a length prefix.
    let sections = vec![0; 8 * count];
    // The light masks include one extra section above and below the chunk.
    let dark = BitSet::from_u64((1 << (count + 2)) - 1);
    encode(&CChunkData::new(
        0,
        0,
        ChunkHeightmaps::default(),
        &sections,
        Vec::new(),
        LightData {
            empty_sky_light_mask: dark.clone(),
            empty_block_light_mask: dark,
            ..LightData::default()
        },
    ))
}

/// Send a play keep-alive with a token selected by the proxy.
pub fn keep_alive(id: i64) -> Result<Vec<u8>, WireError> {
    encode(&CKeepAlive::new(id))
}

/// Display a literal system notice in the normal chat box during play.
/// This neither sends an action bar overlay nor participates in signed chat.
pub fn status(text: &str) -> Result<Vec<u8>, WireError> {
    encode(&CSystemChatMessage::new(
        &TextComponent::text(text.to_owned()),
        false,
    ))
}

/// Display a literal notice that ends in a clickable `action`. A click puts
/// `command` into the player's chat field and sends nothing.
pub fn suggestion(text: &str, action: &str, command: &str) -> Result<Vec<u8>, WireError> {
    let action = TextComponent::text(action.to_owned())
        .underlined()
        .click_event(ClickEvent::SuggestCommand {
            command: command.to_owned().into(),
        });
    encode(&CSystemChatMessage::new(
        &TextComponent::text(text.to_owned()).add_child(action),
        false,
    ))
}

/// A piece of a [`line()`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Piece {
    /// Plain text.
    Text(String),
    /// Text that runs a command for the player who clicks it.
    Run {
        /// What the player reads.
        label: String,
        /// The command with its slash.
        command: String,
    },
}

/// Display a literal notice with commands to click in it.
pub fn line(pieces: &[Piece]) -> Result<Vec<u8>, WireError> {
    let mut text = TextComponent::text(String::new());
    for piece in pieces {
        text = text.add_child(match piece {
            Piece::Text(plain) => TextComponent::text(plain.clone()),
            Piece::Run { label, command } => TextComponent::text(label.clone())
                .underlined()
                .click_event(ClickEvent::RunCommand {
                    command: command.clone().into(),
                }),
        });
    }
    encode(&CSystemChatMessage::new(&text, false))
}

/// Disconnect a player in play with a plain reason.
pub fn disconnect(reason: &str) -> Result<Vec<u8>, WireError> {
    encode(&CPlayDisconnect::new(&TextComponent::text(
        reason.to_owned(),
    )))
}

/// Disconnect a player in configuration with a plain reason.
pub fn config_disconnect(reason: &str) -> Result<Vec<u8>, WireError> {
    encode(&CConfigDisconnect::new(reason))
}

/// Insert a barrier when recovering from a failed configuration.
pub fn config_ping(id: i32) -> Result<Vec<u8>, WireError> {
    encode(&CConfigPing::new(id))
}

/// Return the nonce from a configuration pong, or None for other packet IDs.
pub fn config_pong(packet: &[u8]) -> Result<Option<i32>, WireError> {
    let mut input = packet;
    if read_varint(&mut input)? == serverbound::config::PONG {
        return Ok(Some(decode::<SConfigPong>(packet)?.id));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use pumpkin_data::packet::clientbound::play;

    use super::*;
    use crate::{
        ConfigPacket, LoginPacket, PlayPacket, decode_config, decode_login, decode_play,
        serverbound as actions,
    };

    #[test]
    fn bootstrap_shares_complete_registries_and_finishes_once() -> Result<(), WireError> {
        let uuid = Uuid::from_u128(42);
        let properties = [("textures", "value", Some("signed"))];
        for compression in [false, true] {
            let success = login_success(uuid, "Visitor", compression, &properties)?;
            assert_eq!(
                decode_login(&success)?,
                LoginPacket::Success { uuid, compression }
            );
        }
        let packets = configuration()?;
        assert!(std::ptr::eq(packets, configuration()?));
        assert!(packets.iter().map(Vec::capacity).sum::<usize>() < 1 << 20);
        let (finish, body) = packets
            .split_last()
            .ok_or(WireError::Invalid("empty bootstrap"))?;
        assert_eq!(decode_config(finish)?, ConfigPacket::Finish);
        let mut registries = 0;
        for packet in body {
            match decode_config(packet)? {
                ConfigPacket::RegistryData => registries += 1,
                ConfigPacket::Other => (),
                control => panic!("unexpected configuration packet {control:?}"),
            }
        }
        assert_eq!(registries, Registry::get_synced(CURRENT_MC_VERSION).len());
        Ok(())
    }

    #[test]
    fn spawn_sends_one_chunk_before_the_teleport() -> Result<(), WireError> {
        let packets = join(true)?;
        assert_eq!(
            decode_play(&packets[0])?,
            PlayPacket::Login { entity_id: 1 }
        );
        let mut chunks = 0;
        let mut teleports = 0;
        for packet in &packets {
            if read_varint(&mut packet.as_slice())? == play::LEVEL_CHUNK_WITH_LIGHT {
                chunks += 1;
            }
            if let PlayPacket::PositionSync(sync) = decode_play(packet)? {
                assert_eq!(chunks, 1);
                assert_eq!(sync.resolve([4.0; 3], 90.0, 0.0).0, [0.5, 64.0, 0.5]);
                teleports += 1;
            }
        }
        assert_eq!((chunks, teleports), (1, 1));
        Ok(())
    }

    #[test]
    fn localized_notices_are_literal_in_each_phase() -> Result<(), WireError> {
        let reason = "Gesperrt für „<red>“\n{\"translate\":\"test\"} /help";
        assert_eq!(
            decode_login(&crate::edge::login_disconnect(reason)?)?,
            LoginPacket::Disconnect(reason.into())
        );
        assert_eq!(
            decode_config(&config_disconnect(reason)?)?,
            ConfigPacket::Disconnect(reason.into())
        );
        assert_eq!(
            decode_play(&disconnect(reason)?)?,
            PlayPacket::Disconnect(reason.into())
        );
        let notice = status(reason)?;
        assert_eq!(
            decode_play(&notice)?,
            PlayPacket::SystemMessage(reason.into())
        );
        assert_eq!(notice.last(), Some(&0)); // Protocol 779's overlay flag.
        let line = suggestion("Hello ", "[Reply]", "/support ")?;
        assert_eq!(
            decode_play(&line)?,
            PlayPacket::SystemMessage("Hello [Reply]".into())
        );
        for part in ["suggest_command", "/support "] {
            assert!(line.windows(part.len()).any(|w| w == part.as_bytes()));
        }
        let line = super::line(&[
            Piece::Text("Open now: ".into()),
            Piece::Run {
                label: "[Hill]".into(),
                command: "/play hill".into(),
            },
        ])?;
        assert_eq!(
            decode_play(&line)?,
            PlayPacket::SystemMessage("Open now: [Hill]".into())
        );
        for part in ["run_command", "/play hill"] {
            assert!(line.windows(part.len()).any(|w| w == part.as_bytes()));
        }
        Ok(())
    }

    #[test]
    fn control_packets_use_their_own_phase() -> Result<(), WireError> {
        assert_eq!(decode_config(&config_ping(-25)?)?, ConfigPacket::Ping(-25));
        let mut pong = actions::config_pong(-25)?;
        assert_eq!(config_pong(&pong)?, Some(-25));
        pong.pop();
        assert!(config_pong(&pong).is_err());
        assert_eq!(config_pong(&actions::known_packs()?)?, None);
        assert_eq!(decode_play(&keep_alive(-25)?)?, PlayPacket::KeepAlive(-25));
        assert_eq!(
            decode_play(&status("Waiting")?)?,
            PlayPacket::SystemMessage("Waiting".into())
        );
        assert_eq!(
            decode_config(&config_disconnect("closed")?)?,
            ConfigPacket::Disconnect("closed".into())
        );
        assert_eq!(
            decode_play(&disconnect("closed")?)?,
            PlayPacket::Disconnect("closed".into())
        );
        Ok(())
    }
}
