//! Sky and block light of an authored world, as the engine stores it. With
//! complete light in every chunk nothing computes it again, neither in Build
//! nor in a match, so one part of a map never looks different from the next.

use std::collections::BTreeMap;

use crate::blocks::Light;

/// Lowest section of the world.
pub(crate) const BOTTOM: i32 = -4;
/// Highest section of the world.
pub(crate) const TOP: i32 = 19;
const OPEN_SKY: u8 = 15;

type Array = Box<[u8; 2048]>;

/// Light arrays of one chunk by section height.
#[derive(Default)]
pub(crate) struct ChunkLight {
    pub(crate) block: BTreeMap<i32, Array>,
    /// Everything above the highest array is open sky. A missing one below it
    /// is dark.
    pub(crate) sky: BTreeMap<i32, Array>,
}

impl ChunkLight {
    /// A chunk without blocks far from all others.
    pub(super) fn open() -> Self {
        Self {
            block: BTreeMap::new(),
            sky: BTreeMap::from([(BOTTOM, Box::new([0xff; 2048]))]),
        }
    }
}

/// Every cell of the built chunks and of one chunk around them, which is as
/// far as light reaches.
struct Grid {
    /// Lowest corner in chunks and sections, in the order y, z, x.
    low: [i32; 3],
    /// Cells per axis, in the same order.
    size: [usize; 3],
    kinds: Vec<Light>,
    /// Position in `kinds` for each cell.
    cells: Vec<u16>,
}

impl Grid {
    fn at(&self, y: usize, z: usize, x: usize) -> usize {
        (y * self.size[1] + z) * self.size[2] + x
    }

    fn light(&self, at: usize) -> Light {
        self.kinds[usize::from(self.cells[at])]
    }

    /// The cell next to `at`, in the order down, up, north, south, west, east.
    fn next(&self, at: usize, side: usize) -> Option<usize> {
        let [height, depth, width] = self.size;
        let (stride, position, length) = match side / 2 {
            0 => (depth * width, at / (depth * width), height),
            1 => (width, at / width % depth, depth),
            _ => (1, at % width, width),
        };
        if side.is_multiple_of(2) {
            (position > 0).then(|| at - stride)
        } else {
            (position + 1 < length).then(|| at + stride)
        }
    }

    /// Whether the faces between two neighbors stop all light.
    fn closed(&self, from: usize, side: usize, to: usize) -> bool {
        self.light(from).closed(side, self.light(to))
    }

    /// Let the light in `levels` spread, strongest first.
    fn spread(&self, levels: &mut [u8], mut waves: [Vec<usize>; 16]) {
        for level in (2..=15).rev() {
            for at in std::mem::take(&mut waves[level]) {
                if usize::from(levels[at]) != level {
                    continue;
                }
                for side in 0..6 {
                    let Some(to) = self.next(at, side) else {
                        continue;
                    };
                    let rest = levels[at].saturating_sub(self.light(to).opacity.max(1));
                    if rest > levels[to] && !self.closed(at, side, to) {
                        levels[to] = rest;
                        waves[usize::from(rest)].push(to);
                    }
                }
            }
        }
    }

    fn block_light(&self) -> Vec<u8> {
        let mut levels = vec![0; self.cells.len()];
        let mut waves: [Vec<usize>; 16] = Default::default();
        if self.kinds.iter().any(|kind| kind.luminance > 0) {
            for (at, level) in levels.iter_mut().enumerate() {
                *level = self.light(at).luminance.min(15);
                if *level > 1 {
                    waves[usize::from(*level)].push(at);
                }
            }
        }
        self.spread(&mut levels, waves);
        levels
    }

