//! A continuous stone bed, a buried undercroft and a vaulted drain to the garden.

use super::{AIR, Build};

pub(super) fn build(b: &mut Build) {
    b.fill([-40, 59, -40], [39, 59, 39], "minecraft:stone");
    b.fill([-40, 60, -40], [39, 62, 39], "minecraft:dirt");
    b.fill([-40, 63, -40], [39, 63, 39], "minecraft:grass_block");
    b.fill([-22, 59, -16], [22, 63, 16], "minecraft:stone_bricks");
    b.fill([-21, 60, -15], [21, 62, 15], AIR);

    b.fill([-2, 59, -31], [2, 62, -16], "minecraft:mossy_stone_bricks");
    b.fill([-1, 60, -30], [1, 61, -16], AIR);
    // A player's shoulders still overlap the landing on the first half step.
    b.fill([-1, 62, -26], [1, 62, -26], AIR);
    for z in -26..=-16 {
        b.set([0, 62, z], AIR);
        if z % 4 == 0 {
            for x in [-2, 2] {
                b.fill([x, 60, z], [x, 62, z], "minecraft:polished_basalt");
            }
        }
    }
}
