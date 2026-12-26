//! Low pools of candlelight. The two cul-de-sacs each have four flames.
//! Ceiling lamps are recessed, safe to replace without touching a support.

use super::Build;

const TAPER: &str = "minecraft:candle[candles=1,lit=true,waterlogged=false]";
const PAIR: &str = "minecraft:candle[candles=2,lit=true,waterlogged=false]";
const VOTIVE: &str = "minecraft:orange_candle[candles=3,lit=true,waterlogged=false]";
const WARNING: &str = "minecraft:red_candle[candles=4,lit=true,waterlogged=false]";
const LANTERN: &str = "minecraft:soul_lantern[hanging=false,waterlogged=false]";
const LAMP: &str = "minecraft:redstone_lamp[lit=false]";

pub(super) fn build(b: &mut Build) {
    // The chandelier hangs from the attic joist, in the well over the hall.
    b.fill(
        [0, 69, 7],
        [0, 72, 7],
        "minecraft:iron_chain[axis=y,waterlogged=false]",
    );
    b.fill(
        [-2, 68, 7],
        [2, 68, 7],
        "minecraft:waxed_exposed_cut_copper",
    );
    b.fill([0, 68, 6], [0, 68, 8], "minecraft:waxed_exposed_cut_copper");
    for [x, z] in [[-2, 7], [2, 7], [0, 6], [0, 8]] {
        b.set([x, 69, z], PAIR);
        b.fixture("candle", [x, 64, z], [x, 69, z]);
    }

    for x in [-5, 5] {
        b.set([x, 64, 21], "minecraft:chiseled_stone_bricks");
        b.set([x, 65, 21], VOTIVE);
        b.fixture("candle", [x, 64, 22], [x, 65, 21]);
    }

    // Keep a soul lantern on each floor even when the ghost passes.
    // The indicated side is free for a player.
    for ([x, y, z], [dx, dz], state) in [
        ([-19, 61, -14], [0, -1], LANTERN),
        ([12, 61, -11], [0, 1], WARNING),
        ([9, 61, -13], [-1, 0], PAIR),
        ([-6, 65, -5], [1, 0], LANTERN),
        ([5, 65, 12], [-1, 0], PAIR),
        ([-5, 65, 12], [1, 0], PAIR),
        ([-21, 65, 7], [1, 0], PAIR),
        ([-14, 65, 4], [0, -1], PAIR),
        ([-14, 65, 10], [0, 1], TAPER),
        ([-15, 65, -7], [0, 1], PAIR),
        ([9, 65, -2], [1, 0], TAPER),
        ([17, 65, 2], [0, 1], VOTIVE),
        ([16, 65, 2], [0, 1], PAIR),
        ([18, 65, 2], [0, 1], TAPER),
        ([-1, 71, -15], [0, 1], LANTERN),
        ([-21, 71, -8], [1, 0], PAIR),
        ([-17, 71, -1], [0, -1], WARNING),
        ([21, 71, 7], [-1, 0], PAIR),
        ([0, 75, -12], [0, 1], LANTERN),
        ([-22, 65, -27], [0, -1], LANTERN),
        ([14, 65, 30], [0, 1], PAIR),
        ([-5, 65, 25], [0, -1], TAPER),
        ([8, 65, 32], [0, -1], PAIR),
        ([28, 65, 8], [0, -1], LANTERN),
    ] {
        b.set([x, y, z], state);
        b.fixture(
            if state == LANTERN {
                "lantern"
            } else {
                "candle"
            },
            [x + dx, y - 1, z + dz],
            [x, y, z],
        );
    }

    for [x, y, z] in [
        [-7, 60, -1],
        [19, 60, 5],
        [19, 70, -12],
        [-10, 70, 13],
        [-9, 74, -9],
    ] {
        b.set([x, y, z], "minecraft:chiseled_tuff");
        b.set([x, y + 1, z], PAIR);
        b.fixture("candle", [x, y, z + 1], [x, y + 1, z]);
    }
    for [x, y, z] in [
        [0, 60, -19],
        [0, 60, 3],
        [-13, 60, -8],
        [-13, 60, 9],
        [11, 60, -9],
        [11, 60, 5],
        [-13, 64, -5],
        [-10, 64, 7],
        [12, 64, -7],
        [14, 64, 5],
        [-12, 70, -10],
        [-10, 70, -3],
        [-14, 70, 5],
        [13, 70, -6],
        [15, 70, 3],
        [0, 70, -6],
        [0, 70, 12],
    ] {
        let lamp = [x, y + 3, z];
        b.set(lamp, LAMP);
        b.fixture("lamp", [x, y, z], lamp);
    }
    for [x, y, z] in [
        [0, 69, 12],
        [0, 69, -7],
        [-3, 68, 18],
        [3, 68, 18],
        [-4, 79, 6],
        [12, 79, -3],
    ] {
        let floor = if y > 69 { 74 } else { 64 };
        b.set([x, y, z], LAMP);
        b.fixture("lamp", [x, floor, z], [x, y, z]);
    }
}
