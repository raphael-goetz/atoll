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

fn wait(ticks: u32) -> Step {
    Step {
        told: None,
        act: Act::Wait { ticks },
    }
}

// Either bot can be drawn. An attack on oneself always skips the step.
fn fight(steps: &mut Vec<Step>, who: &str, hits: usize) {
    for _ in 0..hits {
        steps.push(wait(14));
        for target in [1, 2] {
            steps.push(Step {
                told: Some(who.into()),
                act: Act::Hit { target },
            });
        }
    }
}

fn script(
    seed: u64,
    solo: bool,
    dealt: usize,
    required: usize,
    turn_ticks: u32,
    health: usize,
    damage: usize,
) -> Option<(Vec<Step>, Vec<Step>)> {
    let platform = manor::generate(seed);
    let map = &platform.metadata;
    let terrain = terrain(&platform);
    let haunted = tile(map.spawns.get("haunted_1")?.position.xyz);
    let ghost = tile(map.spawns.get("ghost_1")?.position.xyz);
    let locks = sites(map, "lock");
    // Match Ctx::rng() in round one, then plan the walk from the cellar
    // upwards. The haunted can reach the first vault while the doors close.
    let mut rng = rng::Rng::new(seed.wrapping_mul(0x0100_0000_01B3).wrapping_add(1));
    let block = |i: usize| tile(map.objectives[locks[i]].position.xyz);
    let mut order = route::draw((0..locks.len()).map(|i| block(i)[1]), |v| rng.shuffle(v));
    order.truncate(dealt);
    order.sort_by_key(|&i| block(i)[1]);
    let night = hear(None, "The night begins");
    let mut steps = vec![if solo {
        hear(None, HAUNTED)
    } else {
        night.clone()
    }];
    let mut from = haunted;
    for (turn, &i) in order.get(..required)?.iter().enumerate() {
        let approach = tile(map.markers.get(locks[i])?.position.xyz);
        let target = block(i);
        steps.extend(
            path(&terrain, from, approach)?
                .into_iter()
                .map(|p| walk(HAUNTED, centre(p))),
        );
        if solo && turn == 0 {
            steps.push(night.clone());
        }
        // Select the key, then walk a short straight line facing the keyhole.
        steps.push(use_item(8));
        let face = |distance: f64| {
            let mut at = centre(approach);
            for axis in [0, 2] {
                at[axis] += distance * f64::from(target[axis] - approach[axis]);
            }
            walk(HAUNTED, at)
        };
        let click = Step {
            told: Some(HAUNTED.into()),
            act: Act::UseBlock {
                at: Place {
                    setting: "origin".into(),
                    offset: centre(target),
                },
            },
        };
        steps.extend([face(-0.125), face(0.), click.clone()]);
        if solo && turn > 0 {
            // Recover from a push during the turn. Walking towards the
            // keyhole preserves aim if the first turn is still in progress.
            // An open vault cannot take a second key.
            steps.extend([wait(turn_ticks + 2), face(0.), face(0.125), click]);
        }
        steps.push(hear(Some(HAUNTED), "Key turned"));
        from = approach;
    }
    steps.push(hear(None, "The lights are on"));
    let mut failure = vec![night];
    if solo {
        // Wait for contact on each new approach. A swing into empty space
        // does not count towards bringing down the house.
        for hit in 1..=3 {
            steps.extend([hear(None, "Strike now"), use_item(1)]);
            if hit < 3 {
                steps.push(hear(None, &format!("Hit {hit} of 3")));
            }
        }
        failure.push(hear(None, "The house wins"));
    } else {
        steps.push(use_item(1));
        steps.extend(
            path(&terrain, from, ghost)?
                .into_iter()
                .map(|p| walk(HAUNTED, centre(p))),
        );
        fight(&mut steps, HAUNTED, health.div_ceil(6));
        failure.extend(
            path(&terrain, ghost, haunted)?
                .into_iter()
                .map(|p| walk(GHOST, centre(p))),
        );
        fight(&mut failure, GHOST, 20_usize.div_ceil(damage));
        failure.push(hear(None, "The ghosts win"));
    }
    steps.push(hear(None, "The haunted win"));
    Some((steps, failure))
}

pub(in crate::games::template) fn scenario(settings: &Settings, seed: u64) -> Scenario {
    let setting = |name: &str, fallback| {
        settings
            .get(name)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(fallback)
    };
    let solo = setting("house", 1) != 0;
    let dealt = route::keys(setting("keys", 0), 1);
    let required = (dealt * setting("quota", 75).clamp(50, 100)).div_ceil(100);
    // A disconnected manor must fail validation with an empty route.
    let (steps, failure) = script(
        seed,
        solo,
        dealt,
        required,
        setting("turn_seconds", 3).clamp(1, 10) as u32 * 20,
        setting("ghost_health", 16).clamp(20, 40),
        setting("ghost_damage", 7).clamp(2, 20),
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
    use std::collections::BTreeSet;

    #[test]
    fn seeded_walks_turn_distinct_vaults_then_defeat_the_hunter() {
        for seed in [0, 1, 2, 9, 17, 91, u64::MAX] {
            for (house, keys, quota, required) in [
                ("0", "1", "75", 1),
                ("1", "0", "75", 3),
                ("2", "3", "50", 2),
                ("0", "4", "100", 4),
            ] {
                let settings = Settings::from([
                    ("origin".into(), "0 0 0".into()),
                    ("house".into(), house.into()),
                    ("keys".into(), keys.into()),
                    ("quota".into(), quota.into()),
                    ("ghost_health".into(), "40".into()),
                    ("ghost_damage".into(), "2".into()),
                ]);
                let suite = scenario(&settings, seed);
                suite.check(&settings).unwrap();
                let steps = &suite.steps;
                let lights = steps
                    .iter()
                    .position(|s| *s == hear(None, "The lights are on"))
                    .unwrap();
                let vaults = steps[..lights]
                    .iter()
                    .filter_map(|s| {
                        let Act::UseBlock { at } = &s.act else {
                            return None;
                        };
                        at.block(&settings)
                    })
                    .collect::<BTreeSet<_>>();
                assert_eq!(vaults.len(), required);
                assert_eq!(steps.last(), Some(&hear(None, "The haunted win")));
                if house == "0" {
                    assert!(
                        steps[lights..]
                            .iter()
                            .any(|s| matches!(s.act, Act::Hit { .. }))
                    );
                    assert!(
                        suite
                            .failure
                            .iter()
                            .any(|s| matches!(s.act, Act::Hit { .. }))
                    );
                } else {
                    assert_eq!(
                        steps[lights..]
                            .iter()
                            .filter(|s| s.act == Act::UseItem { slot: 1 })
                            .count(),
                        3
                    );
                    assert_eq!(suite.failure.last(), Some(&hear(None, "The house wins")));
                }
            }
        }
    }
}
