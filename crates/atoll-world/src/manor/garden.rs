//! A carriage drive between the old fountain and well. The long walks skirt
//! both wings and meet again between the burial ground and the maze.

mod maze;

use super::Build;

const STONE: &str = "minecraft:stone_bricks";
const CARVED: &str = "minecraft:chiseled_stone_bricks";
const MOSSY: &str = "minecraft:mossy_stone_bricks";
const BROKEN: &str = "minecraft:cracked_stone_bricks";
const CAP: &str = "minecraft:deepslate_tile_slab[type=bottom,waterlogged=false]";
const LEDGE: &str = "minecraft:mossy_stone_brick_slab[type=bottom,waterlogged=false]";
const COPPER: &str = "minecraft:waxed_weathered_cut_copper";
const HEDGE: &str = "minecraft:spruce_leaves[distance=7,persistent=true,waterlogged=false]";
const ROSE: &str =
    "minecraft:flowering_azalea_leaves[distance=7,persistent=true,waterlogged=false]";
const TRUNK: &str = "minecraft:dark_oak_log[axis=y]";
const BRANCH: &str = "minecraft:dark_oak_wood[axis=x]";
const BOUGH: &str = "minecraft:dark_oak_wood[axis=z]";
const EW: &str =
    "minecraft:iron_bars[east=true,north=false,south=false,waterlogged=false,west=true]";
const NS: &str =
    "minecraft:iron_bars[east=false,north=true,south=true,waterlogged=false,west=false]";

pub(super) fn build(b: &mut Build) {
    perimeter(b);
    walks(b);
    graveyard(b);
    maze::build(b);
    orchard(b);
    pergola(b);
    fountain(b);
    well(b);
}

fn perimeter(b: &mut Build) {
    for edge in [-40, 39] {
        for u in -40..=39 {
            for (x, z, bars) in [(edge, u, NS), (u, edge, EW)] {
                if u == -40 || u == 39 || u % 8 == 0 {
                    b.fill([x, 64, z], [x, 66, z], STONE);
                    b.set([x, 67, z], CARVED);
                    b.set([x, 68, z], CAP);
                } else {
                    let base = match b.pick([x, 64, z], 601, 6) {
                        0 => MOSSY,
                        1 => BROKEN,
                        _ => STONE,
                    };
                    b.set([x, 64, z], base);
                    b.fill([x, 65, z], [x, 66, z], bars);
                }
            }
        }
    }

    // The escape zone ends against the iron portcullis. Keep the last
    // row closed so a runner cannot continue straight into the void.
    b.fill([-1, 64, 39], [1, 66, 39], EW);
    b.fill([-2, 67, 39], [2, 67, 39], STONE);
    b.fill([-1, 68, 39], [1, 68, 39], COPPER);
    b.set([0, 69, 39], CAP);
    for x in [-2, 2] {
        b.fill([x, 64, 39], [x, 67, 39], STONE);
        b.set([x, 68, 39], CARVED);
        b.set([x, 69, 39], CAP);
        b.fill([x, 64, 37], [x, 66, 38], NS);
    }
}

fn pave(b: &mut Build, x: i32, z: i32) {
    let at = [x, 63, z];
    let stone = match b.pick(at, 602, 11) {
        0 => "minecraft:mossy_cobblestone",
        1 => "minecraft:coarse_dirt",
        2..=4 => "minecraft:cobblestone",
        _ => "minecraft:andesite",
    };
    b.set(at, stone);
}

fn walks(b: &mut Build) {
    for z in 22_i32..=39 {
        let bend = (z - 25).min(37 - z).clamp(0, 5);
        for x in bend - 2..=bend + 2 {
            if (x - bend).abs() < 2 || b.pick([x, 63, z], 603, 3) != 0 {
                pave(b, x, z);
            }
        }
    }
    for side in [-1, 1] {
        for u in 8..=27 {
            for v in [19, 20] {
                pave(b, side * u, v);
            }
        }
        for u in 2..=27 {
            for v in [-20, -19] {
                pave(b, side * u, v);
            }
        }
        for z in -19..=20 {
            for x in [26, 27] {
                pave(b, side * x, z);
            }
        }
        // The clipped hedges have breaks leading off the drive on both sides.
        for z in 24..=35 {
            if !(28..=30).contains(&z) {
                let x = if side < 0 { -7 } else { 10 };
                let block = if b.pick([x, 64, z], 604, 4) == 0 {
                    ROSE
                } else {
                    HEDGE
                };
                b.set([x, 64, z], block);
            }
        }
        for z in [24, 34] {
            cypress(b, 32 * side, z);
        }
    }
    for [x, z] in [[-5, 25], [8, 32], [28, 8]] {
        b.set([x, 64, z], CARVED);
    }
}

fn cypress(b: &mut Build, x: i32, z: i32) {
    let tip = 69 + b.pick([x, 64, z], 605, 3) as i32;
    b.fill([x, 64, z], [x, tip - 2, z], TRUNK);
    for d in [-1, 1] {
        b.fill([x + d, 65, z], [x + d, tip - 2, z], HEDGE);
        b.fill([x, 65, z + d], [x, tip - 2, z + d], HEDGE);
    }
    b.fill([x, tip - 1, z], [x, tip, z], HEDGE);
}

