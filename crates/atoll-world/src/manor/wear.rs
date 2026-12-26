//! Water seeps into the north end of the crypt. The west wing is worn smooth.

use super::{AIR, Build};

pub(super) fn age(b: &mut Build) {
    for z in -30..=15 {
        for x in -21..=21 {
            for y in 59..=62 {
                let p = [x, y, z];
                if b.get(p) == "minecraft:stone_bricks" {
                    let roll = b.pick(p, 131, 32);
                    if roll < 2 {
                        b.set(p, "minecraft:cracked_stone_bricks");
                    } else if z < -5 && roll < 7 {
                        b.set(p, "minecraft:mossy_stone_bricks");
                    }
                }
            }
        }
    }
    for y in [63, 69, 73] {
        for x in -21..=-8 {
            for z in -15..=15 {
                let p = [x, y, z];
                if b.get(p) == "minecraft:spruce_planks" && b.pick(p, 132, 19) == 0 {
                    b.set(p, "minecraft:dark_oak_planks");
                }
            }
        }
    }
    for x in [-21, -8, 8, 21] {
        for z in [-15, -1, 1, 15] {
            for y in [62, 66, 72] {
                let p = [x, y, z];
                if b.get(p) == AIR && b.pick(p, 133, 4) == 0 {
                    b.set(p, "minecraft:cobweb");
                }
            }
        }
    }
}
