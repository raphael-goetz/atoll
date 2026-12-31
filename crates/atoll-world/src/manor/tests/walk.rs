//! An independent walk over the finished blocks. No diagonal steps, drops,
//! climbing or jumps. Only a straight, correctly oriented and unobstructed
//! run of stairs can connect two levels. Edges work in both directions.

use std::collections::{BTreeMap, BTreeSet};

use super::{AIR, Build, Point, position};

const DIRS: [[i32; 2]; 4] = [[1, 0], [-1, 0], [0, 1], [0, -1]];

fn offset([x, y, z]: Point, [dx, dz]: [i32; 2], n: i32) -> Point {
    [x + n * dx, y, z + n * dz]
}

fn clear(b: &Build, [x, y, z]: Point) -> bool {
    (-40..40).contains(&x)
        && (-40..40).contains(&z)
        && b.get([x, y, z]) == AIR
        && b.get([x, y + 1, z]) == AIR
        && b.get([x, y - 1, z]) != AIR
        && !b.get([x, y - 1, z]).contains("_stairs[")
}

type Stairs = BTreeMap<Point, Point>;

fn stairs(b: &Build) -> Stairs {
    let mut landings = Stairs::new();
    for (floor, upper, flights) in [(60, 64, 3), (64, 70, 2), (70, 74, 2)] {
        let mut runs = BTreeSet::new();
        for x in -21..=21 {
            for z in -31..=15 {
                let step = b.get([x, floor, z]);
                if !step.starts_with("minecraft:dark_oak_stairs[")
                    && !step.starts_with("minecraft:stone_brick_stairs[")
                {
                    continue;
                }
                let dz = if step.contains("facing=north") {
                    -1
                } else if step.contains("facing=south") {
                    1
                } else {
                    continue; // dining chairs
                };
                assert!(step.contains("half=bottom,shape=straight"));
                let low = [x, floor, z - dz];
                let high = [x, upper, z + dz * (upper - floor)];
                assert!(
                    clear(b, low) && b.get([x, floor + 2, low[2]]) == AIR && clear(b, high),
                    "blocked stair {low:?} to {high:?}"
                );
                for y in floor..upper {
                    let col = z + (y - floor) * dz;
                    assert_eq!(b.get([x, y, col]), step);
                    assert!(
                        clear_above(b, [x, y, col])
                            && (y == upper - 1 || b.get([x, y + 3, col]) == AIR),
                        "stair headroom at {x},{y},{col}"
                    );
                }
                runs.insert((z, dz));
                landings.insert(low, high);
                landings.insert(high, low);
            }
        }
        assert_eq!(runs.len(), flights, "stairs on {floor}");
    }
    landings
}

fn clear_above(b: &Build, [x, y, z]: Point) -> bool {
    (1..=2).all(|dy| b.get([x, y + dy, z]) == AIR)
}

// The two open leaves are each hinged against a jamb. Cross the threshold
// perpendicular to the wall, checking both halves and the far landing.
fn walk(b: &Build, p: Point, d: [i32; 2]) -> Option<Point> {
    let mut to = offset(p, d, 1);
    let [x, y, z] = to;
    if !(-40..40).contains(&x) || !(-40..40).contains(&z) {
        return None;
    }
    let lower = b.get(to);
    if lower.contains("_door[") {
        let upper = b.get([x, y + 1, z]);
        if !lower.contains("open=true")
            || !upper.contains("open=true")
            || lower.contains("facing=east") != (d[0] != 0)
        {
            return None;
        }
        to = offset(p, d, 2);
    }
    clear(b, to).then_some(to)
}

/// All tiles that the haunted can walk to from their first start.
pub(super) fn tiles(b: &Build) -> BTreeSet<Point> {
    reach(b, &stairs(b))
}

fn reach(b: &Build, stairs: &Stairs) -> BTreeSet<Point> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![position(&b.metadata.markers["haunted_1"].position)];
    while let Some(p) = stack.pop() {
        if seen.insert(p) {
            stack.extend(DIRS.into_iter().filter_map(|d| walk(b, p, d)));
            stack.extend(stairs.get(&p).copied());
        }
    }
    seen
}