    fn sky_light(&self) -> Vec<u8> {
        let mut levels = vec![0; self.cells.len()];
        let mut waves: [Vec<usize>; 16] = Default::default();
        let [height, depth, width] = self.size;
        // Straight down the light does not fade until something is in its way.
        for z in 0..depth {
            for x in 0..width {
                let mut above = Light::default();
                for y in (0..height).rev() {
                    let at = self.at(y, z, x);
                    let cell = self.light(at);
                    if above.closed(0, cell) {
                        break;
                    }
                    if cell.opacity > 0 {
                        // At the world ceiling no cell above is in the grid
                        // to send attenuated sky through leaves or water.
                        if y == height - 1 {
                            let level = OPEN_SKY.saturating_sub(cell.opacity);
                            levels[at] = level;
                            if level > 1 {
                                waves[usize::from(level)].push(at);
                            }
                        }
                        break;
                    }
                    levels[at] = OPEN_SKY;
                    above = cell;
                }
            }
        }
        for at in 0..levels.len() {
            let edge = |side| {
                self.next(at, side)
                    .is_some_and(|next| levels[next] != OPEN_SKY)
            };
            if levels[at] == OPEN_SKY && (0..6).any(edge) {
                waves[usize::from(OPEN_SKY)].push(at);
            }
        }
        self.spread(&mut levels, waves);
        levels
    }

    /// Two samples per byte for one section, low nibble first.
    fn array(&self, levels: &[u8], [x, y, z]: [i32; 3]) -> Array {
        let corner = [y - self.low[0], z - self.low[1], x - self.low[2]].map(|v| v as usize * 16);
        let mut bytes = Box::new([0; 2048]);
        for i in 0..4096 {
            let at = self.at(
                corner[0] + i / 256,
                corner[1] + i / 16 % 16,
                corner[2] + i % 16,
            );
            bytes[i / 2] |= levels[at] << (4 * (i % 2));
        }
        bytes
    }
}

/// Light of the built chunks and those next to them. All others have an open
/// sky, see [`ChunkLight::open`].
pub(super) fn bake<T>(
    chunks: &BTreeMap<[i32; 2], BTreeMap<i32, Box<[T; 4096]>>>,
    light: impl Fn(&T) -> Light,
) -> BTreeMap<[i32; 2], ChunkLight> {
    let keys = |axis: usize| chunks.keys().map(move |key| key[axis]);
    let (Some(west), Some(east), Some(north), Some(south)) =
        (keys(0).min(), keys(0).max(), keys(1).min(), keys(1).max())
    else {
        return BTreeMap::new();
    };
    let highest = chunks
        .values()
        .filter_map(|sections| sections.keys().next_back())
        .max()
        .map_or(BOTTOM, |y| (y + 1).min(TOP));
    let low = [BOTTOM, north - 1, west - 1];
    let size = [highest - BOTTOM + 1, south - north + 3, east - west + 3].map(|n| n as usize * 16);
    let mut grid = Grid {
        low,
        size,
        kinds: vec![Light::default()],
        cells: vec![0; size.iter().product()],
    };
    for (&[x, z], sections) in chunks {
        for (&y, blocks) in sections {
            let corner = [y - low[0], z - low[1], x - low[2]].map(|v| v as usize * 16);
            for (i, block) in blocks.iter().enumerate() {
                let kind = light(block);
                let index = grid
                    .kinds
                    .iter()
                    .position(|known| *known == kind)
                    .unwrap_or_else(|| {
                        grid.kinds.push(kind);
                        grid.kinds.len() - 1
                    });
                let at = grid.at(
                    corner[0] + i / 256,
                    corner[1] + i / 16 % 16,
                    corner[2] + i % 16,
                );
                // There are far fewer kinds of light than block states.
                grid.cells[at] = index as u16;
            }
        }
    }
    let (block, sky) = (grid.block_light(), grid.sky_light());
    let mut baked = BTreeMap::new();
    for x in west - 1..=east + 1 {
        for z in north - 1..=south + 1 {
            let mut chunk = ChunkLight::default();
            for y in (BOTTOM..=highest).rev() {
                let levels = grid.array(&block, [x, y, z]);
                if levels.iter().any(|&byte| byte != 0) {
                    chunk.block.insert(y, levels);
                }
                let levels = grid.array(&sky, [x, y, z]);
                let store = if chunk.sky.is_empty() {
                    y == BOTTOM || levels.iter().any(|&byte| byte != 0xff)
                } else {
                    levels.iter().any(|&byte| byte != 0)
                };
                if store {
                    chunk.sky.insert(y, levels);
                }
            }
            baked.insert([x, z], chunk);
        }
    }
    baked
}

#[cfg(test)]
mod tests {
    use super::*;

    const STONE: Light = Light {
        opacity: 15,
        luminance: 0,
        faces: [0; 6],
    };

