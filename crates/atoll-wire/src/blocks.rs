//! Block state payloads of the pinned play protocol: whole chunk columns,
//! single block updates and section updates. The engine rewrites them per
//! viewer and test clients decode them with the same code. Block payloads
//! exclude the packet ID. [Light samples](LightSample) use the ID to tell
//! complete chunks and sparse light updates apart.

use crate::{WireError, read_varint, write_varint};

mod light;
pub use light::{LIGHT_UPDATE, LightSample};

/// Clientbound `level_chunk_with_light` on the pinned profile.
pub const LEVEL_CHUNK_WITH_LIGHT: i32 = 47;
/// Clientbound `block_update` on the pinned profile.
pub const BLOCK_UPDATE: i32 = 9;
/// Clientbound `section_blocks_update` on the pinned profile.
pub const SECTION_BLOCKS_UPDATE: i32 = 87;

const VOLUME: usize = 4096;
const BIOMES: usize = 64;
// The pinned engine encodes a global block palette with this width.
const DIRECT_BITS: u8 = 16;

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8], WireError> {
    if input.len() < len {
        return Err(WireError::Invalid("truncated block payload"));
    }
    let (head, tail) = input.split_at(len);
    *input = tail;
    Ok(head)
}

fn array<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], WireError> {
    let mut out = [0; N];
    out.copy_from_slice(take(input, N)?);
    Ok(out)
}

fn length(input: &mut &[u8]) -> Result<usize, WireError> {
    usize::try_from(read_varint(input)?).map_err(|_| WireError::Invalid("negative length"))
}

fn read_varlong(input: &mut &[u8]) -> Result<i64, WireError> {
    let mut value = 0u64;
    for shift in (0..70).step_by(7) {
        let [byte] = array(input)?;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value as i64);
        }
    }
    Err(WireError::Invalid("varlong too long"))
}

fn write_varlong(output: &mut Vec<u8>, value: i64) {
    let mut value = value as u64;
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            output.push(byte);
            return;
        }
        output.push(byte | 0x80);
    }
}

fn state(value: i32) -> Result<u16, WireError> {
    u16::try_from(value).map_err(|_| WireError::Invalid("block state out of range"))
}

/// An absolute block position in a block update.
pub type BlockPosition = [i32; 3];

fn unpack_position(packed: i64) -> BlockPosition {
    [
        (packed >> 38) as i32,
        ((packed << 52) >> 52) as i32,
        ((packed << 26) >> 38) as i32,
    ]
}

/// Pack an absolute position as in `block_update`.
pub fn pack_position([x, y, z]: BlockPosition) -> i64 {
    ((i64::from(x) & 0x03ff_ffff) << 38)
        | ((i64::from(z) & 0x03ff_ffff) << 12)
        | (i64::from(y) & 0xfff)
}

/// Decode a `block_update` payload into its position and state.
pub fn decode_block_update(payload: &[u8]) -> Result<(BlockPosition, u16), WireError> {
    let mut input = payload;
    let position = unpack_position(i64::from_be_bytes(array(&mut input)?));
    let value = state(read_varint(&mut input)?)?;
    if !input.is_empty() {
        return Err(WireError::Invalid("trailing block update data"));
    }
    Ok((position, value))
}

/// Encode a `block_update` payload.
pub fn encode_block_update(position: BlockPosition, value: u16) -> Result<Vec<u8>, WireError> {
    let mut out = pack_position(position).to_be_bytes().to_vec();
    write_varint(&mut out, i32::from(value))?;
    Ok(out)
}

/// Decode a `section_blocks_update` payload into absolute positions and states.
pub fn decode_section_update(payload: &[u8]) -> Result<Vec<(BlockPosition, u16)>, WireError> {
    let mut input = payload;
    let packed = i64::from_be_bytes(array(&mut input)?);
    let section = [
        (packed >> 42) as i32,
        ((packed << 44) >> 44) as i32,
        ((packed << 22) >> 42) as i32,
    ];
    let count = length(&mut input)?;
    if count > VOLUME {
        return Err(WireError::Invalid("section update too large"));
    }
    let mut updates = Vec::with_capacity(count);
    for _ in 0..count {
        let entry = read_varlong(&mut input)?;
        let local = entry & 0xfff;
        let value = u16::try_from(entry >> 12)
            .map_err(|_| WireError::Invalid("block state out of range"))?;
        updates.push((
            [
                section[0] * 16 + ((local >> 8) & 15) as i32,
                section[1] * 16 + (local & 15) as i32,
                section[2] * 16 + ((local >> 4) & 15) as i32,
            ],
            value,
        ));
    }
    if !input.is_empty() {
        return Err(WireError::Invalid("trailing section update data"));
    }
    Ok(updates)
}

