//! All silhouettes are built from blocks. Nothing here needs a ticking entity.

mod cellar;
mod ground;
mod upper;

use super::{Build, Point, State};

const WALNUT: State = "minecraft:dark_oak_planks";
const POST: State = "minecraft:stripped_dark_oak_log";
const COPPER: State = "minecraft:waxed_exposed_cut_copper";
const CASK: State = "minecraft:barrel[facing=up,open=false]";
const BOOKS: State = "minecraft:bookshelf";
const VASE: State = "minecraft:potted_dead_bush";

pub(super) fn build(b: &mut Build) {
    cellar::build(b);
    ground::build(b);
    upper::build(b);
}

// A one-person recess. Two returns and a back screen a standing player,
// and the projecting cornice keeps the shadow even with the lamps on.
fn recess(b: &mut Build, room: &str, [x, y, z]: Point, material: State) {
    b.fill([x - 1, y, z - 1], [x + 1, y + 1, z - 1], material);
    b.fill([x - 1, y + 2, z - 1], [x + 1, y + 2, z], WALNUT);
    for side in [-1, 1] {
        b.fill([x + side, y, z], [x + side, y + 1, z], material);
    }
    b.mark(format!("hide_{room}"), [x, y, z]);
}

fn rug(b: &mut Build, [x, y, z]: Point, width: i32, depth: i32, field: State) {
    for dx in -width..=width {
        for dz in -depth..=depth {
            let block = match (width - dx.abs(), depth - dz.abs()) {
                (0, 0) => "minecraft:yellow_terracotta",
                (0, _) | (_, 0) => "minecraft:black_wool",
                (1, 1) => "minecraft:orange_terracotta",
                _ => field,
            };
            b.set([x + dx, y - 1, z + dz], block);
        }
    }
}

// A different pile in each bay. The outlines and the walking lanes are fixed.
fn luggage(b: &mut Build, [x, y, z]: Point) {
    for dx in 0..=2 {
        let p = [x + dx, y, z];
        let top = y + b.pick(p, 77, 3) as i32;
        b.fill(p, [x + dx, top, z], CASK);
        if b.pick(p, 78, 2) == 0 {
            b.set([x + dx, top, z], "minecraft:loom[facing=south]");
        }
    }
}
