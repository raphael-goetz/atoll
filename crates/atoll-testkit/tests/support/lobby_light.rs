//! Independent check of the fixture's Java LEVEL_CHUNK_WITH_LIGHT payload.
//! See vendor/pumpkin/crates/pumpkin-core/src/net/java/chunk_data/level_chunk.rs
//! and vendor/pumpkin/crates/pumpkin-protocol/src/codec/bit_set.rs.

use atoll_wire::{PROTOCOL_VERSION, WireError, read_varint};

const _: () = assert!(PROTOCOL_VERSION == 779);
const INVALID: WireError = WireError::Invalid("invalid overworld chunk fixture");

fn bytes<'a>(input: &mut &'a [u8], width: usize) -> Result<&'a [u8], WireError> {
    let count = usize::try_from(read_varint(input)?).map_err(|_| INVALID)?;
    input
        .split_off(..count.checked_mul(width).ok_or(INVALID)?)
        .ok_or(INVALID)
}

// Since 26.3 the mask is a trimmed little-endian byte array. An overworld
// has 24 sections plus the two padding sections immediately below and above.
fn mask(input: &mut &[u8]) -> Result<u32, WireError> {
    let data = bytes(input, 1)?;
    let mut word = [0; 4];
    word.get_mut(..data.len())
        .ok_or(INVALID)?
        .copy_from_slice(data);
    let bits = u32::from_le_bytes(word);
    (bits < 1 << 26).then_some(bits).ok_or(INVALID)
}

/// Read sky and block light at an absolute position in the flat bot fixture.
pub(super) fn light(mut packet: &[u8], [x, y, z]: [i32; 3]) -> Result<(u8, u8), WireError> {
    if read_varint(&mut packet)? != 47 || !(-64..320).contains(&y) {
        return Err(INVALID);
    }
    for coordinate in [x, z] {
        if packet.split_off(..4) != Some(coordinate.div_euclid(16).to_be_bytes().as_slice()) {
            return Err(INVALID);
        }
    }
    if read_varint(&mut packet)? != 3 {
        return Err(INVALID);
    }
    for _ in 0..3 {
        read_varint(&mut packet)?; // heightmap type
        bytes(&mut packet, 8)?;
    }
    bytes(&mut packet, 1)?; // palettes and section data
    if read_varint(&mut packet)? != 0 {
        return Err(WireError::Invalid("fixture should have no block entities"));
    }

    let sky = mask(&mut packet)?;
    let block = mask(&mut packet)?;
    let empty_sky = mask(&mut packet)?;
    let empty_block = mask(&mut packet)?;
    let bit = 1_u32 << ((y + 64) / 16 + 1);
    let index = (((y & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize;
    let mut layer = |data: u32, empty: u32, default: u8| {
        if data & empty != 0 || read_varint(&mut packet)? != data.count_ones() as i32 {
            return Err(INVALID);
        }
        let mut value = if empty & bit != 0 { 0 } else { default };
        let target = (data & (bit - 1)).count_ones();
        for i in 0..data.count_ones() {
            let array = bytes(&mut packet, 1)?;
            if array.len() != 2048 {
                return Err(INVALID);
            }
            if data & bit != 0 && i == target {
                value = (array[index / 2] >> ((index & 1) * 4)) & 15;
            }
        }
        Ok(value)
    };
    // Above the highest sky layer the Java client assumes open sky.
    let levels = (layer(sky, empty_sky, 15)?, layer(block, empty_block, 0)?);
    packet.is_empty().then_some(levels).ok_or(INVALID)
}