fn graveyard(b: &mut Build) {
    for x in [-35, -30, -26, -18, -13, -9] {
        for row in [-35, -30, -25] {
            let z = row + b.pick([x, 64, row], 606, 3) as i32 - 1;
            b.fill([x, 63, z], [x, 63, z + 2], "minecraft:coarse_dirt");
            let head = [x, 64, z];
            b.set(head, MOSSY);
            match b.pick(head, 607, 5) {
                0 => b.set(head, LEDGE), // a sunken stone
                1 => {
                    b.set([x, 65, z], CARVED);
                    b.set([x, 66, z], CAP);
                }
                2 => {
                    b.set([x, 65, z], BROKEN);
                    b.fill([x, 64, z + 1], [x, 64, z + 2], LEDGE);
                }
                _ => b.set([x, 65, z], LEDGE),
            }
        }
    }
    // A tall cross at the head of the central aisle. The offering stone
    // faces south, separated from the cross by the path between the rows.
    b.fill([-23, 64, -31], [-21, 64, -31], MOSSY);
    b.fill([-22, 65, -31], [-22, 68, -31], STONE);
    b.fill([-23, 67, -31], [-21, 67, -31], STONE);
    b.set([-22, 67, -31], CARVED);
    b.set([-22, 64, -27], CARVED);
    for x in [-25, -19] {
        cypress(b, x, -22);
    }
}

fn orchard(b: &mut Build) {
    for x in [-36, -29] {
        for row in [-13, -5, 4, 12] {
            let z = row + b.pick([x, 64, row], 608, 3) as i32 - 1;
            snag(b, x, z);
        }
    }
    for x in [-29, 29] {
        snag(b, x, 29);
    }
}

pub(super) fn snag(b: &mut Build, x: i32, z: i32) {
    // Each fork grows horizontally before turning up. Leave the low limb
    // bare on one side and hang a web from the taller fork on the other.
    let root = [x, 64, z];
    let side = if b.pick(root, 609, 2) == 0 { 1 } else { -1 };
    let y = 67 + b.pick(root, 610, 3) as i32;
    b.fill([x - 1, 63, z], [x + 1, 63, z], "minecraft:rooted_dirt");
    b.fill(root, [x, y, z], TRUNK);
    for d in [-1, 1] {
        let fork = y + d * side;
        b.set([x, fork, z], TRUNK);
        b.set([x + d, fork, z], BRANCH);
        b.set([x + 2 * d, fork, z], BRANCH);
        b.set([x + 2 * d, fork + 1, z], TRUNK);
        b.set([x + d, fork, z + d], BOUGH);
    }
    b.set([x + side, y + 2, z], TRUNK);
    b.set([x + 2 * side, y, z], "minecraft:cobweb");
    b.fill([x, y - 2, z - 2], [x, y - 2, z - 1], BOUGH);
    b.set([x, y - 1, z - 2], TRUNK);
}

fn pergola(b: &mut Build) {
    // A covered walk with gaps on both sides, across from the orchard.
    for x in [30, 35] {
        b.fill([x, 68, -14], [x, 68, 14], BOUGH);
        for z in [-12, -6, 0, 6, 12] {
            b.set([x, 64, z], MOSSY);
            b.fill([x, 65, z], [x, 67, z], TRUNK);
            b.set([x, 67, z - 1], ROSE);
        }
    }
    for z in (-14..=14).step_by(2) {
        b.fill([29, 69, z], [36, 69, z], BRANCH);
        if b.pick([30, 69, z], 611, 3) != 0 {
            b.fill([34, 69, z + 1], [36, 69, z + 1], HEDGE);
        }
    }
    for z in [-10, -4, 2, 8] {
        b.fill([35, 64, z], [35, 64, z + 2], HEDGE);
        b.fill([34, 64, z], [34, 64, z + 2], LEDGE);
    }
}

fn fountain(b: &mut Build) {
    // A dry octagonal basin. A black stone raven in profile faces the drive.
    for x in -6_i32..=6 {
        for z in -4_i32..=4 {
            let edge = (x.abs() + z.abs() - 2).max(x.abs()).max(z.abs() + 2);
            if edge <= 6 {
                b.set([x - 18, 63, z + 29], "minecraft:dark_prismarine");
                if edge == 6 {
                    b.set([x - 18, 64, z + 29], LEDGE);
                }
            }
        }
    }
    let raven = "minecraft:polished_blackstone";
    b.fill([-19, 64, 28], [-17, 64, 30], MOSSY);
    b.fill([-18, 65, 29], [-18, 66, 29], COPPER);
    b.fill([-20, 67, 29], [-17, 67, 29], raven);
    b.fill([-18, 67, 28], [-18, 67, 30], raven);
    b.set([-17, 68, 29], raven);
    b.set(
        [-16, 68, 29],
        "minecraft:blackstone_slab[type=bottom,waterlogged=false]",
    );
}

fn well(b: &mut Build) {
    b.fill([13, 64, 28], [15, 64, 30], MOSSY);
    b.set([14, 64, 29], "minecraft:water_cauldron[level=3]");
    for x in [13, 15] {
        b.fill([x, 65, 29], [x, 66, 29], TRUNK);
    }
    b.fill([12, 67, 29], [16, 67, 29], BRANCH);
    b.fill([12, 68, 29], [16, 68, 29], CAP);
    b.fill([12, 67, 28], [16, 67, 28], "minecraft:deepslate_tile_stairs[facing=south,half=bottom,shape=straight,waterlogged=false]");
    b.fill([12, 67, 30], [16, 67, 30], "minecraft:deepslate_tile_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]");
    b.fill(
        [14, 65, 29],
        [14, 66, 29],
        "minecraft:iron_chain[axis=y,waterlogged=false]",
    );
}
