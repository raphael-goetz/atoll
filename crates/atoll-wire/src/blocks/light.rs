//! Sample a single overworld block without retaining another copy of the light arrays.

use std::io::Cursor;

use pumpkin_data::{dimension::Dimension, packet::clientbound::play};
use pumpkin_nbt::{COMPOUND_ID, END_ID, compound::NbtCompound, deserializer::NbtReadHelperJava};

use super::{LEVEL_CHUNK_WITH_LIGHT, array, chunk_sections, length, take};
use crate::{CURRENT_MC_VERSION, WireError, read_varint};

/// Clientbound `light_update` on the pinned profile.
pub const LIGHT_UPDATE: i32 = play::LIGHT_UPDATE.to_id(CURRENT_MC_VERSION);

/// Light levels at one block. An omitted update leaves the previous level intact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LightSample {
    /// Sky light before the client applies time and weather, from 0 to 15.
    pub sky: Option<u8>,
    /// Light from nearby blocks, on a scale from 0 to 15.
    pub block: Option<u8>,
}

impl LightSample {
    /// Read a chunk or light update, including its packet ID. Coordinates are absolute.
    /// A complete chunk defaults to open sky and no block light where layers are absent.
    /// A different column or a height outside the overworld returns no levels.
    pub fn decode(mut packet: &[u8], [x, y, z]: [i32; 3], min_y: i32) -> Result<Self, WireError> {
        let id = read_varint(&mut packet)?;
        let mut coordinate = || match id {
            LEVEL_CHUNK_WITH_LIGHT => Ok(i32::from_be_bytes(array(&mut packet)?)),
            LIGHT_UPDATE => read_varint(&mut packet),
            _ => Err(WireError::Invalid("expected a chunk or light update")),
        };
        let height = y.saturating_sub(min_y);
        if [coordinate()?, coordinate()?] != [x.div_euclid(16), z.div_euclid(16)]
            || !(0..Dimension::OVERWORLD.height).contains(&height)
        {
            return Ok(Self::default());
        }
        let initial = id == LEVEL_CHUNK_WITH_LIGHT;
        if initial {
            chunk_sections(&mut packet)?;
            skip_block_entities(&mut packet)?;
        }
        let sky = mask(&mut packet)?;
        let block = mask(&mut packet)?;
        let empty_sky = mask(&mut packet)?;
        let empty_block = mask(&mut packet)?;
        // Bit zero covers the padding section below the world.
        let bit = 1_u32 << (height / 16 + 1);
        let index = (((height & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize;
        let mut layer = |data: u32, empty: u32, default: u8| {
            if data & empty != 0 || length(&mut packet)? != data.count_ones() as usize {
                return Err(WireError::Invalid("inconsistent light masks"));
            }
            let mut value = if empty & bit != 0 {
                Some(0)
            } else {
                initial.then_some(default)
            };
            let target = (data & (bit - 1)).count_ones();
            for i in 0..data.count_ones() {
                if length(&mut packet)? != 2048 {
                    return Err(WireError::Invalid("invalid light array length"));
                }
                let bytes = take(&mut packet, 2048)?;
                if data & bit != 0 && i == target {
                    value = Some((bytes[index / 2] >> ((index & 1) * 4)) & 15);
                }
            }
            Ok(value)
        };
        let sample = Self {
            sky: layer(sky, empty_sky, 15)?,
            block: layer(block, empty_block, 0)?,
        };
        if !packet.is_empty() {
            return Err(WireError::Invalid("trailing light data"));
        }
        Ok(sample)
    }
}

fn skip_block_entities(input: &mut &[u8]) -> Result<(), WireError> {
    for _ in 0..length(input)? {
        take(input, 3)?; // packed XZ and Y
        read_varint(input)?; // type
        match array::<1>(input)? {
            [END_ID] => continue,
            [COMPOUND_ID] => {
                let mut cursor = Cursor::new(*input);
                NbtCompound::skip_content(&mut NbtReadHelperJava::new(&mut cursor))
                    .map_err(WireError::codec)?;
                take(input, cursor.position() as usize)?;
            }
            _ => return Err(WireError::Invalid("expected block entity compound")),
        }
    }
    Ok(())
}

// Protocol 779 uses trimmed little-endian bytes. The overworld has 24 sections
// and a padding section at either end.
fn mask(input: &mut &[u8]) -> Result<u32, WireError> {
    let size = length(input)?;
    let mut word = [0; 4];
    let bytes = word
        .get_mut(..size)
        .ok_or(WireError::Invalid("oversized light mask"))?;
    bytes.copy_from_slice(take(input, size)?);
    let bits = u32::from_le_bytes(word);
    if bits >> (Dimension::OVERWORLD.height / 16 + 2) != 0 {
        return Err(WireError::Invalid("light section outside the overworld"));
    }
    Ok(bits)
}

#[cfg(test)]
mod tests {
    use pumpkin_protocol::{
        VarInt,
        codec::bit_set::BitSet,
        java::client::play::{CChunkData, CLightUpdate, ChunkBlockEntity, LightData},
    };

    use super::*;
    use crate::encode;

    const AT: [i32; 3] = [-19, 82, 34];
    const SECTION: u64 = 1 << 10;

    #[test]
    fn initial_chunk_skips_entities_and_reads_sparse_arrays_in_order() -> Result<(), WireError> {
        let mut values = vec![0; 2048];
        values[0x22d / 2] = 0x7d;
        let mut entity = NbtCompound::new();
        entity.put_string("name", "chest".into());
        let packet = encode(&CChunkData::new(
            -2,
            2,
            Default::default(),
            &[0; 8],
            vec![ChunkBlockEntity::new(0, 0, VarInt(1), entity)],
            LightData {
                block_light_mask: BitSet::from_u64(2 | SECTION),
                block_light_arrays: vec![vec![0xff; 2048], values],
                ..Default::default()
            },
        ))?;
        let sample = LightSample::decode(&packet, AT, -64)?;
        assert_eq!((sample.sky, sample.block), (Some(15), Some(7)));
        assert_eq!(
            LightSample::decode(&packet, [-20, 82, 34], -64)?.block,
            Some(13)
        );
        assert_eq!(
            LightSample::decode(&packet, [0; 3], -64)?,
            LightSample::default()
        );
        assert!(LightSample::decode(&packet[..packet.len() - 1], AT, -64).is_err());
        Ok(())
    }

    #[test]
    fn sparse_update_distinguishes_dark_from_unchanged() -> Result<(), WireError> {
        let mut data = LightData {
            empty_block_light_mask: BitSet::from_u64(SECTION),
            ..Default::default()
        };
        let update = |data| encode(&CLightUpdate::new(VarInt(-2), VarInt(2), data));
        let sample = LightSample::decode(&update(data.clone())?, AT, -64)?;
        assert_eq!((sample.sky, sample.block), (None, Some(0)));
        data.block_light_mask = BitSet::from_u64(SECTION);
        data.block_light_arrays = vec![vec![0xaa; 2048]];
        assert!(LightSample::decode(&update(data.clone())?, AT, -64).is_err());
        data.empty_block_light_mask = BitSet::default();
        let sample = LightSample::decode(&update(data.clone())?, AT, -64)?;
        assert_eq!((sample.sky, sample.block), (None, Some(10)));
        data.block_light_arrays[0].pop();
        assert!(LightSample::decode(&update(data)?, AT, -64).is_err());
        Ok(())
    }
}