pub(super) fn check(b: &Build) {
    let stairs = stairs(b);
    let seen = reach(b, &stairs);
    // All starts and goals lie in one undirected component, so every
    // haunted start can walk to every candidate, in either direction.
    for (id, m) in &b.metadata.markers {
        let p = position(&m.position);
        assert!(clear(b, p), "seed {}: blocked {id} at {p:?}", b.seed);
        assert!(
            seen.contains(&p),
            "seed {}: unreachable {id} at {p:?}",
            b.seed
        );
    }
    for (id, spawn) in &b.metadata.spawns {
        let p = position(&spawn.position);
        assert!(seen.contains(&p) && clear(b, p), "inaccessible spawn {id}");
    }
    for (id, region) in &b.metadata.regions {
        let crate::RegionShape::Cuboid { bounds } = region.shape else {
            panic!("expected box")
        };
        for x in bounds.min[0]..=bounds.max[0] {
            for z in bounds.min[2]..=bounds.max[2] {
                let p = [x, bounds.min[1], z];
                assert!(
                    seen.contains(&p) && clear(b, p),
                    "inaccessible {id} at {p:?}"
                );
            }
        }
    }
    for &p in stairs.keys() {
        assert!(seen.contains(&p), "unreachable stair at {p:?}");
    }
    for z in (-36..=-24).step_by(3) {
        for x in (5..=32).step_by(3) {
            assert!(seen.contains(&[x, 64, z]), "isolated hedge cell at {x},{z}");
        }
    }
    for (room, bounds) in ROOMS {
        exits(b, &stairs, room, bounds);
    }
}

// Interior rectangles exclude the partition walls. Probe from the actual
// hiding place, never counting a door behind an impassable row of furniture.
pub(super) const ROOMS: [(&str, [i32; 4]); 16] = [
    ("wine", [-21, -15, -5, 15]),
    ("cellar", [-3, -15, 3, 15]),
    ("vault", [5, -15, 21, -8]),
    ("crypt", [5, -6, 21, 15]),
    ("hall", [-6, -15, 6, 15]),
    ("kitchen", [-21, -15, -8, -1]),
    ("library", [8, -15, 21, -1]),
    ("dining", [-21, 1, -8, 15]),
    ("salon", [8, 1, 21, 15]),
    ("gallery", [-6, -15, 6, 15]),
    ("guest", [-21, -15, -8, -8]),
    ("bath", [-21, -6, -8, -1]),
    ("master", [-21, 1, -8, 15]),
    ("east", [8, -15, 21, -1]),
    ("nursery", [8, 1, 21, 15]),
    ("attic", [-21, -15, 21, 15]),
];

fn exits(b: &Build, stairs: &Stairs, room: &str, [x0, z0, x1, z1]: [i32; 4]) {
    let start = position(&b.metadata.markers[&format!("hide_{room}")].position);
    let inside = |[x, _, z]: Point| (x0..=x1).contains(&x) && (z0..=z1).contains(&z);
    assert!(inside(start));
    assert_eq!(
        DIRS.iter()
            .filter(|&&d| {
                let [x, y, z] = offset(start, d, 1);
                b.get([x, y, z]) != AIR && b.get([x, y + 1, z]) != AIR
            })
            .count(),
        3,
        "missing cover in {room}"
    );
    let mut visited = BTreeSet::new();
    let mut openings = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(p) = stack.pop() {
        if !visited.insert(p) {
            continue;
        }
        if let Some([_, y, z]) = stairs.get(&p) {
            openings.insert(([0, 0], *z, *y));
        }
        for d in DIRS {
            let Some(to) = walk(b, p, d) else { continue };
            if inside(to) {
                stack.push(to);
            } else if to == offset(p, d, 2) || clear(b, offset(p, d, 2)) {
                let along = if d[0] == 0 { p[0] } else { p[2] };
                openings.insert((d, along, 0));
            }
        }
    }
    // Adjacent lanes of one aperture count once.
    let count = openings
        .iter()
        .filter(|&&(d, n, y)| !openings.contains(&(d, n - 1, y)))
        .count();
    let risky = b.metadata.markers.get(&format!("risk_{room}"));
    if room == "library" {
        assert!(
            openings.contains(&([0, 1], 20, 0)),
            "passage behind the stacks is blocked"
        );
    }
    if let Some(m) = risky {
        assert_eq!(count, 1, "{room} risk marker no longer matches room");
        assert!(visited.contains(&position(&m.position)));
        assert!(
            b.metadata.objectives.values().any(|o| {
                let p = position(&o.position);
                p[1] == start[1] + 1 && inside(p) && b.get(p).contains("candles=4")
            }),
            "no warning light in {room}"
        );
    } else {
        assert!(
            count >= 2,
            "seed {}, only {count} ways out of {room} {openings:?}",
            b.seed
        );
    }
}
