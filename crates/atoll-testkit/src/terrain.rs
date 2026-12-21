//! Small pinned play probes missing from the wire facade. All transport, framing
//! and VarInts still go through atoll-wire. See the pin's generated packet table
//! and java/server/play/{player_action,use_item_on}.rs.

use std::io::Read;

use atoll_wire::{WireError, read_varint, serverbound, write_varint};

use crate::{Bot, BotError, BotEvent, PROTOCOL_VERSION, session::Change};

const _: () = assert!(PROTOCOL_VERSION == 779);
const BLOCK_CHANGED_ACK: i32 = 5;
const LEVEL_CHUNK_WITH_LIGHT: i32 = 47;
const PLAYER_ACTION: u8 = 41;
const USE_ITEM_ON: u8 = 66;

pub(super) fn observe(bytes: &[u8], chunks: bool) -> Result<Option<BotEvent>, WireError> {
    let mut body = bytes;
    Ok(match read_varint(&mut body)? {
        BLOCK_CHANGED_ACK => Some(BotEvent::BlockAck(read_varint(&mut body)?)),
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
        _ => return super::items::observe(bytes),
    })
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

impl Bot {
    /// Start and finish mining the top face using two consecutive action sequences.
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

    /// Use the selected main-hand item against the center of the top face.
    pub async fn use_item_on(&self, position: [i32; 3], sequence: i32) -> Result<(), BotError> {
        let mut packet = vec![USE_ITEM_ON, 0];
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
