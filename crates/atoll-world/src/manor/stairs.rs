//! The wide front flight, service stairs, two attic stairs and a garden escape.
//! Each stair faces uphill. There is a full-block landing at either end.

use super::{AIR, Build};

const NORTH: &str =
    "minecraft:dark_oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]";
const SOUTH: &str =
    "minecraft:dark_oak_stairs[facing=south,half=bottom,shape=straight,waterlogged=false]";
const STONE: &str =
    "minecraft:stone_brick_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]";
const RAIL: &str =
    "minecraft:dark_oak_fence[east=false,north=true,south=true,waterlogged=false,west=false]";
const CROSS_RAIL: &str =
    "minecraft:dark_oak_fence[east=true,north=false,south=false,waterlogged=false,west=true]";

pub(super) fn build(b: &mut Build) {
    // Grand stair and a railed well through the gallery.
    b.fill([-3, 69, 0], [3, 69, 8], AIR);
    for x in [-4, 4] {
        b.fill([x, 70, 0], [x, 70, 9], RAIL);
        for z in [-1, 9] {
            b.fill([x, 64, z], [x, 70, z], "minecraft:stripped_dark_oak_log");
            b.set([x, 71, z], "minecraft:chiseled_tuff");
        }
    }
    b.fill([-3, 70, 9], [3, 70, 9], CROSS_RAIL);
    for x in [-3, 3] {
        b.set([x, 70, -1], "minecraft:dark_oak_planks");
        for step in 0..6 {
            let z = 5 - step;
            b.fill([x, 64, z], [x, 65 + step, z], "minecraft:dark_oak_planks");
            b.set(
                [x, 66 + step, z],
                "minecraft:polished_blackstone_slab[type=bottom,waterlogged=false]",
            );
        }
    }
    flight(b, -2..=2, 64, 5, 6, NORTH);
    flight(b, 3..=4, 64, -6, 6, NORTH);
    flight(b, -20..=-19, 60, -6, 4, NORTH);
    flight(b, 19..=20, 60, 9, 4, SOUTH);
    flight(b, -19..=-18, 70, 6, 4, SOUTH);
    flight(b, 18..=19, 70, -6, 4, NORTH);
    flight(b, -1..=1, 60, -27, 4, STONE);
    // Keep a walker from dropping into the trench from the side.
    for x in [-2, 2] {
        b.fill([x, 63, -30], [x, 64, -26], "minecraft:stone_bricks");
        b.set([x, 65, -26], "minecraft:chiseled_stone_bricks");
    }
}

fn flight(
    b: &mut Build,
    width: std::ops::RangeInclusive<i32>,
    y: i32,
    foot: i32,
    rise: i32,
    stair: &'static str,
) {
    let left = *width.start();
    let right = *width.end();
    let dz = if stair == SOUTH { 1 } else { -1 };
    for step in 0..rise {
        let z = foot + dz * step;
        b.fill([left, y, z], [right, y + step, z], "minecraft:stone_bricks");
        b.fill([left, y + step, z], [right, y + step, z], stair);
        b.fill([left, y + step + 1, z], [right, y + rise + 1, z], AIR);
    }
    // Narrow indoor flights have a U-shaped guard on the upper floor.
    if width.count() == 2 {
        let upper = y + rise;
        b.fill(
            [left, upper, foot - dz],
            [right, upper, foot - dz],
            CROSS_RAIL,
        );
        for x in [left - 1, right + 1] {
            b.set([x, upper, foot - dz], "minecraft:stripped_dark_oak_log");
            for step in 0..rise {
                b.set([x, upper, foot + step * dz], RAIL);
            }
        }
    }
}
