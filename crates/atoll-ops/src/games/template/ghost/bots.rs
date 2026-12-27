//! A bot has to walk around the furniture, even when the seed moves a door.
//! Plan the route once when making the suite. Both the simulation and the
//! server then see the very same ordinary walk, use and attack steps.

use std::collections::{HashMap, VecDeque, hash_map::Entry};

use atoll_world::{Platform, manor};

use super::{Settings, sites};
use crate::games::{Act, Expect, Place, Scenario, Step};

// Reuse the guest's exact deterministic draw without pulling WIT bindings
// into the operation registry.
#[allow(dead_code, unreachable_pub)]
#[path = "../../../../../atoll-game-sdk/src/rng.rs"]
mod rng;
#[path = "../../../../../atoll-game-sdk/examples/ghost-house/route.rs"]
mod route;

type Tile = [i32; 3];
type Terrain = HashMap<Tile, &'static str>;

const HAUNTED: &str = "You are haunted";
const GHOST: &str = "You are a ghost";

fn hear(told: Option<&str>, text: &str) -> Step {
    Step {
        told: told.map(str::to_owned),
        act: Act::Hear { text: text.into() },
    }
}

fn walk(who: &str, at: [f64; 3]) -> Step {
    Step {
        told: Some(who.into()),
        act: Act::Walk {
            to: Place {
                setting: "origin".into(),
                offset: at,
            },
        },
    }
}

fn use_item(slot: u8) -> Step {
    Step {
        told: Some(HAUNTED.into()),
        act: Act::UseItem { slot },
    }
}

fn centre([x, y, z]: Tile) -> [f64; 3] {
    [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]
}

fn tile(point: [f64; 3]) -> Tile {
    point.map(|axis| axis.floor() as i32)
}

fn terrain(platform: &Platform) -> Terrain {
    let mut terrain = Terrain::new();
    for row in &platform.blocks {
        for y in row.min[1]..=row.max[1] {
            for z in row.min[2]..=row.max[2] {
                for x in row.min[0]..=row.max[0] {
                    terrain.insert([x, y, z], row.block);
                }
            }
        }
    }
    terrain
}

// The estate has straight north/south flights. Chairs and roof trim can be
// stairs too, but are never a flight between two walkable landings.
fn stairs(block: &str) -> Option<i32> {
    if !block.contains("_stairs[") || !block.contains("half=bottom") {
        return None;
    }
    if block.contains("facing=south") {
        Some(1)
    } else if block.contains("facing=north") {
        Some(-1)
    } else {
        None
    }
}

fn next(terrain: &Terrain, [x, y, z]: Tile, [dx, dz]: [i32; 2]) -> Option<Tile> {
    let block = |u, v, w| terrain.get(&[u, v, w]).copied().unwrap_or("");
    let (mut u, mut v, mut w) = (x + dx, y, z + dz);
    let front = block(u, v, w);
    if front.contains("_door[") {
        if !front.contains("open=true") || front.contains("facing=east") != (dx != 0) {
            return None;
        }
        u += dx;
        w += dz;
    } else if stairs(front) == Some(dz) {
        while stairs(block(u, v, w)) == Some(dz) {
            v += 1;
            w += dz;
        }
    } else if stairs(block(u, v - 1, w)) == Some(-dz) {
        while stairs(block(u, v - 1, w)) == Some(-dz) {
            v -= 1;
            w += dz;
        }
    }
    let support = block(u, v - 1, w);
    (!support.is_empty()
        && !support.contains("_stairs[")
        && block(u, v, w).is_empty()
        && block(u, v + 1, w).is_empty())
    .then_some([u, v, w])
}

/// Keep only bends and landings. The bot interpolates each straight walk.
fn path(terrain: &Terrain, start: Tile, end: Tile) -> Option<Vec<Tile>> {
    let mut queue = VecDeque::from([start]);
    let mut came = HashMap::from([(start, start)]);
    while let Some(p) = queue.pop_front() {
        if p == end {
            let mut steps = Vec::new();
            let mut at = end;
            let mut previous = None;
            while at != start {
                let from = came[&at];
                let direction: Tile = std::array::from_fn(|i| (at[i] - from[i]).signum());
                if previous != Some(direction) {
                    steps.push(at);
                }
                previous = Some(direction);
                at = from;
            }
            steps.reverse();
            return Some(steps);
        }
        for dir in [[1, 0], [-1, 0], [0, 1], [0, -1]] {
            if let Some(q) = next(terrain, p, dir)
                && let Entry::Vacant(slot) = came.entry(q)
            {
                slot.insert(p);
                queue.push_back(q);
            }
        }
    }
    None
}

