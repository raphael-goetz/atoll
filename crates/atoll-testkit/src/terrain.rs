//! Small pinned play probes missing from the wire facade. All transport, framing
//! and VarInts still go through atoll-wire. See the pin's generated packet table
//! and java/server/play/{player_action,use_item_on}.rs.

use std::{collections::HashMap, io::Read};

use atoll_wire::{
    WireError,
    blocks::{ChunkColumn, Section},
    player::PlayerPacket,
    read_varint, serverbound, write_varint,
};
use uuid::Uuid;

use crate::{Bot, BotError, BotEvent, PROTOCOL_VERSION, session::Change};

const _: () = assert!(PROTOCOL_VERSION == 779);
const BLOCK_CHANGED_ACK: i32 = 5;
const FORGET_LEVEL_CHUNK: i32 = 39;
const PLAYER_INFO_REMOVE: i32 = 71;
const PLAYER_INFO_UPDATE: i32 = 72;
const LEVEL_CHUNK_WITH_LIGHT: i32 = atoll_wire::blocks::LEVEL_CHUNK_WITH_LIGHT;
const LIGHT_UPDATE: i32 = atoll_wire::blocks::LIGHT_UPDATE;
const BLOCK_UPDATE: i32 = atoll_wire::blocks::BLOCK_UPDATE;
const SECTION_BLOCKS_UPDATE: i32 = atoll_wire::blocks::SECTION_BLOCKS_UPDATE;
const SOUND: i32 = 120;
const GAME_EVENT: i32 = 40;
const INITIALIZE_BORDER: i32 = 45;
const SET_BORDER_SIZE: i32 = 93;
const SET_ENTITY_MOTION: i32 = 104;
const SET_TIME: i32 = 116;
const SET_CAMERA: i32 = 96;
const SET_PASSENGERS: i32 = 110;
// Game event 3 announces a new game mode; its value is the mode number.
const CHANGE_GAME_MODE: u8 = 3;
const PLAYER_ACTION: u8 = 41;
const USE_ITEM_ON: u8 = 66;

/// The blocks visible to one client. Enable [`crate::BotOptions::observe_chunks`]
/// and pass events to [`Self::observe`] in wire order, including login events.
#[derive(Default)]
pub struct Terrain {
    bottom: Option<i32>,
    columns: HashMap<[i32; 2], Column>,
}

#[derive(Default)]
struct Column {
    // Keep only occupied sections. An empty vector means no chunk yet.
    sections: Vec<Option<Section>>,
    changes: HashMap<[i32; 3], u16>,
}

fn column([x, _, z]: [i32; 3]) -> [i32; 2] {
    [x.div_euclid(16), z.div_euclid(16)]
}

impl Terrain {
    /// Discard potentially stale blocks, for example after lost events.
    pub fn clear(&mut self) {
        self.columns.clear();
    }

    /// Update the visible world. Never use old blocks after a switch, unload
    /// or undecodable replacement chunk.
    pub fn observe(&mut self, event: &BotEvent) {
        match event {
            BotEvent::Player(
                PlayerPacket::Login { dimension, .. } | PlayerPacket::Respawn { dimension, .. },
            ) => {
                self.clear();
                self.bottom = match dimension.as_str() {
                    "minecraft:overworld" => Some(-64),
                    "minecraft:the_nether" | "minecraft:the_end" => Some(0),
                    _ => None,
                };
            }
            BotEvent::Chunk { position, packet } => {
                // Also bound the cache on servers that omit unload packets.
                self.columns.retain(|[x, z], _| {
                    x.abs_diff(position[0]) <= 32 && z.abs_diff(position[1]) <= 32
                });
                self.columns.remove(position);
                // The pinned packet ID is one byte.
                if let Some(chunk) = packet
                    .get(1..)
                    .and_then(|body| ChunkColumn::decode(body).ok())
                {
                    let sections = chunk
                        .sections
                        .into_iter()
                        .map(|s| (s.non_air != 0 || s.fluids != 0).then_some(s))
                        .collect();
                    self.columns.insert(
                        *position,
                        Column {
                            sections,
                            ..Column::default()
                        },
                    );
                }
            }
            BotEvent::ChunkForgotten(at) => {
                self.columns.remove(at);
            }
            BotEvent::BlocksChanged { states, .. } => {
                for &(at, state) in states {
                    self.columns
                        .entry(column(at))
                        .or_default()
                        .changes
                        .insert(at, state);
                }
            }
            _ => {}
        }
    }