/// Encode updates that all lie in the section of the first entry.
pub fn encode_section_update(updates: &[(BlockPosition, u16)]) -> Result<Vec<u8>, WireError> {
    let Some(&([x, y, z], _)) = updates.first() else {
        return Err(WireError::Invalid("empty section update"));
    };
    let section = [x.div_euclid(16), y.div_euclid(16), z.div_euclid(16)];
    let packed = ((i64::from(section[0]) & 0x003f_ffff) << 42)
        | ((i64::from(section[2]) & 0x003f_ffff) << 20)
        | (i64::from(section[1]) & 0xfffff);
    let mut out = packed.to_be_bytes().to_vec();
    write_varint(
        &mut out,
        i32::try_from(updates.len()).map_err(|_| WireError::Invalid("section update too large"))?,
    )?;
    for &([x, y, z], value) in updates {
        if [x.div_euclid(16), y.div_euclid(16), z.div_euclid(16)] != section {
            return Err(WireError::Invalid("update outside its section"));
        }
        let local = (x.rem_euclid(16) << 8) | (z.rem_euclid(16) << 4) | y.rem_euclid(16);
        write_varlong(&mut out, (i64::from(value) << 12) | i64::from(local));
    }
    Ok(out)
}

/// One 16-block section of a column with its states in Y, Z, X order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Section {
    /// Non-air blocks as reported by the server.
    pub non_air: i16,
    /// Blocks containing a fluid, as reported by the server.
    pub fluids: i16,
    states: Box<[u16; VOLUME]>,
    direct: Option<u8>,
    biomes: Vec<u8>,
}

impl Section {
    /// State at local coordinates.
    pub fn get(&self, x: usize, y: usize, z: usize) -> u16 {
        self.states[(y << 8) | (z << 4) | x]
    }

    /// Replace a state. `air` reports whether a state counts as air.
    pub fn set(&mut self, x: usize, y: usize, z: usize, value: u16, air: impl Fn(u16) -> bool) {
        let cell = &mut self.states[(y << 8) | (z << 4) | x];
        match (air(*cell), air(value)) {
            (false, true) => self.non_air -= 1,
            (true, false) => self.non_air += 1,
            _ => {}
        }
        *cell = value;
    }

    /// Distinct states, for a quick check before any rewrite.
    pub fn palette(&self) -> Vec<u16> {
        let mut values: Vec<u16> = self.states.to_vec();
        values.sort_unstable();
        values.dedup();
        values
    }
}

/// A decoded chunk column. Heightmaps, biomes, block entities and light are
/// retained byte for byte.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChunkColumn {
    /// Chunk X coordinate.
    pub x: i32,
    /// Chunk Z coordinate.
    pub z: i32,
    heightmaps: Vec<u8>,
    /// Sections from the bottom of the dimension upwards.
    pub sections: Vec<Section>,
    tail: Vec<u8>,
}

