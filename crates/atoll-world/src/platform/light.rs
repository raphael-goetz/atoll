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
    fn two_slabs_can_seal_both_light_layers_together() {
        let states = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:torch",
            "minecraft:oak_slab[type=bottom]",
            "minecraft:oak_slab[type=top]",
        ]
        .map(|s| parse_state(s).unwrap());
        // Two tunnels. A torch and an opening in the roof at the west
        // end of each feed the light that tries to cross the seam.
        let mut west = Box::new([1; 4096]);
        let mut east = Box::new([1; 4096]);
        for (z, slab) in [(7, 3), (9, 4)] {
            for y in 8..16 {
                west[y * 256 + z * 16 + 14] = 0;
            }
            west[8 * 256 + z * 16 + 14] = 2;
            west[8 * 256 + z * 16 + 15] = 3;
            east[8 * 256 + z * 16] = slab;
        }
        let chunks = BTreeMap::from([
            ([-1, 0], BTreeMap::from([(3, west)])),
            ([0, 0], BTreeMap::from([(3, east)])),
        ]);
        let lights = bake(&chunks, &states);
        let east = &lights[&[0, 0]];
        let at = |z: usize| (8 * 256 + z * 16) / 2;
        assert_eq!(east.sky[&3][at(7)], 13);
        assert_eq!(east.block[&3][at(7)], 12);
        assert_eq!(east.sky[&3][at(9)], 0);
        assert_eq!(east.block[&3][at(9)], 0);
    }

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
