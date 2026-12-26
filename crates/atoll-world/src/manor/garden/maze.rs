//! A braided hedge maze. A cell has a two-by-two path and shares a hedge
//! one block thick with its neighbours. Coordinates name its northwest tile.

use super::{Build, HEDGE};
use crate::manor::AIR;

fn cells() -> impl Iterator<Item = [i32; 2]> {
    (0..5).flat_map(|row| (0..10).map(move |col| [5 + 3 * col, -36 + 3 * row]))
}

fn cut(b: &mut Build, [x, z]: [i32; 2]) {
    let vertical = (x - 4) % 3 == 0;
    let end = if vertical {
        [x, 66, z + 1]
    } else {
        [x + 1, 66, z]
    };
    b.fill([x, 64, z], end, AIR);
}

pub(super) fn build(b: &mut Build) {
    for x in (4..=34).step_by(3) {
        b.fill([x, 64, -37], [x, 66, -22], HEDGE);
    }
    for z in (-37..=-22).step_by(3) {
        b.fill([4, 64, z], [34, 66, z], HEDGE);
    }
    for opening in [[4, -27], [34, -33], [14, -37], [29, -22]] {
        cut(b, opening);
    }

    // Every cell has a route to the northwest corner. Each cut reduces
    // either the column or row, so no seed can wall off a pocket.
    for [x, z] in cells() {
        if x > 5 && (z == -36 || b.pick([x, 64, z], 612, 2) == 0) {
            cut(b, [x - 1, z]);
        } else if z > -36 {
            cut(b, [x, z - 1]);
        }
    }

    // Give each dead end another way out. Leave the outside hedge intact
    // between gates so the key stays hidden from the surrounding walks.
    for [x, z] in cells() {
        let sides = [[x - 1, z], [x + 2, z], [x, z - 1], [x, z + 2]];
        let open = sides.iter().filter(|&&[u, v]| b.get([u, 64, v]) == AIR);
        if open.count() < 2
            && let Some(wall) = sides
                .into_iter()
                .filter(|&[u, v]| {
                    (5..34).contains(&u) && (-36..-22).contains(&v) && b.get([u, 64, v]) == HEDGE
                })
                .min_by_key(|&[u, v]| b.pick([u, 64, v], 613, 256))
        {
            cut(b, wall);
        }
    }
}
