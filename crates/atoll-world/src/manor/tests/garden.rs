use crate::manor::{AIR, Build};

pub(super) fn check(b: &Build) {
    // Include the iron gate. The exit is on the path, one block inside it.
    for edge in [-40, 39] {
        for i in -40..=39 {
            for [x, z] in [[edge, i], [i, edge]] {
                for y in 64..=66 {
                    let at = [x, y, z];
                    assert_ne!(b.get(at), AIR, "seed {}, open boundary at {at:?}", b.seed);
                }
            }
        }
    }

    // Check both lanes of each opening in the finished hedge, including
    // the gates. A single cut or two blocked shoulders is not a full exit.
    let clear = |[x, z]: [i32; 2]| b.get([x, 64, z]) == AIR && b.get([x, 65, z]) == AIR;
    for z in (-36..=-24).step_by(3) {
        for x in (5..=32).step_by(3) {
            let cell = [[x, z], [x + 1, z], [x, z + 1], [x + 1, z + 1]];
            assert!(
                cell.into_iter().all(clear),
                "seed {}, blocked maze cell at {x},{z}",
                b.seed
            );
            let sides = [
                [[x - 1, z], [x - 1, z + 1]],
                [[x + 2, z], [x + 2, z + 1]],
                [[x, z - 1], [x + 1, z - 1]],
                [[x, z + 2], [x + 1, z + 2]],
            ];
            let ways = sides
                .into_iter()
                .filter(|&side| side.into_iter().all(clear))
                .count();
            assert!(ways >= 2, "seed {}, maze dead end at {x},{z}", b.seed);
        }
    }
}