fn script(
    seed: u64,
    carried: bool,
    turns: usize,
    colours: usize,
    solo: bool,
    open_ticks: u32,
) -> Option<(Vec<Step>, Vec<Step>)> {
    let platform = manor::generate(seed);
    let map = &platform.metadata;
    let terrain = terrain(&platform);
    let stand = |name: &str| map.markers.get(name).map(|p| tile(p.position.xyz));
    let haunted = stand("haunted_1")?;
    let ghost = stand("ghost_1")?;
    let exit = stand("exit_gate")?;
    // Round one uses the SDK's seed for Ctx::rng(). The game draws one key
    // and lock before assigning roles, regardless of who receives the key.
    let mut rng = rng::Rng::new(seed.wrapping_mul(0x0100_0000_01B3).wrapping_add(1));
    let mut keys = sites(map, "key");
    let mut locks = sites(map, "lock");
    let first = rng.below(keys.len() as u64) as usize;
    keys.swap(0, first);
    let first = rng.below(locks.len() as u64) as usize;
    locks.swap(0, first);
    rng.shuffle(&mut keys[1..]);
    rng.shuffle(&mut locks[1..]);
    let plates = locks
        .iter()
        .map(|id| map.objectives.get(*id).map(|p| tile(p.position.xyz)))
        .collect::<Option<Vec<_>>>()?;
    // A lone player can choose Locksmith and get into position while
    // hiding. A group must wait for the public cue before using selectors.
    let mut steps = if solo {
        vec![hear(None, HAUNTED), use_item(3)]
    } else {
        vec![hear(None, "The hunt begins")]
    };
    let mut from = haunted;
    let mut colour = 0;
    let mut visited = 0;
    for (turn, key) in keys.iter().take(turns).enumerate() {
        let approach = stand(locks[colour])?;
        let target = plates[colour];
        if !carried {
            let at = stand(key)?;
            steps.extend(
                path(&terrain, from, at)?
                    .into_iter()
                    .map(|p| walk(HAUNTED, centre(p))),
            );
            if solo && turn == 0 {
                steps.push(hear(None, "The hunt begins"));
            }
            steps.push(hear(Some(HAUNTED), "Key nearby"));
            let [x, y, z] = at;
            steps.push(Step {
                told: Some(HAUNTED.into()),
                act: Act::UseBlock {
                    at: Place {
                        setting: "origin".into(),
                        offset: centre([x, y - 1, z]),
                    },
                },
            });
            steps.push(hear(Some(HAUNTED), "Key found"));
            from = at;
        }
        steps.extend(
            path(&terrain, from, approach)?
                .into_iter()
                .map(|p| walk(HAUNTED, centre(p))),
        );
        // Face the plate even when the last corridor ran alongside the wall.
        let mut back = centre(approach);
        for axis in [0, 2] {
            back[axis] -= 0.125 * f64::from(target[axis] - approach[axis]);
        }
        steps.push(walk(HAUNTED, back));
        steps.push(walk(HAUNTED, centre(approach)));
        if solo && carried && turn == 0 {
            steps.push(hear(None, "The hunt begins"));
        }
        // In solo play a push between the final step and the next
        // once-a-second hint can leave the plate outside the bot's aim.
        // Try the key on arrival and wait for the actual opening below.
        if !solo {
            steps.push(hear(Some(HAUNTED), "Lock in reach"));
        }
        steps.push(use_item(8));
        if solo {
            // A touch breaks the turn. Step back to the same plate and
            // retry once while the house is away. An already-spent key
            // cannot turn the next plate from here.
            steps.push(Step {
                told: None,
                act: Act::Wait {
                    ticks: open_ticks + 4,
                },
            });
            steps.push(walk(HAUNTED, back));
            steps.push(walk(HAUNTED, centre(approach)));
            steps.push(use_item(8));
        }
        if turn + 1 < turns {
            steps.push(hear(Some(HAUNTED), "Lock open. Find"));
            colour = route::next_colour(colour, &mut visited, colours, |i| {
                (0..3)
                    .map(|a| f64::from(plates[i][a] - target[a]).powi(2))
                    .sum()
            });
        }
        from = approach;
    }
    steps.push(hear(None, "Lights on"));
    steps.extend(
        path(&terrain, from, exit)?
            .into_iter()
            .map(|p| walk(HAUNTED, centre(p))),
    );
    // The roll must name an escapee. A ghost leaving also gives
    // the haunted a win, but would only report "Escaped · none".
    steps.push(hear(None, "Escaped · Bot"));

    let mut failure = vec![hear(None, "The hunt begins")];
    if solo {
        // Stay in the open hall. Being caught and running out of time
        // are both legitimate losses, but neither counts as an escape.
        failure.push(hear(None, "The house wins"));
        return Some((steps, failure));
    }
    failure.extend(
        path(&terrain, ghost, haunted)?
            .into_iter()
            .map(|p| walk(GHOST, centre(p))),
    );
    // Virtual blows cost one health point. A swing at the attacker's own
    // number is ignored, so either bot can win the role draw.
    for _ in 0..20 {
        for target in [1, 2] {
            failure.push(Step {
                told: Some(GHOST.into()),
                act: Act::Hit { target },
            });
        }
    }
    failure.push(hear(None, "The last heartbeat stopped"));
    Some((steps, failure))
}

