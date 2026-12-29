//! A flooded mine under the village. The cut reveals bands of rock,
//! then the tops of the crystals, and finally the stairs to the pool.

use super::*;

const BASALT: Block = Block::solid([BLUE_1, BLUE_2, INDIGO_1, INDIGO_3, INDIGO_5, INDIGO_8]);
const SHALE: Block = Block::solid([BLUE_1, INDIGO_1, INDIGO_5, INDIGO_8, INDIGO_11, INDIGO_14]);
const VEIN: Block = Block::solid([INDIGO_1, INDIGO_5, VIOLET_2, VIOLET_8, VIOLET_14, VIOLET_17]);
const AZURE: Block = Block::water([BLUE_4, BLUE_7, BLUE_8, BLUE_11, BLUE_14, SKY_6]);
const GLASS: Block = Block::solid([
    INDIGO_5,
    BLUE_13,
    BLUE_18,
    SKY_9 | GLOW,
    SKY_10 | GLOW,
    WHITE_3 | GLOW,
]);

pub(super) fn strata(x: i32, y: i32, z: i32, seam: i32) -> Block {
    // Faults continue through adjacent layers. Where the ridge splits,
    // a narrow vein lies between the two broader bands.
    let ridge = (x - 23).abs() + (z - 22).abs() / 2 + seam / 4;
    match (ridge + y / 3) % 12 {
        0..=2 => BASALT,
        3 | 11 => SHALE,
        4 if seam <= 3 => VEIN,
        _ => ROCK,
    }
}

pub(super) fn carve(g: &mut Grid) {
    for z in 12..44 {
        for x in 10..36 {
            let dx = (x - 22_i32).abs();
            let dz = (z - 24_i32).abs();
            let tunnel = (x - 17_i32).abs();
            let hall = dx.max(dz) <= 10 && dx + dz <= 16;
            if !hall && !(z > 25 && tunnel <= 4) {
                continue;
            }
            let roof = if z > 32 { 11 - tunnel / 2 } else { 10 };
            let floor = match z {
                34.. => 6,
                31.. => 5,
                28.. => 4,
                _ => 3,
            };
            for y in floor..=roof {
                g.set([x, y, z], AIR);
            }
            if g.get([x, 13, z]) != AIR {
                let stone = if dx <= 5 && (18..=27).contains(&z) {
                    if dx < 4 && dz < 4 { AZURE } else { WATER }
                } else if (x + z / 3) % 4 == 0 {
                    ROCK
                } else {
                    BASALT
                };
                g.set([x, floor, z], stone);
            }
        }
    }

    // Struts, caps and brass lamps at the mouth, with the old timber
    // walkway stepping down to a landing between the crystals.
    for z in 26..=39 {
        let y = if z >= 34 {
            6
        } else if z >= 31 {
            5
        } else {
            4
        };
        let plank = if z % 3 == 2 { TIMBER } else { PLANK };
        fill(g, [16, y, z], [3, 1, 1], plank);
    }
    for x in [15, 19] {
        fill(g, [x, 7, 37], [1, 4, 1], TIMBER);
        for z in [29, 34] {
            let y = if z == 29 { 5 } else { 7 };
            g.set([x, y, z], TIMBER);
            g.set([x, y + 1, z], FIRE);
            g.lamp([x as f32 + 0.5, y as f32 + 1.5, z as f32 + 0.5], 5.);
        }
    }
    fill(g, [14, 11, 37], [7, 1, 1], TIMBER);
    // Gold-banded coffer on the dry east shelf.
    fill(g, [26, 5, 29], [4, 1, 2], TIMBER);
    fill(g, [26, 6, 29], [4, 1, 2], COPPER);
    for x in [26, 29] {
        fill(g, [x, 6, 29], [1, 1, 2], BRASS);
    }
    g.set([27, 6, 31], FIRE);

    for (x, y, z, h, blue) in [
        (14, 7, 36, 3, true),
        (20, 7, 38, 3, false),
        (16, 5, 30, 2, false),
        (14, 4, 21, 4, true),
        (18, 4, 17, 5, false),
        (21, 4, 18, 2, true),
        (26, 4, 16, 3, true),
        (29, 4, 21, 5, false),
        (30, 4, 25, 3, true),
        (22, 5, 30, 3, false),
        (23, 4, 24, 3, true),
    ] {
        let (stem, tip) = if blue {
            (COBALT, GLASS)
        } else {
            (VEIN, AMETHYST)
        };
        fill(g, [x, y, z], [2, h - 1, 2], stem);
        fill(g, [x, y, z], [1, h, 1], tip);
        fill(g, [x + 1, y + h - 2, z], [1, 1, 2], tip);
        g.set([x - 1, y, z + 1], tip);
        g.lamp([x as f32 + 0.5, (y + h) as f32, z as f32 + 0.5], 4.);
    }
}