    /// Protocol block state at absolute coordinates. Unseen terrain is
    /// unknown, distinct from known air (state zero). Above and below a
    /// received column the world is empty.
    pub fn block(&self, at: [i32; 3]) -> Option<u16> {
        let chunk = self.columns.get(&column(at))?;
        if let Some(&state) = chunk.changes.get(&at) {
            return Some(state);
        }
        let [x, y, z] = at;
        if chunk.sections.is_empty() {
            return None;
        }
        let offset = y.saturating_sub(self.bottom?);
        let Ok(offset) = usize::try_from(offset) else {
            return Some(0);
        };
        let local = |v: i32| v.rem_euclid(16) as usize;
        Some(
            chunk
                .sections
                .get(offset / 16)
                .and_then(Option::as_ref)
                .map_or(0, |s| s.get(local(x), offset % 16, local(z))),
        )
    }
}

pub(super) fn observe(
    bytes: &[u8],
    chunks: bool,
    blocks: bool,
) -> Result<Option<BotEvent>, WireError> {
    let mut body = bytes;
    Ok(match read_varint(&mut body)? {
        BLOCK_CHANGED_ACK => Some(BotEvent::BlockAck(read_varint(&mut body)?)),
        PLAYER_INFO_UPDATE if chunks && body.first().is_some_and(|flags| flags & 1 != 0) => {
            let names = offline_names(&body[1..])?;
            (!names.is_empty()).then_some(BotEvent::PlayerNames(names))
        }
        PLAYER_INFO_REMOVE if chunks => {
            let mut names = Vec::new();
            for _ in 0..read_varint(&mut body)? {
                let mut id = [0; 16];
                body.read_exact(&mut id)?;
                names.push((Uuid::from_bytes(id), None));
            }
            Some(BotEvent::PlayerNames(names))
        }
        FORGET_LEVEL_CHUNK if chunks => {
            let mut key = [0; 8];
            body.read_exact(&mut key)?;
            let key = i64::from_be_bytes(key);
            Some(BotEvent::ChunkForgotten([key as i32, (key >> 32) as i32]))
        }
        LEVEL_CHUNK_WITH_LIGHT if chunks => {
            let mut word = [0; 4];
            body.read_exact(&mut word)?;
            let x = i32::from_be_bytes(word);
            body.read_exact(&mut word)?;
            Some(BotEvent::Chunk {
                position: [x, i32::from_be_bytes(word)],
                packet: bytes.into(),
            })
        }
        LIGHT_UPDATE if chunks => Some(BotEvent::LightUpdate {
            position: [read_varint(&mut body)?, read_varint(&mut body)?],
            packet: bytes.into(),
        }),
        BLOCK_UPDATE if blocks => {
            let (position, state) = atoll_wire::blocks::decode_block_update(body)?;
            Some(BotEvent::BlocksChanged {
                section: false,
                states: vec![(position, state)],
            })
        }
        SECTION_BLOCKS_UPDATE if blocks => Some(BotEvent::BlocksChanged {
            section: true,
            states: atoll_wire::blocks::decode_section_update(body)?,
        }),
        SOUND if chunks => Some(sound(body)?),
        SET_TIME if chunks => {
            body.read_exact(&mut [0; 8])?; // game age
            let mut time = None;
            for _ in 0..read_varint(&mut body)? {
                let clock = read_varint(&mut body)?;
                let ticks = clock_ticks(&mut body)?;
                body.read_exact(&mut [0; 8])?; // partial tick and clock speed
                if clock == 0 {
                    time = Some(BotEvent::DayTime(ticks));
                }
            }
            time
        }
        id @ (INITIALIZE_BORDER | SET_BORDER_SIZE) if chunks => {
            if id == INITIALIZE_BORDER {
                body.read_exact(&mut [0; 24])?; // centre and previous diameter
            }
            let mut diameter = [0; 8];
            body.read_exact(&mut diameter)?;
            Some(BotEvent::BorderDiameter(f64::from_be_bytes(diameter)))
        }
        SET_ENTITY_MOTION if chunks => Some(BotEvent::Motion {
            entity_id: read_varint(&mut body)?,
            velocity: motion(body)?,
        }),
        GAME_EVENT => {
            let mut event = [0; 5];
            body.read_exact(&mut event)?;
            let value = f32::from_be_bytes([event[1], event[2], event[3], event[4]]);
            match event[0] {
                CHANGE_GAME_MODE => Some(BotEvent::GameMode(value as u8)),
                7 | 8 if chunks => Some(BotEvent::Weather {
                    thunder: event[0] == 8,
                    level: value,
                }),
                _ => None,
            }
        }
        SET_CAMERA => Some(BotEvent::Camera(read_varint(&mut body)?)),
        SET_PASSENGERS => {
            let vehicle = read_varint(&mut body)?;
            let riders = (0..read_varint(&mut body)?)
                .map(|_| read_varint(&mut body))
                .collect::<Result<_, _>>()?;
            Some(BotEvent::Passengers { vehicle, riders })
        }
        _ => return super::items::observe(bytes),
    })
}

