//! Miniature harbour. A common street level lets one horizontal slice
//! open all four houses, even on opposite sides of the canal.

mod cave;
mod houses;
mod shore;
mod tiles;

use atoll_tide::{
    GLOW,
    ink::*,
    voxel::{Block, Grid, Model},
};

pub(super) const LANTERN: [f32; 3] = [17.5, 33.5, 13.5];
pub(super) const PORTAL: [f32; 3] = [30.5, 18.5, 11.5];
pub(super) const POSTS: [(i32, i32); 8] = [
    (12, 29),
    (21, 31),
    (30, 28),
    (32, 14),
    (26, 19),
    (36, 27),
    (30, 37),
    (18, 21),
];

const AIR: Block = Block::AIR;
const ROCK: Block = Block::solid([BLUE_1, INDIGO_1, INDIGO_5, INDIGO_7, VIOLET_8, VIOLET_14])
    .painted(&tiles::BRICK);
const SLATE: Block = Block::solid([INDIGO_1, BLUE_9, INDIGO_11, INDIGO_14, VIOLET_17, VIOLET_19])
    .painted(&tiles::BRICK);
const STONE: Block =
    Block::solid([VIOLET_2, VIOLET_6, VIOLET_11, STONE_5, PINK_10, WOOD_6]).painted(&tiles::BRICK);
const CHALK: Block =
    Block::solid([INDIGO_7, VIOLET_14, VIOLET_18, WOOD_7, SAND_2, WHITE_2]).painted(&tiles::BRICK);
const TILE: Block =
    Block::solid([MAGENTA_1, RED_1, RED_2, RED_4, RED_6, ORANGE_3]).painted(&tiles::PLANK);
const COBALT: Block =
    Block::solid([INDIGO_1, BLUE_4, BLUE_10, BLUE_13, BLUE_18, SKY_8]).painted(&tiles::BRICK);
const PEACOCK: Block =
    Block::solid([BLUE_5, SKY_1, SKY_3, SKY_5, TEAL_1, TEAL_2]).painted(&tiles::PLANK);
const TIMBER: Block =
    Block::solid([MAGENTA_1, RED_1, WOOD_2, WOOD_3, WOOD_4, WOOD_8]).painted(&tiles::LOG);
const PLANK: Block =
    Block::solid([RED_1, WOOD_2, WOOD_3, WOOD_4, WOOD_5, WOOD_6]).painted(&tiles::PLANK);
const COPPER: Block =
    Block::solid([PINK_1, RED_1, ORANGE_1, ORANGE_2, ORANGE_3, GOLD_2]).painted(&tiles::PLANK);
const BRASS: Block = Block::solid([RED_1, ORANGE_1, ORANGE_3, GOLD_1, GOLD_2, GOLD_3]);
const GRASS: Block =
    Block::solid([SKY_1, LEAF_1, LEAF_3, LEAF_4, LEAF_6, LEAF_7]).painted(&tiles::SOD);
const FIR: Block =
    Block::solid([BLUE_5, SKY_1, STONE_3, LEAF_1, TEAL_1, LEAF_7]).painted(&tiles::LEAVES);
const LEAVES: Block =
    Block::solid([SKY_1, STONE_3, LEAF_1, LEAF_3, LEAF_4, LEAF_7]).painted(&tiles::LEAVES);
const BLOSSOM: Block =
    Block::solid([PINK_1, PINK_3, RED_6, RED_8, RED_10, PINK_11]).painted(&tiles::LEAVES);
const WATER: Block = Block::water([BLUE_10, BLUE_14, SKY_4, SKY_6, SKY_9, SKY_10]);
const FIRE: Block = Block::solid([
    ORANGE_2 | GLOW,
    ORANGE_3 | GLOW,
    GOLD_1 | GLOW,
    GOLD_2 | GLOW,
    GOLD_3 | GLOW,
    WHITE_2 | GLOW,
]);
const WINDOW: Block = Block::solid([
    ORANGE_3 | GLOW,
    GOLD_1 | GLOW,
    GOLD_2 | GLOW,
    GOLD_3 | GLOW,
    WHITE_2 | GLOW,
    WHITE_3 | GLOW,
])
.painted(&tiles::PANE);
const ICE: Block = Block::solid([
    BLUE_12,
    BLUE_15,
    BLUE_18 | GLOW,
    SKY_9 | GLOW,
    SKY_10 | GLOW,
    WHITE_3 | GLOW,
]);
const AMETHYST: Block = Block::solid([
    INDIGO_9,
    VIOLET_9,
    VIOLET_13 | GLOW,
    MAGENTA_6 | GLOW,
    VIOLET_19 | GLOW,
    WHITE_1 | GLOW,
]);

pub(super) fn village() -> Model {
    let mut g = Grid::new([50, 40, 50]);
    shore::coast(&mut g);
    cave::carve(&mut g);
    shore::river(&mut g);
    shore::pier(&mut g);
    lighthouse(&mut g);
    gate(&mut g);
    houses::street(&mut g);
    gardens(&mut g);
    g.bake()
}

fn fill(g: &mut Grid, [x, y, z]: [i32; 3], [w, h, d]: [i32; 3], block: Block) {
    for dy in 0..h {
        for dz in 0..d {
            for dx in 0..w {
                g.set([x + dx, y + dy, z + dz], block);
            }
        }
    }
}

