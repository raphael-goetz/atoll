//! Two wings either side of the great hall. All dimensions include the
//! endpoints. The hall has five blocks of clearance, the wings have three.

use super::{AIR, Build, Point};

const OAK: &str = "minecraft:dark_oak_planks";
const BEAM: &str = "minecraft:stripped_dark_oak_log";
const PANEL: &str = "minecraft:stripped_spruce_wood";

pub(super) fn build(b: &mut Build) {
    cellar(b);
    for y in [63, 69, 73] {
        b.fill([-21, y, -15], [21, y, 15], "minecraft:spruce_planks");
        for x in [-21, -15, -7, 7, 15, 21] {
            b.fill([x, y, -15], [x, y, 15], "minecraft:dark_oak_log[axis=z]");
        }
        // A parquet runner with a gilt diamond at each end.
        if y != 73 {
            for z in -15..=15 {
                for x in -2_i32..=2 {
                    let diamond = x.abs() + (i32::abs(z) - 12).abs();
                    let block = match (diamond, x.abs()) {
                        (1, _) => "minecraft:yellow_terracotta",
                        (_, 2) => "minecraft:black_terracotta",
                        _ => "minecraft:red_wool",
                    };
                    b.set([x, y, z], block);
                }
            }
        }
    }

    for side in [-1, 1] {
        let (left, right) = if side < 0 { (-21, -7) } else { (7, 21) };
        let x = 7 * side;
        b.fill([left, 67, -15], [right, 68, 15], OAK);
        for z in [-14, -8, -2, 4, 10, 15] {
            b.fill(
                [left, 67, z],
                [right, 67, z],
                "minecraft:dark_oak_log[axis=x]",
            );
        }
        for y in [64, 70] {
            b.fill([x, y, -15], [x, y + 2, 15], PANEL);
            b.fill(
                [x, y + 2, -15],
                [x, y + 2, 15],
                "minecraft:dark_oak_log[axis=z]",
            );
            b.fill([left, y, 0], [right, y + 2, 0], PANEL);
            b.fill(
                [left, y + 2, 0],
                [right, y + 2, 0],
                "minecraft:dark_oak_log[axis=x]",
            );
            for z in [-15, -7, 0, 6, 15] {
                b.fill([x, y, z], [x, y + 2, z], BEAM);
            }
        }
        b.fill([x, 67, -15], [x, 68, 15], BEAM);
        // Keep door variants within a bay and away from the back stair.
        let z = 8 + b.pick([x, 64, 8], 51, 3) as i32;
        across(b, [x, 64, z]);
        // Face the side of the stacks so the passage cannot be seen from the hall.
        across(b, [x, 64, if side < 0 { -11 } else { -9 }]);
        across(b, [x, 70, 10]);
        across(b, [x, 70, 3]);
        across(b, [x, 70, -14]);
        across(b, [x, 70, -10]);
    }
    // A continuous line of books hides the passage on the east edge.
    b.fill([20, 64, 0], [21, 65, 0], AIR);
    through(b, [-13, 64, 0]);
    through(b, [10, 64, 0]);
    through(b, [11, 70, 0]);
    // The bath off the west gallery has only one entrance.
    b.fill([-21, 70, -7], [-8, 72, -7], "minecraft:polished_diorite");
    across(b, [-7, 70, -4]);

    for [left, right] in [[-21, -8], [8, 21]] {
        for z in [-15, 15] {
            b.fill(
                [left, 67, z],
                [right, 67, z],
                "minecraft:dark_oak_log[axis=x]",
            );
        }
    }
}

fn cellar(b: &mut Build) {
    for x in [-4, 4] {
        b.fill([x, 60, -15], [x, 62, 15], "minecraft:stone_bricks");
        for z in [-4, 8] {
            across(b, [x, 60, z]);
        }
    }
    across(b, [-4, 60, -12]);
    // The sealed family vault is the second risky room.
    b.fill([5, 60, -7], [21, 62, -7], "minecraft:deepslate_bricks");
    through(b, [11, 60, -7]);
    for z in [-14, -7, 0, 6, 14] {
        for x in [-3, 3] {
            b.fill([x, 60, z], [x, 62, z], "minecraft:tuff_bricks");
            b.set([x, 61, z], "minecraft:chiseled_tuff_bricks");
        }
        b.fill([-2, 62, z], [2, 62, z], "minecraft:polished_tuff");
    }
}

// Paired doors open out against their jambs. Keep a clear tile immediately
// inside the wing as the interaction point, even when both leaves close.
fn across(b: &mut Build, [x, y, z]: Point) {
    for (dz, bottom, top) in [
        (
            0,
            "minecraft:dark_oak_door[facing=east,half=lower,hinge=left,open=true,powered=false]",
            "minecraft:dark_oak_door[facing=east,half=upper,hinge=left,open=true,powered=false]",
        ),
        (
            1,
            "minecraft:dark_oak_door[facing=east,half=lower,hinge=right,open=true,powered=false]",
            "minecraft:dark_oak_door[facing=east,half=upper,hinge=right,open=true,powered=false]",
        ),
    ] {
        b.set([x, y, z + dz], bottom);
        b.set([x, y + 1, z + dz], top);
    }
    b.fixture("door", [x + x.signum(), y, z], [x, y, z]);
}

fn through(b: &mut Build, [x, y, z]: Point) {
    for (dx, bottom, top) in [
        (
            0,
            "minecraft:dark_oak_door[facing=south,half=lower,hinge=right,open=true,powered=false]",
            "minecraft:dark_oak_door[facing=south,half=upper,hinge=right,open=true,powered=false]",
        ),
        (
            1,
            "minecraft:dark_oak_door[facing=south,half=lower,hinge=left,open=true,powered=false]",
            "minecraft:dark_oak_door[facing=south,half=upper,hinge=left,open=true,powered=false]",
        ),
    ] {
        b.set([x + dx, y, z], bottom);
        b.set([x + dx, y + 1, z], top);
    }
    b.fixture("door", [x, y, z + 1], [x, y, z]);
}