pub(in crate::games::template) fn scenario(settings: &Settings, seed: u64) -> Scenario {
    let carried = settings.get("keys").is_none_or(|s| s != "hidden");
    // A disconnected manor must fail scenario validation, never pass by
    // skipping one of the round's objectives.
    let setting = |name: &str, fallback| {
        settings
            .get(name)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(fallback)
    };
    let solo = setting("house", 0) != 0;
    let open_ticks = settings
        .get("timing")
        .and_then(|row| row.split_whitespace().nth(5))
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(3)
        .clamp(1, 10)
        * 20;
    let turns = route::turns(setting("turns", 1), 1, solo);
    let required = (turns * setting("quota", 80)).div_ceil(100);
    let (steps, failure) = script(
        seed,
        carried,
        required,
        setting("colours", 4).clamp(2, 4),
        solo,
        open_ticks,
    )
    .unwrap_or_default();
    Scenario {
        players: if solo { 1 } else { 2 },
        steps,
        expect: Expect::Opponents {
            winner: "haunted".into(),
            opponent: "ghost".into(),
        },
        failure,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_routes_fit_the_script_limit_and_visit_a_hidden_key() {
        for seed in [0, 1, 2, 9, 17, 91, u64::MAX] {
            for carried in [false, true] {
                let (solo, idle) = script(seed, carried, 3, 4, true, 60).unwrap();
                assert!(solo.len() <= 256, "seed {seed}: {} steps", solo.len());
                assert_eq!(solo.first(), Some(&hear(None, HAUNTED)));
                assert!(!solo.contains(&hear(Some(HAUNTED), "Lock in reach")));
                let next = hear(Some(HAUNTED), "Lock open. Find");
                assert_eq!(solo.iter().filter(|&s| s == &next).count(), 2);
                assert!(solo.contains(&hear(None, "Lights on")));
                assert_eq!(idle.last(), Some(&hear(None, "The house wins")));
                assert_eq!(
                    solo.iter()
                        .filter(|s| s.act == Act::UseItem { slot: 8 })
                        .count(),
                    6
                );
                let (steps, failure) = script(seed, carried, 3, 4, false, 60).unwrap();
                assert!(steps.len() <= 256 && failure.len() <= 256);
                assert_eq!(
                    steps.iter().any(|s| matches!(s.act, Act::UseBlock { .. })),
                    !carried
                );
                assert_eq!(
                    steps
                        .iter()
                        .filter(|s| s.act == Act::UseItem { slot: 8 })
                        .count(),
                    3
                );
                assert!(failure.iter().any(|s| matches!(s.act, Act::Hit { .. })));
                assert_eq!(steps.last(), Some(&hear(None, "Escaped · Bot")));
                assert_eq!(
                    failure.last(),
                    Some(&hear(None, "The last heartbeat stopped"))
                );
            }
        }
    }
}
