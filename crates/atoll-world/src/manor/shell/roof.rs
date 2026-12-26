//! A slate roof with a copper ridge. Each dormer cuts its own opening in
//! the roof deck so the windows actually admit light into the attic.

use super::{AIR, AMBER, BEAM, Build, CARVING, COPPER, GLASS, JOIST, OAK, PANEL, SLATE, TIMBER};

const RIDGE: i32 = 91;
const NORTH: &str =
    "minecraft:deepslate_tile_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]";
const SOUTH: &str =
    "minecraft:deepslate_tile_stairs[facing=south,half=bottom,shape=straight,waterlogged=false]";
const EAST: &str =
    "minecraft:deepslate_tile_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]";
const WEST: &str =
    "minecraft:deepslate_tile_stairs[facing=west,half=bottom,shape=straight,waterlogged=false]";
const FINIAL: &str =
    "minecraft:iron_bars[east=false,north=false,south=false,waterlogged=false,west=false]";
const PALE: &str = "minecraft:polished_andesite";
const INK: &str = "minecraft:polished_blackstone";

pub(super) fn build(b: &mut Build) {
    for z in -18_i32..=18 {
        let y = RIDGE - z.abs();
        let tile = match z.cmp(&0) {
            std::cmp::Ordering::Less => SOUTH,
            std::cmp::Ordering::Equal => COPPER,
            std::cmp::Ordering::Greater => NORTH,
        };
        for x in -24_i32..=24 {
            // Missing shingles show the cracked underlay, never open sky.
            if x.abs() == 24 || x.abs() == 8 {
                b.set([x, y, z], INK);
                b.set([x, y + 1, z], COPPER);
            } else if z != 0 && b.pick([x, y, z], 505, 23) == 0 {
                b.set([x, y, z], "minecraft:cracked_deepslate_tiles");
            } else {
                b.set([x, y, z], SLATE);
                b.set([x, y + 1, z], tile);
            }
        }
    }
    for x in [-22, 22] {
        end_gable(b, x);
    }
    for x in [-24, -12, 0, 12, 24] {
        b.set([x, RIDGE + 2, 0], INK);
        b.set([x, RIDGE + 3, 0], FINIAL);
    }

    dormer(b, 0, 17, 7);
    dormer(b, -10, 15, 2);
    for x in [11, 19] {
        dormer(b, x, 15, 3);
    }
    for x in [-17, -6, 6, 17] {
        dormer(b, x, -15, 3);
    }
    rafters(b);
    chimney(b);
    tower(b);
}

// King posts pick up the ridge. The ties sit five blocks above the attic
// floor so even the middle of the loft has a visible timber ceiling.
fn rafters(b: &mut Build) {
    for x in [-12, -4, 4, 12, 20] {
        for z in -11_i32..=11 {
            let y = RIDGE - z.abs() - 1;
            b.fill([x, y - 1, z], [x, y, z], TIMBER);
        }
        b.fill([x, 79, -11], [x, 79, 11], JOIST);
        b.fill([x, 80, 0], [x, RIDGE - 1, 0], OAK);
        for side in [-1, 1] {
            for step in 1..=5 {
                let z = side * step;
                b.fill([x, 79 + step, z], [x, 80 + step, z], TIMBER);
            }
        }
    }
    for z in [-6, 6] {
        b.fill([-21, 84, z], [21, 84, z], BEAM);
    }
}

fn end_gable(b: &mut Build, x: i32) {
    for z in -16_i32..=16 {
        let top = RIDGE - z.abs();
        for y in 74..top {
            let block = if y == 80 || y == 86 {
                JOIST
            } else if z % 5 == 0 || y + z.abs() == RIDGE - 2 {
                OAK
            } else {
                PANEL
            };
            b.set([x, y, z], block);
        }
    }
    for z in [-9_i32, -3, 0, 3, 9] {
        let top = if z.abs() == 9 { 79 } else { 84 - z.abs() };
        b.fill([x, 76, z], [x, top, z], GLASS);
        b.set([x, top, z], AMBER);
        b.set([x + x.signum(), 75, z], CARVING);
    }
}