fn clock_ticks(body: &mut &[u8]) -> Result<i64, WireError> {
    let mut ticks = 0u64;
    for shift in (0..64).step_by(7) {
        let mut byte = [0];
        body.read_exact(&mut byte)?;
        if shift == 63 && byte[0] > 1 {
            break;
        }
        ticks |= u64::from(byte[0] & 127) << shift;
        if byte[0] < 128 {
            return Ok(ticks as i64);
        }
    }
    Err(WireError::Invalid("invalid clock tick count"))
}

// Since Java protocol 773 the scale and three 15-bit components occupy
// six bytes, with an optional scale extension. A single zero means rest.
fn motion(mut body: &[u8]) -> Result<[f64; 3], WireError> {
    if body.first() == Some(&0) {
        return Ok([0.; 3]);
    }
    let mut low = [0; 2];
    let mut high = [0; 4];
    body.read_exact(&mut low)?;
    body.read_exact(&mut high)?;
    let bits = u64::from(u16::from_le_bytes(low)) | (u64::from(u32::from_be_bytes(high)) << 16);
    let mut scale = bits & 3;
    if bits & 4 != 0 {
        scale |= u64::from(read_varint(&mut body)? as u32) << 2;
    }
    Ok(
        [3, 18, 33]
            .map(|shift| (((bits >> shift) & 32767_u64) as f64 / 16383. - 1.) * scale as f64),
    )
}

// Each ADD_PLAYER entry starts with the UUID and the length-prefixed name.
// The intervening skin properties, tab components and chat data have variable
// lengths. Recognise only exact offline ID/name pairs, even in a batch, so
// those unrelated fields need no second component codec in the test client.
fn offline_names(mut body: &[u8]) -> Result<Vec<(Uuid, Option<String>)>, WireError> {
    let count = read_varint(&mut body)?;
    let mut names = Vec::new();
    for (offset, prefix) in body.windows(17).enumerate() {
        let len = usize::from(prefix[16]);
        if !(1..=16).contains(&len) || prefix[6] >> 4 != 3 || prefix[8] >> 6 != 2 {
            continue;
        }
        let Some(bytes) = body.get(offset + 17..offset + 17 + len) else {
            continue;
        };
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            continue;
        }
        let Ok(name) = std::str::from_utf8(bytes) else {
            continue;
        };
        let hash = md5::compute(format!("OfflinePlayer:{name}"));
        let uuid = uuid::Builder::from_md5_bytes(hash.0).into_uuid();
        if prefix.starts_with(uuid.as_bytes()) {
            names.push((uuid, Some(name.to_owned())));
            if names.len() as i32 == count {
                break;
            }
        }
    }
    Ok(names)
}

fn sound(mut body: &[u8]) -> Result<BotEvent, WireError> {
    let name = match read_varint(&mut body)? {
        0 => {
            let len = usize::try_from(read_varint(&mut body)?)
                .map_err(|_| WireError::Invalid("negative sound name"))?;
            let mut text = vec![0; len];
            body.read_exact(&mut text)?;
            let mut flag = [0];
            body.read_exact(&mut flag)?;
            if flag[0] != 0 {
                body.read_exact(&mut [0; 4])?;
            }
            String::from_utf8(text).map_err(|_| WireError::Invalid("sound name"))?
        }
        id => format!("#{}", id - 1),
    };
    read_varint(&mut body)?;
    let mut position = [0.0; 3];
    for axis in &mut position {
        let mut word = [0; 4];
        body.read_exact(&mut word)?;
        *axis = f64::from(i32::from_be_bytes(word)) / 8.0;
    }
    Ok(BotEvent::Sound { name, position })
}

