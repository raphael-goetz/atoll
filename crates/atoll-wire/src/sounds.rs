//! Decode the clientbound sound packets a stock client plays. Test bots use
//! this to check what a viewer would hear and that nobody else hears it.

use pumpkin_data::{
    packet::{PacketId, clientbound::play as id},
    sound::{Sound, SoundCategory},
};
use pumpkin_protocol::{
    IdOr, SoundEvent,
    ser::{NetworkReadExt, NetworkReadSliceExt},
};

use crate::{WireError, read_varint};

/// Where the client places a sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SoundPlace {
    /// Block coordinates, with a resolution of an eighth of a block.
    Position([f64; 3]),
    /// Attached to this entity, wherever it moves.
    Entity(i32),
}

/// One decoded sound packet.
#[derive(Clone, Debug, PartialEq)]
pub enum SoundPacket {
    /// Start an instance.
    Play {
        /// Event name. Events of the client's registry carry their name too.
        name: String,
        /// Volume slider, such as `music`.
        channel: String,
        /// Position or entity.
        place: SoundPlace,
        /// Volume multiplier.
        volume: f32,
        /// Pitch multiplier.
        pitch: f32,
        /// Selects the variant.
        seed: i64,
    },
    /// Stop every matching instance.
    Stop {
        /// Event name, or every event when absent.
        name: Option<String>,
        /// Volume slider, or every slider when absent.
        channel: Option<String>,
    },
}

const CHANNELS: [SoundCategory; 11] = [
    SoundCategory::Master,
    SoundCategory::Music,
    SoundCategory::Records,
    SoundCategory::Weather,
    SoundCategory::Blocks,
    SoundCategory::Hostile,
    SoundCategory::Neutral,
    SoundCategory::Players,
    SoundCategory::Ambient,
    SoundCategory::Voice,
    SoundCategory::Ui,
];

fn channel(input: &mut &[u8]) -> Result<String, WireError> {
    let id = read_varint(input)?;
    CHANNELS
        .into_iter()
        .find(|c| *c as i32 == id)
        .map(|c| c.to_name().to_owned())
        .ok_or(WireError::Invalid("sound channel"))
}

fn string(input: &mut &[u8]) -> Result<String, WireError> {
    Ok(input
        .get_str_bounded_borrowed(32767)
        .map_err(WireError::codec)?
        .to_owned())
}

fn event(input: &mut &[u8]) -> Result<String, WireError> {
    let event = IdOr::read(input, |input| {
        let sound_name = input.get_str_bounded_borrowed(32767)?.to_owned();
        let range = if input.get_bool()? {
            Some(input.get_f32_be()?)
        } else {
            None
        };
        Ok(SoundEvent { sound_name, range })
    })
    .map_err(WireError::codec)?;
    match event {
        IdOr::Value(event) => Ok(event.sound_name),
        IdOr::Id(id) => Sound::NAMES
            .get(usize::from(id))
            .map(|name| format!("minecraft:{name}"))
            .ok_or(WireError::Invalid("sound event")),
    }
}

/// Decode a clientbound play packet, including its ID, if it is a sound packet.
pub fn decode(mut input: &[u8]) -> Result<Option<SoundPacket>, WireError> {
    let packet_id = PacketId(read_varint(&mut input)?);
    let input = &mut input;
    Ok(Some(match packet_id {
        id::SOUND | id::SOUND_ENTITY => {
            let name = event(input)?;
            let channel = channel(input)?;
            let place = if packet_id == id::SOUND_ENTITY {
                SoundPlace::Entity(read_varint(input)?)
            } else {
                let mut position = [0.0; 3];
                for axis in &mut position {
                    *axis = f64::from(input.get_i32_be().map_err(WireError::codec)?) / 8.0;
                }
                SoundPlace::Position(position)
            };
            SoundPacket::Play {
                name,
                channel,
                place,
                volume: input.get_f32_be().map_err(WireError::codec)?,
                pitch: input.get_f32_be().map_err(WireError::codec)?,
                seed: input.get_i64_be().map_err(WireError::codec)?,
            }
        }
        id::STOP_SOUND => {
            let flags = input.get_u8().map_err(WireError::codec)?;
            // The channel comes first on the wire.
            let channel = (flags & 1 != 0).then(|| channel(input)).transpose()?;
            let name = (flags & 2 != 0).then(|| string(input)).transpose()?;
            SoundPacket::Stop { name, channel }
        }
        _ => return Ok(None),
    }))
}

#[cfg(test)]
mod tests {
    use pumpkin_protocol::{
        VarInt,
        java::client::play::{CEntitySoundEffect, CSoundEffect, CStopSound},
    };
    use pumpkin_util::math::vector3::Vector3;

    use super::*;
    use crate::encode;

    fn named(range: Option<f32>) -> IdOr<SoundEvent> {
        IdOr::Value(SoundEvent {
            sound_name: "harbor:bell".into(),
            range,
        })
    }

    #[test]
    fn engine_packets_decode_with_place_channel_and_seed() {
        for range in [None, Some(24.0)] {
            let packet = CSoundEffect::new(
                named(range),
                SoundCategory::Ambient,
                &Vector3::new(1.5, 64.0, 8.125),
                0.5,
                1.25,
                -7,
            );
            assert_eq!(
                decode(&encode(&packet).unwrap()).unwrap(),
                Some(SoundPacket::Play {
                    name: "harbor:bell".into(),
                    channel: "ambient".into(),
                    place: SoundPlace::Position([1.5, 64.0, 8.125]),
                    volume: 0.5,
                    pitch: 1.25,
                    seed: -7,
                })
            );
        }
        let packet = CEntitySoundEffect::new(
            named(None),
            SoundCategory::Music,
            VarInt(300),
            1.0,
            1.0,
            i64::MAX,
        );
        assert_eq!(
            decode(&encode(&packet).unwrap()).unwrap(),
            Some(SoundPacket::Play {
                name: "harbor:bell".into(),
                channel: "music".into(),
                place: SoundPlace::Entity(300),
                volume: 1.0,
                pitch: 1.0,
                seed: i64::MAX,
            })
        );
    }

    #[test]
    fn a_stop_names_its_event_and_channel_independently() {
        for name in [None, Some("harbor:bell".to_owned())] {
            for channel in [None, Some(SoundCategory::Ui)] {
                let packet = CStopSound::new(name.clone(), channel);
                assert_eq!(
                    decode(&encode(&packet).unwrap()).unwrap(),
                    Some(SoundPacket::Stop {
                        name: name.clone(),
                        channel: channel.map(|c| c.to_name().to_owned()),
                    })
                );
            }
        }
    }

    #[test]
    fn truncated_packets_are_errors() {
        let packet = CStopSound::new(Some("harbor:bell".into()), Some(SoundCategory::Ui));
        let bytes = encode(&packet).unwrap();
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
    }
}
