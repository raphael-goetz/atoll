//! Timber framing, lancets and the two entrances. South faces the garden gate.

mod roof;

use super::{AIR, Build};

const OAK: &str = "minecraft:dark_oak_log[axis=y]";
const BEAM: &str = "minecraft:dark_oak_log[axis=x]";
const JOIST: &str = "minecraft:dark_oak_log[axis=z]";
const TIMBER: &str = "minecraft:dark_oak_planks";
const PANEL: &str = "minecraft:stripped_spruce_wood[axis=y]";
const STONE: &str = "minecraft:stone_bricks";
const CARVING: &str = "minecraft:chiseled_stone_bricks";
const SLATE: &str = "minecraft:deepslate_tiles";
const COPPER: &str = "minecraft:waxed_weathered_cut_copper";
const GLASS: &str = "minecraft:light_gray_stained_glass";
const AMBER: &str = "minecraft:orange_stained_glass";

pub(super) fn build(b: &mut Build) {
    for sign in [-1, 1] {
        wall(b, 22, |u, y, depth| [u, y, sign * (16 + depth)]);
        wall(b, 16, |u, y, depth| [sign * (22 + depth), y, u]);
    }
    entrance(b);
    roof::build(b);
}

fn masonry(b: &Build, at: [i32; 3]) -> &'static str {
    match b.pick(at, 501, 11) {
        0 => "minecraft:mossy_stone_bricks",
        1 | 2 => "minecraft:cracked_stone_bricks",
        _ => STONE,
    }
}

// Local coordinates are distance along the wall, world Y and relief from
// the wall. Both long faces share the carpenter's pattern, as do the ends.
fn wall(b: &mut Build, half: i32, at: impl Fn(i32, i32, i32) -> [i32; 3]) {
    let (posts, bays, beam): (&[i32], &[i32], _) = if half == 22 {
        (&[4, 9, 14, 18, 22], &[6, 12, 17, 20], BEAM)
    } else {
        (&[0, 5, 10, 16], &[3, 8, 13], JOIST)
    };
    for u in -half..=half {
        let pier = posts.contains(&u.abs());
        for y in 63..=73 {
            let p = at(u, y, 0);
            let block = match y {
                63 | 64 => masonry(b, p),
                69 | 73 => beam,
                _ if pier => OAK,
                68 => TIMBER,
                _ if b.pick(p, 502, 17) == 0 => "minecraft:spruce_planks",
                _ => PANEL,
            };
            b.set(p, block);
            if pier || y == 69 || y == 73 {
                let trim = match y {
                    63..=65 => masonry(b, at(u, y, 1)),
                    68 | 72 => CARVING,
                    69 | 73 => beam,
                    _ => OAK,
                };
                b.set(at(u, y, 1), trim);
            }
        }
    }

    // Choose damage per storey. Even a badly broken window keeps its sill
    // and bottom pane, so the hole never becomes an extra doorway.
    for bottom in [65, 70] {
        let broken = b.pick(at(0, bottom, 0), 503, bays.len() as u32) as usize;
        for (i, &bay) in bays.iter().enumerate() {
            for u in [-bay, bay] {
                let p = at(u, bottom, 0);
                let damage = if i == broken {
                    u32::from(u > 0)
                } else {
                    b.pick(p, 504, 8)
                };
                b.set(p, GLASS);
                b.set(at(u, bottom + 1, 0), GLASS);
                b.set(at(u, bottom + 2, 0), "minecraft:cyan_stained_glass");
                b.set(at(u, bottom - 1, 1), CARVING);
                if damage == 0 {
                    b.set(at(u, bottom + 1, 0), AIR);
                } else if damage == 1 {
                    for dx in -1..=1 {
                        b.set(
                            at(u + dx, bottom + 1, 1),
                            "minecraft:spruce_slab[type=top,waterlogged=false]",
                        );
                    }
                }
            }
        }
    }
}

fn entrance(b: &mut Build) {
    // The upper hall looks out through a triptych over each entrance.
    for z in [-16, 16] {
        let width = if z == 16 { 2 } else { 1 };
        let top = if z == 16 { 67 } else { 66 };
        b.fill([-width, 64, z], [width, top, z], AIR);
        b.fill([-width, 63, z], [width, 63, z], STONE);
        b.fill([-3, top + 1, z], [3, top + 1, z], BEAM);
        for x in [-2, 0, 2] {
            b.fill([x, 70, z], [x, 71, z], GLASS);
            b.set([x, 72, z], AMBER);
        }
    }
    b.fill([-5, 63, 17], [5, 63, 21], "minecraft:polished_andesite");
    b.fill([-2, 63, 17], [2, 63, 21], "minecraft:polished_deepslate");
    b.fill([-5, 68, 17], [5, 68, 21], TIMBER);
    for side in [-1, 1] {
        let x = 4 * side;
        b.set([x, 64, 20], CARVING);
        b.fill([x, 65, 20], [x, 66, 20], OAK);
        b.set([x, 67, 20], CARVING);
        let bracket = if side < 0 {
            "minecraft:dark_oak_stairs[facing=west,half=top,shape=straight,waterlogged=false]"
        } else {
            "minecraft:dark_oak_stairs[facing=east,half=top,shape=straight,waterlogged=false]"
        };
        b.set([x - side, 67, 20], bracket);
        b.fill([x, 68, 17], [x, 68, 20], JOIST);
        b.fill([side * 3, 64, 16], [side * 3, 67, 16], OAK);
        b.fill([side * 2, 64, -17], [side * 2, 66, -17], OAK);
    }
    b.fill([-2, 67, -17], [2, 67, -17], BEAM);
    b.fill([-4, 68, 21], [4, 68, 21], BEAM);
    b.fill(
        [-5, 69, 17],
        [5, 69, 21],
        "minecraft:waxed_weathered_cut_copper_slab[type=bottom,waterlogged=false]",
    );
    b.fill([-4, 69, 17], [4, 69, 20], SLATE);
    b.fill(
        [-3, 70, 17],
        [3, 70, 19],
        "minecraft:deepslate_tile_slab[type=bottom,waterlogged=false]",
    );
}