fn container(input: &mut &[u8], volume: usize) -> Result<(u8, Vec<u32>, usize), WireError> {
    let [bits] = array(input)?;
    if bits == 0 {
        let value = u32::try_from(read_varint(input)?)
            .map_err(|_| WireError::Invalid("negative palette entry"))?;
        return Ok((0, vec![value], 0));
    }
    if bits > 32 {
        return Err(WireError::Invalid("palette width out of range"));
    }
    let palette = if bits <= 8 {
        let len = length(input)?;
        if len == 0 || len > 1 << bits {
            return Err(WireError::Invalid("palette size out of range"));
        }
        (0..len)
            .map(|_| {
                u32::try_from(read_varint(input)?)
                    .map_err(|_| WireError::Invalid("negative palette entry"))
            })
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let per_long = 64 / usize::from(bits);
    Ok((bits, palette, volume.div_ceil(per_long)))
}

fn unpack(
    data: &[u8],
    bits: u8,
    palette: &[u32],
    out: &mut [u16; VOLUME],
) -> Result<(), WireError> {
    let per_long = 64 / usize::from(bits);
    let mask = (1u64 << bits) - 1;
    for (word, chunk) in data.as_chunks::<8>().0.iter().zip(out.chunks_mut(per_long)) {
        let mut word = u64::from_be_bytes(*word);
        for cell in chunk {
            let index = (word & mask) as usize;
            word >>= bits;
            let value = if palette.is_empty() {
                index as u32
            } else {
                *palette
                    .get(index)
                    .ok_or(WireError::Invalid("palette index out of range"))?
            };
            *cell =
                u16::try_from(value).map_err(|_| WireError::Invalid("block state out of range"))?;
        }
    }
    Ok(())
}

// Light probes can skip the palette data without expanding every block.
fn chunk_sections<'a>(input: &mut &'a [u8]) -> Result<(&'a [u8], &'a [u8]), WireError> {
    let start = *input;
    for _ in 0..length(input)? {
        read_varint(input)?;
        let longs = length(input)?;
        take(
            input,
            longs
                .checked_mul(8)
                .ok_or(WireError::Invalid("heightmap"))?,
        )?;
    }
    let heightmaps = &start[..start.len() - input.len()];
    let size = length(input)?;
    Ok((heightmaps, take(input, size)?))
}

impl ChunkColumn {
    /// Decode a `level_chunk_with_light` payload.
    pub fn decode(payload: &[u8]) -> Result<Self, WireError> {
        let mut input = payload;
        let x = i32::from_be_bytes(array(&mut input)?);
        let z = i32::from_be_bytes(array(&mut input)?);
        let (heightmaps, mut data) = chunk_sections(&mut input)?;
        let mut sections = Vec::new();
        while !data.is_empty() {
            let non_air = i16::from_be_bytes(array(&mut data)?);
            let fluids = i16::from_be_bytes(array(&mut data)?);
            let (bits, palette, longs) = container(&mut data, VOLUME)?;
            let mut states = Box::new([0u16; VOLUME]);
            if bits == 0 {
                states.fill(u16::try_from(palette[0]).map_err(|_| WireError::Invalid("state"))?);
            } else {
                unpack(take(&mut data, longs * 8)?, bits, &palette, &mut states)?;
            }
            let biome_start = data;
            let (_, _, longs) = container(&mut data, BIOMES)?;
            take(&mut data, longs * 8)?;
            let biomes = biome_start[..biome_start.len() - data.len()].to_vec();
            sections.push(Section {
                non_air,
                fluids,
                states,
                direct: (bits > 8).then_some(bits),
                biomes,
            });
        }
        Ok(Self {
            x,
            z,
            heightmaps: heightmaps.to_vec(),
            sections,
            tail: input.to_vec(),
        })
    }

