//! Small lights burn all night, so that no room and no lock is black before
//! the lamps come on. Candles go out near a ghost, lanterns never do. Red
//! candles mark the two cul-de-sacs.
//! Ceiling lamps are recessed, safe to replace without touching a support.
//! The tests measure both in the baked light. Run them after a change here.

use super::{AIR, Build, Point, State};

const TAPER: &str = "minecraft:candle[candles=3,lit=true,waterlogged=false]";
const GROUP: &str = "minecraft:candle[candles=4,lit=true,waterlogged=false]";
const VOTIVE: &str = "minecraft:orange_candle[candles=3,lit=true,waterlogged=false]";
const WARNING: &str = "minecraft:red_candle[candles=4,lit=true,waterlogged=false]";
const LANTERN: &str = "minecraft:soul_lantern[hanging=false,waterlogged=false]";
const LAMP: &str = "minecraft:redstone_lamp[lit=false]";

// Hung clear of every head, door and stair in all variants of the house.
const AMBER: [Point; 35] = [
    [-20, 62, -4],
    [-16, 62, 14],
    [-9, 62, 0],
    [-2, 62, 2],
    [-2, 62, 12],
    [11, 62, 1],
    [20, 62, -9],
    [20, 62, 7],
    [-18, 66, -11],
    [-18, 66, 4],
    [-15, 66, 2],
    [-10, 66, 5],
    [11, 66, -7],
    [14, 66, 13],
    [20, 66, 4],
    [-3, 67, 14],
    [-2, 67, -2],
    [-18, 72, -9],
    [-16, 72, 6],
    [-11, 72, -2],
    [-3, 72, 14],
    [1, 72, -1],
    [13, 72, -5],
    [15, 72, 9],
    [-16, 77, -10],
    [-12, 77, 0],
    [-12, 77, 4],
    [-12, 77, 12],
    [-4, 77, -9],
    [4, 77, 0],
    [4, 77, 8],
    [12, 77, -12],
    [12, 77, -3],
    [12, 77, 2],
    [20, 77, 3],
];
// The blue flame reaches less far, where an amber one would leave no shadow.
const BLUE: [Point; 16] = [
    [-14, 62, -11],
    [-2, 62, -12],
    [6, 62, 3],
    [7, 62, 14],
    [-10, 66, -6],
    [9, 66, 4],
    [13, 66, 2],
    [20, 66, -14],
    [-2, 67, -14],
    [-20, 72, 14],
    [-10, 72, -9],
    [-10, 72, 7],
    [1, 72, -13],
    [9, 72, 5],
    [20, 72, -14],
    [13, 77, 13],
];
// Places on the floor. The lamp sits in the ceiling above. Between two
// storeys it lights both.
const LAMPS: [Point; 92] = [
    [-19, 60, 2],
    [-19, 60, 10],
    [-17, 60, -10],
    [-17, 60, -3],
    [-14, 60, 1],
    [-13, 60, -12],
    [-13, 60, -8],
    [-13, 60, -2],
    [-13, 60, 9],
    [-9, 60, -10],
    [-9, 60, -7],
    [-9, 60, -3],
    [-9, 60, 7],
    [-9, 60, 13],
    [-8, 60, -14],
    [-6, 60, 9],
    [-5, 60, -8],
    [-5, 60, -4],
    [-5, 60, 4],
    [-3, 60, -11],
    [-3, 60, 7],
    [0, 60, -19],
    [0, 60, 3],
    [3, 60, -13],
    [3, 60, -3],
    [5, 60, -4],
    [5, 60, 8],
    [6, 60, -9],
    [6, 60, 2],
    [8, 60, -13],
    [8, 60, 6],
    [10, 60, 9],
    [10, 60, 14],
    [11, 60, -9],
    [11, 60, -3],
    [11, 60, 5],
    [14, 60, -3],
    [16, 60, 13],
    [17, 60, -12],
    [17, 60, -6],
    [18, 60, 1],
    [19, 60, 14],
    [20, 60, -2],
    [-13, 64, -5],
    [-10, 64, 7],
    [12, 64, -7],
    [14, 64, 5],
    [-20, 70, -13],
    [-20, 70, 10],
    [-19, 70, -8],
    [-19, 70, -3],
    [-19, 70, 3],
    [-18, 70, 13],
    [-16, 70, 1],
    [-14, 70, 5],
    [-13, 70, 9],
    [-12, 70, -10],
    [-10, 70, -13],
    [-10, 70, -3],
    [-9, 70, 8],
    [-9, 70, 13],
    [-8, 70, -9],
    [-6, 70, 3],
    [-5, 70, -13],
    [-5, 70, -3],
    [-5, 70, 10],
    [-4, 70, 14],
    [-1, 70, -11],
    [-1, 70, -1],
    [0, 70, -6],
    [0, 70, 12],
    [1, 70, -14],
    [4, 70, 13],
    [6, 70, -13],
    [6, 70, -8],
    [6, 70, -3],
    [8, 70, 4],
    [9, 70, -9],
    [9, 70, -5],
    [9, 70, 10],
    [10, 70, 14],
    [11, 70, 7],
    [13, 70, -6],
    [14, 70, -8],
    [14, 70, 9],
    [15, 70, 3],
    [16, 70, 14],
    [17, 70, -3],
    [18, 70, -12],
    [18, 70, 6],
    [20, 70, -1],
    [20, 70, 13],
];

// A chain up to the ceiling, however high that is.
fn hang(b: &mut Build, [x, y, z]: Point, lantern: State) {
    b.set([x, y, z], lantern);
    let mut top = y + 1;
    while b.get([x, top, z]) == AIR {
        b.set(
            [x, top, z],
            "minecraft:iron_chain[axis=y,waterlogged=false]",
        );
        top += 1;
    }
    let mut floor = y - 1;
    while b.get([x, floor - 1, z]) == AIR {
        floor -= 1;
    }
    b.fixture("lantern", [x, floor, z], [x, y, z]);
}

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
        b.set([x, 69, z], GROUP);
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
        ([9, 61, -13], [-1, 0], GROUP),
        ([-6, 65, -5], [1, 0], LANTERN),
        ([5, 65, 12], [-1, 0], GROUP),
        ([-5, 65, 12], [1, 0], GROUP),
        ([-21, 65, 7], [1, 0], GROUP),
        ([-14, 65, 4], [0, -1], GROUP),
        ([-14, 65, 10], [0, 1], TAPER),
        ([-15, 65, -7], [0, 1], GROUP),
        ([9, 65, -2], [1, 0], TAPER),
        ([17, 65, 2], [0, 1], VOTIVE),
        ([16, 65, 2], [0, 1], GROUP),
        ([18, 65, 2], [0, 1], TAPER),
        ([-1, 71, -15], [0, 1], LANTERN),
        ([-21, 71, -8], [1, 0], GROUP),
        ([-17, 71, -1], [0, -1], WARNING),
        ([21, 71, 7], [-1, 0], GROUP),
        ([0, 75, -12], [0, 1], LANTERN),
        ([-22, 65, -27], [0, -1], LANTERN),
        ([14, 65, 30], [0, 1], GROUP),
        ([-5, 65, 25], [0, -1], TAPER),
        ([8, 65, 32], [0, -1], GROUP),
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

    for [x, y, z] in LAMPS {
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
    for at in AMBER {
        hang(b, at, "minecraft:lantern[hanging=true,waterlogged=false]");
    }
    for at in BLUE {
        hang(
            b,
            at,
            "minecraft:soul_lantern[hanging=true,waterlogged=false]",
        );
    }
}