fn dormer(b: &mut Build, centre: i32, face: i32, radius: i32) {
    let base = RIDGE - face.abs();
    let out = face.signum();
    for dx in -radius..=radius {
        let x = centre + dx;
        let top = base + 2 + radius - dx.abs();
        let tile = match dx.cmp(&0) {
            std::cmp::Ordering::Less => EAST,
            std::cmp::Ordering::Equal => COPPER,
            std::cmp::Ordering::Greater => WEST,
        };
        // Join the two pitches along their valley. Only remove the old
        // deck between the cheeks and behind the face.
        for distance in RIDGE - top..=face.abs() {
            let z = out * distance;
            let old = RIDGE - distance;
            if dx.abs() == radius || z == face {
                let wall = if dx.abs() == radius { OAK } else { TIMBER };
                b.fill([x, old, z], [x, top, z], wall);
            } else {
                b.fill([x, old, z], [x, old + 1, z], AIR);
            }
            b.set([x, top, z], SLATE);
            b.set([x, top + 1, z], tile);
        }
        b.set([x, top, face + out], COPPER);
        b.set([x, top + 1, face + out], tile);
        b.set([x, base, face], BEAM);
    }
    if radius == 7 {
        rose_window(b, face, base + 4);
    } else {
        for x in [centre - 1, centre + 1] {
            b.fill([x, base + 1, face], [x, base + 2, face], GLASS);
        }
        b.set([centre, base + 3, face], AMBER);
    }
    b.set([centre, base + radius + 4, face], FINIAL);
}

fn rose_window(b: &mut Build, z: i32, centre: i32) {
    for x in -3_i32..=3 {
        for dy in -3_i32..=3 {
            let block = match x.abs() + dy.abs() {
                0 => AMBER,
                1 => "minecraft:red_stained_glass",
                2 if x == 0 || dy == 0 => GLASS,
                2 => "minecraft:cyan_stained_glass",
                3 => PALE,
                _ => continue,
            };
            b.set([x, centre + dy, z], block);
        }
    }
    for x in [-5, 5] {
        b.fill([x, centre - 3, z], [x, centre - 1, z], OAK);
    }
}

fn chimney(b: &mut Build) {
    b.fill([16, 74, 1], [18, 95, 2], "minecraft:bricks");
    for y in [78, 89, 93] {
        b.fill([16, y, 1], [18, y, 2], INK);
    }
    b.fill([15, 96, 0], [19, 96, 3], PALE);
    for x in [16, 18] {
        b.fill([x, 97, 1], [x, 98, 1], "minecraft:terracotta");
    }
}

// The front corner grows into a belfry. Clip two blocks from each corner
// of the shaft and taper the spire in courses above a projecting cornice.
fn tower(b: &mut Build) {
    for y in 76..=97 {
        let radius = match y {
            76 | 89 => 5,
            90.. => 5 - (y - 89) / 2,
            _ => 4,
        };
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let u = i32::abs(dx);
                let v = i32::abs(dz);
                if u + v > (2 * radius - 2).max(1) {
                    continue;
                }
                let side = u.max(v) == radius;
                let edge = side || u + v >= 2 * radius - 3;
                let block = match y {
                    76 | 80 | 84 | 88 => INK,
                    89 => COPPER,
                    90.. if u == 0 || v == 0 => COPPER,
                    90.. => SLATE,
                    _ if !edge => continue,
                    _ if side && u.min(v) == 1 => GLASS,
                    _ if side && u.min(v) == 0 => PANEL,
                    _ => OAK,
                };
                b.set([-18 + dx, y, 12 + dz], block);
            }
        }
    }
    b.set([-18, 98, 12], COPPER);
    b.set([-18, 99, 12], FINIAL);

    // A stopped clock faces the gate. The minute hand points straight up.
    for x in -3..=3 {
        for y in -3..=3 {
            let block = match x * x + y * y {
                0..=5 if (x == 0 && y > 0) || (y == 0 && x >= 0) => INK,
                0..=5 => "minecraft:calcite",
                6..=10 => COPPER,
                _ => continue,
            };
            b.set([-18 + x, 84 + y, 17], block);
        }
    }
}