    /// Encode with the smallest valid palette for each section.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut data = Vec::new();
        for section in &self.sections {
            data.extend(section.non_air.to_be_bytes());
            data.extend(section.fluids.to_be_bytes());
            let palette = {
                let mut seen = Vec::new();
                for &value in section.states.iter() {
                    if !seen.contains(&value) {
                        seen.push(value);
                        if seen.len() > 256 {
                            break;
                        }
                    }
                }
                seen
            };
            if palette.len() == 1 {
                data.push(0);
                write_varint(&mut data, i32::from(palette[0]))?;
            } else {
                let (bits, indexed) = if palette.len() <= 256 && section.direct.is_none() {
                    let needed = (usize::BITS - (palette.len() - 1).leading_zeros()) as u8;
                    (needed.max(4), true)
                } else {
                    (section.direct.unwrap_or(DIRECT_BITS), false)
                };
                data.push(bits);
                if indexed {
                    write_varint(&mut data, palette.len() as i32)?;
                    for &value in &palette {
                        write_varint(&mut data, i32::from(value))?;
                    }
                }
                let per_long = 64 / usize::from(bits);
                for chunk in section.states.chunks(per_long) {
                    let mut word = 0u64;
                    for (i, &value) in chunk.iter().enumerate() {
                        let index = if indexed {
                            palette.iter().position(|&v| v == value).unwrap_or(0) as u64
                        } else {
                            u64::from(value)
                        };
                        word |= index << (usize::from(bits) * i);
                    }
                    data.extend(word.to_be_bytes());
                }
            }
            data.extend(&section.biomes);
        }
        let mut out = Vec::with_capacity(data.len() + self.tail.len() + 64);
        out.extend(self.x.to_be_bytes());
        out.extend(self.z.to_be_bytes());
        out.extend(&self.heightmaps);
        write_varint(
            &mut out,
            i32::try_from(data.len()).map_err(|_| WireError::Invalid("chunk too large"))?,
        )?;
        out.extend(data);
        out.extend(&self.tail);
        Ok(out)
    }

    /// State at an absolute height, given the dimension's lowest Y.
    pub fn get(&self, x: usize, y: i32, z: usize, min_y: i32) -> Option<u16> {
        let offset = usize::try_from(y.checked_sub(min_y)?).ok()?;
        let section = self.sections.get(offset / 16)?;
        (x < 16 && z < 16).then(|| section.get(x, offset % 16, z))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn column(fill: impl Fn(usize) -> u16, sections: usize) -> ChunkColumn {
        ChunkColumn {
            x: -3,
            z: 7,
            heightmaps: vec![0],
            sections: (0..sections)
                .map(|s| {
                    let mut states = Box::new([0u16; VOLUME]);
                    for (i, cell) in states.iter_mut().enumerate() {
                        *cell = fill(s * VOLUME + i);
                    }
                    Section {
                        non_air: 0,
                        fluids: 0,
                        states,
                        direct: None,
                        biomes: vec![0, 1],
                    }
                })
                .collect(),
            tail: vec![0, 0, 0, 0, 0, 0, 0, 0],
        }
    }

    #[test]
    fn columns_round_trip_through_every_palette_width() {
        for (distinct, sections) in [(1u16, 2), (5, 1), (17, 3), (300, 1)] {
            let original = column(|i| (i % usize::from(distinct)) as u16 * 3, sections);
            let bytes = original.encode().unwrap();
            let mut decoded = ChunkColumn::decode(&bytes).unwrap();
            for section in &mut decoded.sections {
                section.direct = None;
            }
            let mut expected = original.clone();
            for section in &mut expected.sections {
                section.direct = None;
            }
            assert_eq!(decoded, expected);
            let top = i32::try_from(sections * 16).unwrap() - 65;
            assert_eq!(
                decoded.get(15, top, 2, -64),
                Some(expected.sections[sections - 1].get(15, 15, 2))
            );
            assert_eq!(decoded.get(0, top + 1, 0, -64), None);
        }
        assert!(ChunkColumn::decode(&[0; 7]).is_err());
    }

    #[test]
    fn updates_round_trip_with_negative_coordinates() {
        for position in [[-1, -64, -1], [30_000, 319, -17], [0, 0, 0]] {
            let bytes = encode_block_update(position, 1234).unwrap();
            assert_eq!(decode_block_update(&bytes).unwrap(), (position, 1234));
        }
        let updates = vec![([-16, -64, 31], 7), ([-1, -49, 16], 9000)];
        let bytes = encode_section_update(&updates).unwrap();
        assert_eq!(decode_section_update(&bytes).unwrap(), updates);
        assert!(encode_section_update(&[([0, 0, 0], 1), ([16, 0, 0], 1)]).is_err());
    }

    #[test]
    fn set_tracks_non_air_counts() {
        let mut section = column(|_| 0, 1).sections.remove(0);
        section.set(1, 2, 3, 5, |s| s == 0);
        assert_eq!((section.non_air, section.get(1, 2, 3)), (1, 5));
        section.set(1, 2, 3, 0, |s| s == 0);
        assert_eq!(section.non_air, 0);
        assert_eq!(section.palette(), vec![0]);
    }
}
