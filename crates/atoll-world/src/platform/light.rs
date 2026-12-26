//! Resolve each distinct authored state once, including switches and candle
//! counts. The daylight baker then uses only palette indices per cell.

use std::collections::BTreeMap;

use super::{BlockState, ChunkLight, Section, daylight};
use crate::blocks;

pub(super) fn bake(
    chunks: &BTreeMap<[i32; 2], BTreeMap<i32, Section>>,
    states: &[BlockState],
) -> BTreeMap<[i32; 2], ChunkLight> {
    let light: Vec<_> = states
        .iter()
        .map(|state| {
            blocks::block(&state.name)
                .map(|block| block.light(|key| state.properties.get(key).map(String::as_str)))
                .unwrap_or_default()
        })
        .collect();
    daylight::bake(chunks, |&id| light[usize::from(id)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::parse_state;

    #[test]
    fn light_crosses_a_seam_and_glass_but_stops_at_stone() {
        let states = [
            "minecraft:air",
            "minecraft:orange_candle[candles=2,lit=true]",
            "minecraft:glass",
            "minecraft:stone",
            "minecraft:soul_lantern",
        ]
        .map(|s| parse_state(s).unwrap());
        let mut west = Box::new([0; 4096]);
        let mut east = Box::new([0; 4096]);
        let row = 8 * 256 + 8 * 16;
        west[row + 15] = 1;
        west[15 * 256 + 1] = 4;
        east[row] = 2;
        for i in (1..4096).step_by(16) {
            east[i] = 3;
        }
        let chunks = BTreeMap::from([
            ([-1, 0], BTreeMap::from([(3, west)])),
            ([0, 0], BTreeMap::from([(3, east)])),
        ]);
        let lights = bake(&chunks, &states);
        assert_eq!(lights[&[-1, 0]].block[&3][row / 2 + 7], 0x65);
        assert_eq!(lights[&[0, 0]].block[&3][row / 2], 0x05);
        assert_eq!(lights[&[0, 0]].block[&3][row / 2 + 1], 0);
        // The extra empty section over the top of the build receives light.
        assert_eq!(lights[&[-1, 0]].block[&4][0], 0x98);
    }
}
