//! Initial block light for authored platforms. Bake only the sections the
//! writer saves. This does not model skylight, moving lights or face shapes.

use super::{BTreeMap, BlockState, Section};

pub(super) type ChunkLight = BTreeMap<i32, Box<[u8; 2048]>>;

// Higher than any light level, so a wave never enters an opaque cell.
// The low nibble written to disk is zero.
const OPAQUE: u8 = 16;

fn initial(state: &BlockState) -> u8 {
    let Some(name) = state.name.strip_prefix("minecraft:") else {
        return OPAQUE;
    };
    let lit = state.properties.get("lit").is_some_and(|v| v == "true");
    match name {
        "lantern" => 15,
        "soul_lantern" => 10,
        "redstone_lamp" if lit => 15,
        "air" | "glass" | "glass_pane" | "iron_bars" | "iron_chain" => 0,
        _ if name == "candle" || name.ends_with("_candle") => {
            if !lit {
                return 0;
            }
            match state.properties.get("candles").map(String::as_str) {
                Some("4") => 12,
                Some("3") => 9,
                Some("2") => 6,
                _ => 3,
            }
        }
        _ if name.ends_with("_stained_glass")
            || name.ends_with("_stained_glass_pane")
            || name.ends_with("_fence")
            || name.ends_with("_carpet") =>
        {
            0
        }
        _ if name.ends_with("_door")
            && state.properties.get("open").is_some_and(|v| v == "true") =>
        {
            0
        }
        _ => OPAQUE,
    }
}

struct Field {
    cells: Box<[u8; 4096]>,
    // One bit per wave visiting this section. No queue of individual blocks,
    // even for a platform filled entirely with emitters.
    levels: u16,
}

impl Field {
    fn empty() -> Self {
        Self {
            cells: Box::new([0; 4096]),
            levels: 0,
        }
    }

    fn raise(&mut self, at: usize, level: u8) {
        if self.cells[at] < level {
            self.cells[at] = level;
            if level != OPAQUE {
                self.levels |= 1 << level;
            }
        }
    }
}

pub(super) fn bake(
    chunks: &BTreeMap<[i32; 2], BTreeMap<i32, Section>>,
    states: &[BlockState],
) -> BTreeMap<[i32; 2], ChunkLight> {
    let mut palette = [OPAQUE; 256];
    for (light, state) in palette.iter_mut().zip(states) {
        *light = initial(state);
    }
    let mut output = BTreeMap::<[i32; 2], ChunkLight>::new();
    if !palette.iter().any(|v| (1..=15).contains(v)) {
        return output;
    }

    let mut fields = BTreeMap::new();
    for (&[x, z], sections) in chunks {
        for (&y, blocks) in sections {
            let mut field = Field::empty();
            for (at, &id) in blocks.iter().enumerate() {
                field.raise(at, palette[usize::from(id)]);
            }
            fields.insert([x, y, z], field);
        }
        if let Some((&top, _)) = sections.last_key_value() {
            fields.insert([x, top + 1, z], Field::empty());
        }
    }

    // Process strongest first. Every update is one level weaker and will
    // be picked up on a later pass, including across chunk boundaries.
    let keys: Vec<_> = fields.keys().copied().collect();
    for level in (2..=15).rev() {
        for &key in &keys {
            let field = &fields[&key];
            if field.levels & (1 << level) == 0 {
                continue;
            }
            let cells = *field.cells;
            for (at, &value) in cells.iter().enumerate() {
                if value == level {
                    spread(&mut fields, key, at as i32, level - 1);
                }
            }
        }
    }
    for ([x, y, z], field) in fields {
        if field.levels != 0 {
            let mut bytes = Box::new([0; 2048]);
            for (byte, &[low, high]) in bytes.iter_mut().zip(field.cells.as_chunks::<2>().0) {
                *byte = (low & 15) | ((high & 15) << 4);
            }
            output.entry([x, z]).or_default().insert(y, bytes);
        }
    }
    output
}

fn spread(fields: &mut BTreeMap<[i32; 3], Field>, [cx, cy, cz]: [i32; 3], at: i32, light: u8) {
    let [x, y, z] = [at % 16, at / 256, at / 16 % 16];
    for [a, b, c] in [
        [x - 1, y, z],
        [x + 1, y, z],
        [x, y - 1, z],
        [x, y + 1, z],
        [x, y, z - 1],
        [x, y, z + 1],
    ] {
        let key = [
            cx + a.div_euclid(16),
            cy + b.div_euclid(16),
            cz + c.div_euclid(16),
        ];
        if let Some(field) = fields.get_mut(&key) {
            let i = b.rem_euclid(16) * 256 + c.rem_euclid(16) * 16 + a.rem_euclid(16);
            field.raise(i as usize, light);
        }
    }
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
        assert_eq!(lights[&[-1, 0]][&3][row / 2 + 7], 0x65);
        assert_eq!(lights[&[0, 0]][&3][row / 2], 0x05);
        assert_eq!(lights[&[0, 0]][&3][row / 2 + 1], 0);
        // The extra empty section over the top of the build receives light.
        assert_eq!(lights[&[-1, 0]][&4][0], 0x98);
    }
}