fn lighthouse(g: &mut Grid) {
    // Stepped white tower, lapis bands, catwalk and brass weather vane.
    for y in 13..=38 {
        let (r, block): (i32, Block) = match y {
            13..=14 => (4, SLATE),
            15..=17 => (3, CHALK),
            18..=20 => (3, COBALT),
            21..=23 => (3, CHALK),
            24..=26 => (2, COBALT),
            27..=29 => (2, CHALK),
            30 => (3, TIMBER),
            31 => (4, SLATE),
            32..=34 => (2, FIRE),
            35 => (3, COBALT),
            36 => (2, COBALT),
            37 => (1, COBALT),
            _ => (0, BRASS),
        };
        for x in -r..=r {
            for z in -r..=r {
                let corner = x.abs() == r && z.abs() == r;
                let support = (32..=34).contains(&y) && corner;
                let p = [17 + x, y, 13 + z];
                if !(15..=29).contains(&y) || x.abs().max(z.abs()) == r {
                    g.set(p, if support { TIMBER } else { block });
                }
                if y == 31 && corner {
                    g.set([17 + x, 32, 13 + z], BRASS);
                }
            }
        }
    }
    // Spiral steps and an open stairwell behind the slit windows.
    let spiral = [
        (-1, 1),
        (0, 1),
        (1, 1),
        (1, 0),
        (1, -1),
        (0, -1),
        (-1, -1),
        (-1, 0),
    ];
    for (i, &(dx, dz)) in spiral.iter().cycle().take(15).enumerate() {
        g.set([17 + dx, 15 + i as i32, 13 + dz], PLANK);
    }
    fill(g, [17, 15, 13], [1, 15, 1], TIMBER);
    for [dx, dz] in [[1, 0], [0, 1], [-1, 0], [0, -1]] {
        for y in [16, 22, 28] {
            let r = if y > 23 { 2 } else { 3 };
            let pane = if y == 16 && dz == 1 { TIMBER } else { WINDOW };
            fill(g, [17 + r * dx, y - 1, 13 + r * dz], [1, 2, 1], pane);
            g.set([17 + (r + 1) * dx, y - 2, 13 + (r + 1) * dz], SLATE);
        }
    }
    g.lamp(LANTERN, 5.);
    for i in 0..4 {
        fill(g, [16, 14, 17 + i], [3, 1, 1], STONE);
    }
}

fn gate(g: &mut Grid) {
    for x in -5_i32..=5 {
        let arch = 23 - (x.abs() - 2).max(0);
        let edge = x.abs() >= 4;
        for y in 14..=arch {
            if edge || y >= arch - 1 {
                let stone = if y == 14 || y == 19 { SLATE } else { ROCK };
                fill(g, [30 + x, y, 10], [1, 1, 3], stone);
            } else {
                let edge = x.abs() == 3 || y == arch - 2;
                g.set([30 + x, y, 11], if edge { ICE } else { COBALT });
            }
        }
    }
    for x in [25, 34] {
        fill(g, [x, 21, 10], [2, 1, 3], SLATE);
        fill(g, [x, 22, 11], [1, 2, 1], BRASS);
        g.set([x, 24, 11], ICE);
    }
    fill(g, [29, 22, 10], [3, 2, 3], SLATE);
    fill(g, [30, 23, 10], [1, 2, 3], AMETHYST);
    for p in [
        [30, 17, 11],
        [29, 17, 11],
        [29, 18, 11],
        [30, 19, 11],
        [31, 19, 11],
        [32, 18, 11],
    ] {
        g.set(p, ICE);
    }
    g.lamp(PORTAL, 7.);
}

fn gardens(g: &mut Grid) {
    for (x, z, rise, oak) in [
        (9, 15, 7, true),
        (12, 11, 5, false),
        (20, 6, 6, false),
        (27, 7, 5, false),
        (39, 13, 6, true),
        (43, 26, 6, false),
        (40, 35, 5, false),
        (8, 31, 5, true),
        (19, 23, 5, true),
        (32, 21, 5, false),
        (6, 28, 5, false),
    ] {
        if g.get([x, 13, z]) == AIR {
            continue;
        }
        let blossom = (x, z) == (8, 31) || (x, z) == (39, 13);
        for y in -2_i32..=3 {
            let r = if oak {
                if (-1..=1).contains(&y) { 2 } else { 1 }
            } else if y == -2 {
                1
            } else {
                (3 - y) / 2
            };
            let leaf = if blossom {
                BLOSSOM
            } else if oak {
                LEAVES
            } else {
                FIR
            };
            fill(
                g,
                [x - r, 14 + rise + y, z - r],
                [2 * r + 1, 1, 2 * r + 1],
                leaf,
            );
            if r > 0 {
                // Small clusters break up the layer exposed by a cut.
                let tips = if oak { FIR } else { LEAVES };
                for (dx, dz) in [(-r, 0), (r, r), (0, -r)] {
                    g.set([x + dx, 14 + rise + y, z + dz], tips);
                }
            }
        }
        fill(g, [x, 14, z], [1, rise + 1, 1], TIMBER);
        if blossom {
            let petals = Block::solid([PINK_3, PINK_7, RED_9, RED_10, PINK_11, WHITE_1]);
            for [dx, dy, dz] in [[-2, 0, 1], [1, 1, 2], [-1, -1, 2], [2, 0, -1], [1, 2, 1]] {
                g.set([x + dx, 14 + rise + dy, z + dz], petals);
            }
        }
    }
    for (x, z) in POSTS {
        fill(g, [x, 14, z], [1, 3, 1], TIMBER);
        g.set([x, 17, z], WINDOW);
        g.set([x, 18, z], BRASS);
        g.lamp([x as f32 + 0.5, 17.5, z as f32 + 0.5], 5.5);
    }
}
