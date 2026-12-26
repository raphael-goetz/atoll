//! A gallery of empty suits, three bedchambers, a nursery and the old bath.

use super::{BOOKS, Build, COPPER, POST, State, VASE, WALNUT, luggage, recess, rug};

pub(super) fn build(b: &mut Build) {
    gallery(b);
    recess(b, "master", [-19, 70, 2], POST);
    recess(b, "guest", [-19, 70, -14], "minecraft:purple_wool");
    recess(b, "east", [11, 70, -14], POST);
    bedroom(b, -14, 12, "minecraft:red_wool");
    bedroom(b, -14, -12, "minecraft:purple_wool");
    bedroom(b, 15, -11, "minecraft:cyan_wool");
    b.fill([20, 70, -4], [20, 71, -2], BOOKS);
    b.fill([-15, 70, 1], [-12, 71, 1], BOOKS);
    b.fill([-21, 70, -11], [-21, 70, -8], WALNUT);
    b.set([-21, 71, -10], VASE);
    bath(b);
    nursery(b);
    attic(b);
}

fn gallery(b: &mut Build) {
    recess(b, "gallery", [-5, 70, -5], "minecraft:blue_wool");
    // Narrow helms above blackened mail, with a copper gorget at the neck.
    for x in [-5, 5] {
        for z in [12, 15] {
            b.set([x, 70, z], "minecraft:polished_blackstone_bricks");
            b.set([x, 71, z], "minecraft:anvil[facing=north]");
            b.set([x,72,z],"minecraft:polished_blackstone_wall[east=none,north=none,south=none,up=true,waterlogged=false,west=none]");
            b.set([x + x.signum(), 71, z], COPPER);
        }
    }
    b.fill([-2, 70, -15], [2, 70, -15], WALNUT);
    b.set([1, 71, -15], VASE);
}

fn bedroom(b: &mut Build, x: i32, z: i32, fabric: State) {
    let north = z < 0;
    let head = if north { z - 2 } else { z + 2 };
    let foot = if north { z + 1 } else { z - 1 };
    rug(b, [x, 70, z], 3, 3, fabric);
    b.fill([x - 1, 70, z - 1], [x + 1, 70, z + 1], fabric);
    b.fill([x - 1, 70, head], [x + 1, 70, head], "minecraft:white_wool");
    b.fill([x - 1, 71, head], [x + 1, 71, head], WALNUT);
    for dx in [-2, 2] {
        for end in [head, foot] {
            b.fill([x + dx, 70, end], [x + dx, 72, end], POST);
        }
        b.fill([x + dx, 72, z - 1], [x + dx, 72, z + 1], fabric);
    }
    b.fill([x - 1, 72, foot], [x + 1, 72, foot], fabric);
    b.fill([x - 1, 72, head], [x + 1, 72, head], fabric);
    for dx in [-3, 3] {
        let p = [x + dx, 70, head];
        b.set(p, WALNUT);
        let ornament = match b.pick(p, 46, 3) {
            0 => "minecraft:potted_lily_of_the_valley",
            1 => "minecraft:flower_pot",
            _ => VASE,
        };
        b.set([x + dx, 71, head], ornament);
    }
}

fn bath(b: &mut Build) {
    for x in -21..=-8 {
        for z in -6..=-1 {
            let tile = if (x + z) % 2 == 0 {
                "minecraft:white_terracotta"
            } else {
                "minecraft:gray_terracotta"
            };
            b.set([x, 69, z], tile);
        }
    }
    recess(b, "bath", [-19, 70, -5], "minecraft:light_blue_wool");
    b.fill([-16, 70, -6], [-12, 70, -4], "minecraft:quartz_block");
    b.fill(
        [-15, 70, -5],
        [-13, 70, -5],
        "minecraft:water_cauldron[level=3]",
    );
    b.set(
        [-12, 71, -5],
        "minecraft:tripwire_hook[attached=false,facing=west,powered=false]",
    );
    b.set([-11, 71, -5], "minecraft:quartz_pillar");
    b.set([-11, 70, -5], "minecraft:quartz_pillar");
    b.fill([-17, 70, -1], [-14, 70, -1], "minecraft:polished_diorite");
    b.set([-15, 70, -1], "minecraft:cauldron");
    b.fill(
        [-16, 71, -1],
        [-14, 72, -1],
        "minecraft:light_blue_stained_glass",
    );
}

fn nursery(b: &mut Build) {
    recess(b, "nursery", [18, 70, 11], "minecraft:pink_wool");
    rug(b, [14, 70, 7], 4, 3, "minecraft:light_blue_wool");
    // A cradle, a small alphabet tower and a music box beside the window.
    b.fill([13, 70, 11], [15, 70, 13], "minecraft:birch_planks");
    b.fill([14, 70, 11], [14, 70, 13], "minecraft:pink_wool");
    for x in [13, 15] {
        b.fill(
            [x, 71, 11],
            [x, 71, 13],
            "minecraft:birch_fence[east=false,north=true,south=true,waterlogged=false,west=false]",
        );
    }
    b.fill([17, 70, 1], [20, 70, 1], BOOKS);
    b.set([18, 71, 1], "minecraft:note_block");
    let x = 12 + b.pick([12, 70, 7], 43, 4) as i32;
    b.set([x, 70, 7], "minecraft:red_concrete");
    b.set([x, 71, 7], "minecraft:yellow_concrete");
    b.set([x + 1, 70, 7], "minecraft:blue_concrete");
    b.set([x - 1, 70, 6], "minecraft:green_concrete");
    b.fill([21, 70, 6], [21, 70, 9], WALNUT);
    b.set([21, 71, 8], "minecraft:potted_azure_bluet");
}

fn attic(b: &mut Build) {
    recess(b, "attic", [-12, 74, -10], BOOKS);
    for x in [-17, -9, 3, 11] {
        for z in [-6, 4, 11] {
            luggage(b, [x, 74, z]);
        }
    }
    // Dust sheets on tall mirrors, casting narrow shadows across the aisle.
    for x in [-14, -4, 8] {
        b.fill([x, 74, -2], [x, 76, 1], "minecraft:light_gray_wool");
        b.fill([x, 74, 2], [x, 75, 2], "minecraft:white_wool");
        b.set([x, 77, -2], "minecraft:cobweb");
    }
    b.fill([-1, 74, -12], [4, 74, -12], WALNUT);
    b.set([1, 75, -12], "minecraft:note_block");
}
