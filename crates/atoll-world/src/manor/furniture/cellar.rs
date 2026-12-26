//! The wine press, processional aisle and family tombs.

use super::{Build, CASK, COPPER, POST, luggage, recess};

pub(super) fn build(b: &mut Build) {
    recess(b, "cellar", [2, 60, 11], "minecraft:tuff_bricks");
    recess(b, "wine", [-19, 60, 6], CASK);
    recess(b, "vault", [19, 60, -13], "minecraft:polished_basalt");
    recess(b, "crypt", [7, 60, 12], "minecraft:deepslate_bricks");

    for x in [-16, -11] {
        for z in [-13, -5, 4, 12] {
            for dx in 0..=2 {
                let p = [x + dx, 60, z];
                let end = if b.pick(p, 33, 3) == 0 { 60 } else { 61 };
                b.fill(
                    p,
                    [x + dx, end, z],
                    "minecraft:barrel[facing=south,open=false]",
                );
            }
            b.fill([x - 1, 60, z], [x - 1, 62, z], POST);
            b.fill([x, 62, z], [x + 2, 62, z], "minecraft:dark_oak_log[axis=x]");
        }
    }
    luggage(b, [-20, 60, 13]);
    b.fill([-20, 60, -14], [-18, 60, -13], "minecraft:bricks");
    b.set([-19, 61, -13], "minecraft:cauldron");
    b.set([-19, 62, -13], POST);
    for z in [-3, 2, 8] {
        for x in [9, 13, 16] {
            let foot = z + b.pick([x, 60, z], 71, 2) as i32;
            b.fill(
                [x, 60, foot - 1],
                [x, 60, foot + 1],
                "minecraft:polished_andesite",
            );
            b.fill(
                [x, 61, foot],
                [x, 61, foot + 1],
                "minecraft:stone_brick_slab[type=bottom,waterlogged=false]",
            );
            b.set([x, 61, foot - 1], "minecraft:chiseled_stone_bricks");
        }
    }

    // One long empty sarcophagus, its lid leaning against the north wall.
    b.fill(
        [9, 60, -13],
        [15, 60, -11],
        "minecraft:polished_blackstone_bricks",
    );
    b.fill([10, 60, -12], [14, 60, -12], "minecraft:black_wool");
    b.fill(
        [10, 61, -15],
        [14, 62, -15],
        "minecraft:chiseled_polished_blackstone",
    );
    b.set([12, 61, -15], COPPER);
    b.fill([6, 60, -15], [6, 62, -15], "minecraft:polished_basalt");
}