fn target([x, y, z]: [i32; 3]) -> Result<[u8; 8], WireError> {
    if !(-2048..2048).contains(&y) || x.unsigned_abs() > 30_000_000 || z.unsigned_abs() > 30_000_000
    {
        return Err(WireError::Invalid("block position out of range"));
    }
    Ok(
        ((i64::from(x) << 38) | ((i64::from(z) & 0x03ff_ffff) << 12) | (i64::from(y) & 4095))
            .to_be_bytes(),
    )
}

impl BotEvent {
    /// Sample an absolute overworld position in this event, given the bottom Y
    /// (normally -64). A missing value leaves the previous level unchanged.
    /// Events for other chunks and events without light yield two missing values.
    pub fn light_at(
        &self,
        position: [i32; 3],
        min_y: i32,
    ) -> Result<crate::LightSample, WireError> {
        match self {
            Self::Chunk { packet, .. } | Self::LightUpdate { packet, .. } => {
                crate::LightSample::decode(packet, position, min_y)
            }
            _ => Ok(crate::LightSample::default()),
        }
    }
}

impl Bot {
    /// Start and finish mining the top face using two consecutive action sequences.
    /// Protocol 779 numbers the statuses start 0, change direction 1, cancel 2,
    /// finish 3 and release a used item 6. The server completes a slow block once its own tick count
    /// reaches the mining time.
    pub async fn dig(&self, position: [i32; 3], sequence: i32) -> Result<(), BotError> {
        let finish = sequence
            .checked_add(1)
            .ok_or(WireError::Invalid("sequence overflow"))?;
        for (status, id) in [(0, sequence), (3, finish)] {
            let mut packet = vec![PLAYER_ACTION, status];
            packet.extend(target(position)?);
            packet.push(1);
            write_varint(&mut packet, id)?;
            self.send(packet, Change::None).await?;
        }
        Ok(())
    }

    /// Break a block at once, as creative mode does with a single start action.
    pub async fn break_block(&self, position: [i32; 3], sequence: i32) -> Result<(), BotError> {
        let mut packet = vec![PLAYER_ACTION, 0];
        packet.extend(target(position)?);
        packet.push(1);
        write_varint(&mut packet, sequence)?;
        self.send(packet, Change::None).await
    }

    /// Stop using the held item, as a client does when the player lets go of
    /// the use key: a bow shoots, a crossbow stays loaded.
    pub async fn release_item(&self) -> Result<(), BotError> {
        let mut packet = vec![PLAYER_ACTION, 6];
        packet.extend(target([0; 3])?);
        packet.extend([0, 0]);
        self.send(packet, Change::None).await
    }

    /// Use the selected main-hand item against the center of the top face.
    pub async fn use_item_on(&self, position: [i32; 3], sequence: i32) -> Result<(), BotError> {
        self.use_item_on_with_hand(position, sequence, false).await
    }

    /// Use a specific hand, including the offhand retry on a plain block.
    pub async fn use_item_on_with_hand(
        &self,
        position: [i32; 3],
        sequence: i32,
        offhand: bool,
    ) -> Result<(), BotError> {
        let mut packet = vec![USE_ITEM_ON, u8::from(offhand)];
        packet.extend(target(position)?);
        packet.push(1);
        for value in [0.5_f32, 1.0, 0.5] {
            packet.extend(value.to_be_bytes());
        }
        packet.extend([0, 0]);
        write_varint(&mut packet, sequence)?;
        self.send(packet, Change::None).await
    }

