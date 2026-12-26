//! The guests' side of the house, the servant kitchen and the secret stacks.

use super::{BOOKS, Build, CASK, COPPER, POST, VASE, WALNUT, recess, rug};

pub(super) fn build(b: &mut Build) {
    hall(b);
    dining(b);
    kitchen(b);
    library(b);
    salon(b);
}

fn hall(b: &mut Build) {
    recess(b, "hall", [-5, 64, -13], "minecraft:red_wool");
    // A pendulum clock with a gilt dial, built into the west wall.
    b.fill([-6, 64, 2], [-6, 68, 4], WALNUT);
    b.set(
        [-6, 67, 3],
        "minecraft:yellow_glazed_terracotta[facing=east]",
    );
    b.set([-6, 66, 3], "minecraft:iron_bars");
    b.set([-6, 65, 3], COPPER);
    for x in [-5, 5] {
        b.fill([x, 64, 12], [x, 64, 14], "minecraft:polished_blackstone");
        b.set([x, 65, 14], VASE);
    }
    b.fill([-6, 64, -6], [-6, 64, -3], WALNUT);
    b.set([-6, 65, -3], "minecraft:potted_wither_rose");
}

fn dining(b: &mut Build) {
    recess(b, "dining", [-19, 64, 13], POST);
    rug(b, [-14, 64, 7], 4, 5, "minecraft:red_wool");
    b.fill([-15, 64, 4], [-13, 64, 10], WALNUT);
    b.fill([-14, 64, 4], [-14, 64, 10], "minecraft:crimson_planks");
    for z in [4, 6, 8, 10] {
        b.set(
            [-16, 64, z],
            "minecraft:dark_oak_stairs[facing=west,half=bottom,shape=straight,waterlogged=false]",
        );
        if z != 4 + 2 * b.pick([-12, 64, 4], 14, 4) as i32 {
            b.set([-12,64,z],"minecraft:dark_oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]");
        }
        for x in [-15, -13] {
            b.set([x, 65, z], "minecraft:birch_pressure_plate[powered=false]");
        }
    }
    b.set([-14, 65, 7], "minecraft:potted_wither_rose");
    b.fill([-21, 64, 3], [-21, 64, 9], CASK);
    b.set([-21, 65, 5], VASE);
    b.fill([-15, 64, 15], [-11, 64, 15], BOOKS);
}

fn kitchen(b: &mut Build) {
    recess(b, "kitchen", [-10, 64, -14], CASK);
    for z in -13..=-3 {
        b.set([-21, 64, z], CASK);
    }
    b.fill([-17, 64, -15], [-13, 65, -15], "minecraft:bricks");
    for x in [-16, -15, -14] {
        b.set([x, 64, -15], "minecraft:furnace[facing=south,lit=false]");
        b.set([x, 65, -15], "minecraft:smoker[facing=south,lit=false]");
    }
    b.fill([-16, 64, -9], [-13, 64, -7], "minecraft:stripped_oak_wood");
    b.set([-16, 64, -8], "minecraft:water_cauldron[level=3]");
    b.set([-13, 64, -7], "minecraft:crafting_table");
    b.set([-14, 65, -8], "minecraft:cake[bites=3]");
    b.fill([-19, 64, -1], [-16, 64, -1], "minecraft:polished_andesite");
    b.set([-18, 65, -1], "minecraft:flower_pot");
    b.set([-17, 65, -1], "minecraft:potted_brown_mushroom");
}

fn library(b: &mut Build) {
    recess(b, "library", [17, 64, -14], BOOKS);
    b.fill([19, 64, -12], [19, 66, -1], BOOKS);
    b.fill([20, 66, -12], [21, 66, 0], WALNUT);
    for z in [-10, -5] {
        let start = 10 + b.pick([10, 64, z], 22, 2) as i32;
        b.fill([start, 64, z], [15, 66, z], BOOKS);
        b.fill([start - 1, 64, z], [start - 1, 66, z], POST);
        b.fill([16, 64, z], [16, 66, z], POST);
    }
    b.fill([10, 64, -15], [14, 66, -15], BOOKS);
    b.fill([9, 64, -2], [9, 64, -1], WALNUT);
    b.set(
        [13, 64, -8],
        "minecraft:lectern[facing=south,has_book=false,powered=false]",
    );
    b.fill([13, 64, -1], [17, 65, -1], BOOKS);
}

fn salon(b: &mut Build) {
    recess(b, "salon", [9, 64, 13], "minecraft:green_wool");
    // An amber bank of votives in a blackened brick firebox.
    b.fill([15, 64, 1], [19, 66, 1], "minecraft:bricks");
    b.fill([15, 66, 2], [19, 66, 2], "minecraft:polished_blackstone");
    for x in [15, 19] {
        b.fill([x, 64, 2], [x, 65, 2], "minecraft:chiseled_stone_bricks");
    }
    b.fill([16, 64, 2], [18, 64, 2], "minecraft:polished_blackstone");
    rug(b, [14, 64, 8], 3, 4, "minecraft:green_wool");
    b.fill(
        [12, 64, 10],
        [16, 64, 10],
        "minecraft:green_wool_stairs[facing=south,half=bottom,shape=straight,waterlogged=false]",
    );
    b.fill(
        [13, 64, 7],
        [15, 64, 7],
        "minecraft:spruce_slab[type=bottom,waterlogged=false]",
    );
    b.fill([13, 64, 15], [17, 64, 15], WALNUT);
    b.set([15, 65, 15], "minecraft:note_block");
    b.set([13, 65, 15], VASE);
}