    /// Level at a block of the baked chunks, as the engine reads it back.
    fn level(baked: &BTreeMap<[i32; 2], ChunkLight>, sky: bool, [x, y, z]: [i32; 3]) -> u8 {
        let chunk = &baked[&[x.div_euclid(16), z.div_euclid(16)]];
        let arrays = if sky { &chunk.sky } else { &chunk.block };
        let section = y.div_euclid(16);
        let Some(bytes) = arrays.get(&section) else {
            let above = arrays.keys().next_back().is_none_or(|top| section > *top);
            return if sky && above { 15 } else { 0 };
        };
        let at = (y.rem_euclid(16) * 256 + z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize;
        (bytes[at / 2] >> (4 * (at % 2))) & 15
    }

    fn built(blocks: &[([i32; 3], Light)]) -> BTreeMap<[i32; 2], ChunkLight> {
        let mut chunks = BTreeMap::<_, BTreeMap<i32, Box<[Light; 4096]>>>::new();
        for ([x, y, z], light) in blocks {
            let section = chunks
                .entry([x.div_euclid(16), z.div_euclid(16)])
                .or_default()
                .entry(y.div_euclid(16))
                .or_insert_with(|| Box::new([Light::default(); 4096]));
            let at = y.rem_euclid(16) * 256 + z.rem_euclid(16) * 16 + x.rem_euclid(16);
            section[at as usize] = *light;
        }
        bake(&chunks, |light| *light)
    }

    #[test]
    fn a_roof_shades_what_is_below_across_chunk_borders() {
        let mut roof = Vec::new();
        for x in -4..=4 {
            for z in 4..=12 {
                roof.push(([x, 70, z], STONE));
            }
        }
        let baked = built(&roof);
        // Above, inside and right below the roof, then at its rim.
        assert_eq!(level(&baked, true, [0, 71, 8]), 15);
        assert_eq!(level(&baked, true, [0, 70, 8]), 0);
        assert_eq!(level(&baked, true, [0, 69, 8]), 10);
        assert_eq!(level(&baked, true, [-4, 69, 8]), 14);
        assert_eq!(level(&baked, true, [-5, 69, 8]), 15);
        assert_eq!(level(&baked, true, [0, -64, 8]), 10);
        // The chunks next to the built ones are part of the result.
        assert_eq!(level(&baked, true, [-17, 0, -1]), 15);
        assert!(baked.values().all(|chunk| chunk.block.is_empty()));
    }

    #[test]
    fn sky_at_the_world_ceiling_respects_closed_faces_and_opacity() {
        let slab = Light {
            faces: [0, 1, 0, 0, 0, 0],
            ..Light::default()
        };
        let leaf = Light {
            opacity: 1,
            ..Light::default()
        };
        let mut cells = vec![([0, 319, 0], slab)];
        for x in 3..=7 {
            for z in 3..=7 {
                cells.push(([x, 319, z], leaf));
            }
        }
        let baked = built(&cells);
        assert_eq!(level(&baked, true, [0, 319, 0]), 14);
        assert_eq!(level(&baked, true, [1, 319, 0]), 15);
        assert_eq!(level(&baked, true, [5, 319, 5]), 14);
        assert_eq!(level(&baked, true, [5, 318, 5]), 13);
    }

    #[test]
    fn a_lamp_fades_with_distance_and_stops_at_solid_blocks_and_closed_faces() {
        let lamp = Light {
            luminance: 14,
            ..Light::default()
        };
        let slab = Light {
            faces: [1, 0, 0, 0, 0, 0],
            ..Light::default()
        };
        let baked = built(&[
            ([15, 64, 0], lamp),
            ([15, 65, 0], slab),
            ([14, 64, 0], STONE),
        ]);
        assert_eq!(level(&baked, false, [15, 64, 0]), 14);
        assert_eq!(level(&baked, false, [16, 64, 0]), 13);
        assert_eq!(level(&baked, false, [25, 64, 0]), 4);
        assert_eq!(level(&baked, false, [14, 64, 0]), 0);
        // Around the closed bottom of the slab instead of through it.
        assert_eq!(level(&baked, false, [15, 65, 0]), 11);
        assert_eq!(level(&baked, false, [15, 63, 0]), 13);
    }
}