    /// Report one airborne movement step. The server may correct the position.
    pub async fn fall_by(&self, blocks: f64) -> Result<(), BotError> {
        let from = self.position();
        let to = [from[0], from[1] - blocks, from[2]];
        self.send(
            serverbound::move_player(to, false)?,
            Change::Move { from, to },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_observations_are_opt_in_and_keep_the_overworld_clock() -> Result<(), WireError> {
        let mut time = vec![SET_TIME as u8];
        time.extend(30_i64.to_be_bytes());
        time.push(2);
        for id in [0, 1] {
            time.extend([id, 0xf0, 0x2e]); // tick 6000
            time.extend([0; 8]);
        }
        assert_eq!(observe(&time, true, true)?, Some(BotEvent::DayTime(6000)));
        assert_eq!(observe(&time, false, false)?, None);
        let mut border = vec![SET_BORDER_SIZE as u8];
        border.extend(32_f64.to_be_bytes());
        assert_eq!(
            observe(&border, true, true)?,
            Some(BotEvent::BorderDiameter(32.))
        );
        let mut rain = vec![GAME_EVENT as u8, 7];
        rain.extend(0.75_f32.to_be_bytes());
        assert_eq!(
            observe(&rain, true, true)?,
            Some(BotEvent::Weather {
                thunder: false,
                level: 0.75
            })
        );
        let mut motion = vec![SET_ENTITY_MOTION as u8, 3];
        let bits = 1u64 | (32766 << 3) | (16383 << 18);
        motion.extend((bits as u16).to_le_bytes());
        motion.extend(((bits >> 16) as u32).to_be_bytes());
        assert_eq!(
            observe(&motion, true, true)?,
            Some(BotEvent::Motion {
                entity_id: 3,
                velocity: [1., 0., -1.]
            })
        );
        assert!(observe(&motion[..5], true, true).is_err());
        Ok(())
    }

    #[test]
    fn a_batched_player_list_supplies_offline_names() -> Result<(), WireError> {
        let mut packet = vec![PLAYER_INFO_UPDATE as u8, 1, 2];
        let mut expected = Vec::new();
        for name in ["Visitor", "Builder2"] {
            let hash = md5::compute(format!("OfflinePlayer:{name}"));
            let uuid = uuid::Builder::from_md5_bytes(hash.0).into_uuid();
            packet.extend(uuid.as_bytes());
            packet.push(name.len() as u8);
            packet.extend(name.as_bytes());
            packet.push(0);
            expected.push((uuid, Some(name.to_owned())));
        }
        assert_eq!(
            observe(&packet, true, true)?,
            Some(BotEvent::PlayerNames(expected))
        );
        Ok(())
    }

    #[test]
    fn a_replacement_chunk_supersedes_edits_and_an_unload_forgets_both() -> Result<(), WireError> {
        let mut world = Terrain::default();
        world.observe(&BotEvent::Player(PlayerPacket::Login {
            entity_id: 1,
            dimension: "minecraft:overworld".into(),
            game_mode: 2,
        }));
        let at = [-1, -64, 32];
        let mut packet = vec![LEVEL_CHUNK_WITH_LIGHT as u8];
        packet.extend((-1_i32).to_be_bytes());
        packet.extend(2_i32.to_be_bytes());
        // No heightmaps. One section with single-value block and biome palettes.
        packet.extend([0, 8, 16, 0, 0, 0, 0, 1, 0, 0]);
        let chunk = observe(&packet, true, true)?.unwrap();
        world.observe(&chunk);
        assert_eq!(world.block(at), Some(1));
        assert_eq!(world.block([-1, -65, 32]), Some(0));
        assert_eq!(world.block([-1, -48, 32]), Some(0));
        assert_eq!(world.block([0, -64, 32]), None);
        let change = BotEvent::BlocksChanged {
            section: true,
            states: vec![(at, 0)],
        };
        world.observe(&change);
        assert_eq!(world.block(at), Some(0));
        world.observe(&chunk);
        assert_eq!(world.block(at), Some(1));
        world.observe(&change);
        let mut forget = vec![FORGET_LEVEL_CHUNK as u8];
        forget.extend(2_i32.to_be_bytes());
        forget.extend((-1_i32).to_be_bytes());
        world.observe(&observe(&forget, true, true)?.unwrap());
        assert_eq!(world.block(at), None);
        world.observe(&change);
        assert_eq!(world.block(at), Some(0));
        assert_eq!(world.block([-1, -65, 32]), None);
        Ok(())
    }

    #[test]
    fn light_updates_follow_chunk_observation() -> Result<(), WireError> {
        let mut packet = vec![];
        for value in [LIGHT_UPDATE, -1, 2] {
            write_varint(&mut packet, value)?;
        }
        // No arrays, explicit empty sky below the first 16-block boundary.
        packet.extend([0, 0, 1, 2, 0, 0, 0]);
        assert!(observe(&packet, false, true)?.is_none());
        let event = observe(&packet, true, true)?.unwrap();
        assert!(matches!(
            event,
            BotEvent::LightUpdate {
                position: [-1, 2],
                ..
            }
        ));
        let sample = event.light_at([-1, -64, 32], -64)?;
        assert_eq!((sample.sky, sample.block), (Some(0), None));
        Ok(())
    }
}
