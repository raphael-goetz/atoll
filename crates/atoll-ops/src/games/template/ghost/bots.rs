//! A bot has to walk around the furniture, even when the seed moves a door.
//! Plan the route once when making the suite. Both the simulation and the
//! server then see the very same ordinary walk, use and attack steps.

#[cfg(test)]
mod archive_tests;
mod terrain;

use std::collections::BTreeSet;
use terrain::{Grid, Move};

use atoll_world::MapMetadata;

use super::{Issue, Settings, sites};
use crate::games::{Act, Expect, Place, Scenario, Step};

// Reuse the guest's exact deterministic draw without pulling WIT bindings
// into the operation registry.
#[allow(dead_code, unreachable_pub)]
#[path = "../../../../../atoll-game-sdk/src/rng.rs"]
mod rng;
use super::route;

type Tile = [i32; 3];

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

fn click(who: &str, at: Tile) -> Step {
    Step {
        told: Some(who.into()),
        act: Act::UseBlock {
            at: Place {
                setting: "origin".into(),
                offset: centre(at),
            },
        },
    }
}

fn follow(steps: &mut Vec<Step>, opened: &mut BTreeSet<Tile>, who: &str, path: Vec<Move>) {
    for movement in path {
        match movement {
            Move::Walk(at) => steps.push(walk(who, at)),
            Move::Open(at) if opened.insert(at) => {
                steps.push(Step {
                    told: Some(who.into()),
                    act: Act::UseItem { slot: 7 },
                });
                steps.push(click(who, at));
            }
            Move::Open(_) => {}
        }
    }
}

fn length(start: Tile, route: &[Move]) -> f64 {
    let mut at = centre(start);
    let mut distance = 0.;
    for step in route {
        if let Move::Walk(p) = step {
            distance += (p[0] - at[0]).hypot(p[1] - at[1]).hypot(p[2] - at[2]);
            at = *p;
        }
    }
    distance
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

fn unreachable(ids: &[&str]) -> Issue {
    Issue::new(
        "/map/markers",
        format!("The bots cannot reach {}.", ids.join(", ")),
    )
}

// The picker knows the terrain but not the hand size. At publication try
// a single proof for every draw first. If vaults compete for a passage,
// keep only real, floor-balanced deals whose approaches remain connected.
pub(in crate::games) fn check_vaults<S: AsRef<str>>(
    map: &MapMetadata,
    mut block: impl FnMut(Tile) -> Option<S>,
    rules: Option<(&Settings, usize)>,
) -> Result<Option<String>, Issue> {
    let start = map
        .spawns
        .get("haunted_1")
        .ok_or_else(|| unreachable(&["haunted_1"]))?;
    let from = tile(start.position.xyz);
    let bounds = map
        .dimensions
        .get("minecraft:overworld")
        .and_then(|d| d.bounds);
    let locks = sites(map, "lock");
    let number = |name: &str| {
        rules
            .and_then(|(settings, _)| settings.get(name))
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0)
    };
    let haunted = |n| route::haunted(n, number("ghosts"), number("house") as u8);
    // The guest cycles through these in numeric order. A smaller game
    // need not use every start offered by the map.
    let mut starts = sites(map, "haunted");
    starts.truncate(rules.map_or(1, |(_, players)| haunted(players)));
    let all: Vec<_> = (0..locks.len()).collect();
    let vault = |i: usize| tile(map.objectives[locks[i]].position.xyz);
    let mut check = |occupied: &[usize], targets: &[usize]| {
        let mut grid = Grid::new(&mut block).within(bounds);
        for &i in occupied {
            grid.possible_vault(vault(i));
        }
        let mut blocked = Vec::new();
        // The walking graph checks the same clearance in both directions.
        // One flood therefore proves a route from every used spawn to
        // every drawn approach, even on a large imported floor.
        for &id in starts.iter().skip(1) {
            if grid
                .reach(from, tile(map.spawns[id].position.xyz))
                .is_none()
            {
                blocked.push(id);
            }
        }
        for &i in targets {
            let id = locks[i];
            let approach = map.markers.get(id).map(|p| tile(p.position.xyz));
            if approach.and_then(|to| grid.reach(from, to)).is_none() {
                blocked.push(id);
            }
        }
        if blocked.is_empty() {
            Ok(())
        } else {
            Err(unreachable(&blocked))
        }
    };
    let Some((_, players)) = rules else {
        check(&[], &all)?;
        return Ok(None);
    };
    let Err(problem) = check(&all, &all) else {
        return Ok(None);
    };
    check(&[], &all)?;
    let mut largest = 0;
    for n in 1..=players {
        let haunted = haunted(n);
        largest = largest.max(haunted * route::keys(number("keys"), haunted, locks.len()));
    }
    if largest >= locks.len() {
        return Err(problem);
    }
    // At most ten rows of 32 decimal site indices fit one guest setting.
    // Bound the search on large imported worlds, independent of the number
    // of combinations. Every row still covers the full advertised roster.
    let mut rng = rng::Rng::new(1);
    let mut layouts = BTreeSet::new();
    for _ in 0..32 {
        let order = route::draw(all.iter().map(|&i| vault(i)[1]), |v| rng.shuffle(v));
        let drawn = &order[..largest];
        if check(drawn, drawn).is_ok() {
            layouts.insert(
                drawn
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            );
            if layouts.len() == 10 {
                break;
            }
        }
    }
    if layouts.is_empty() {
        // A narrow passage may exclude several sites at once. Try building
        // one safe hand incrementally before giving up on random redraws.
        let mut drawn = Vec::new();
        for i in route::draw(all.iter().map(|&i| vault(i)[1]), |v| rng.shuffle(v)) {
            drawn.push(i);
            if check(&drawn, &drawn).is_err() {
                drawn.pop();
            } else if drawn.len() == largest {
                return Ok(Some(
                    drawn
                        .iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                ));
            }
        }
        return Err(problem);
    }
    Ok(Some(layouts.into_iter().collect::<Vec<_>>().join(";")))
}

pub(in crate::games::template) fn on_map<S: AsRef<str>>(
    settings: &Settings,
    seed: u64,
    map: &MapMetadata,
    block: impl FnMut(Tile) -> Option<S>,
) -> Result<Scenario, Issue> {
    let setting = |name: &str, fallback| {
        settings
            .get(name)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(fallback)
    };
    let solo = setting("house", 1) != 0;
    let dealt = route::keys(setting("keys", 0), 1, sites(map, "lock").len());
    let required = (dealt * setting("quota", 75).clamp(50, 100)).div_ceil(100);
    let turn_ticks = setting("turn_seconds", 3).clamp(1, 10) as u32 * 20;
    let health = setting("ghost_health", 16).clamp(20, 40);
    let damage = setting("ghost_damage", 7).clamp(2, 20);
    let start = |id: &str| {
        map.spawns
            .get(id)
            .map(|p| tile(p.position.xyz))
            .ok_or_else(|| unreachable(&[id]))
    };
    let haunted = start("haunted_1")?;
    let ghost = start("ghost_1")?;
    let locks = sites(map, "lock");
    // Match Ctx::rng() in round one, including the draw on each floor.
    let mut rng = rng::Rng::new(seed.wrapping_mul(0x0100_0000_01B3).wrapping_add(1));
    let vault = |i: usize| tile(map.objectives[locks[i]].position.xyz);
    let order = route::draw((0..locks.len()).map(|i| vault(i)[1]), |v| rng.shuffle(v));
    let order = route::playable(
        order,
        settings.get("vault_draws").map(String::as_str),
        dealt,
    );
    let bounds = map
        .dimensions
        .get("minecraft:overworld")
        .and_then(|d| d.bounds);
    let mut grid = Grid::new(block).within(bounds);
    let mut candidates = Vec::new();
    for &i in order.iter().take(dealt) {
        grid.solid(vault(i));
        let id = locks[i];
        let marker = map.markers.get(id).ok_or_else(|| unreachable(&[id]))?;
        candidates.push((id, tile(marker.position.xyz), vault(i)));
    }
    let night = hear(None, "The night begins");
    let mut steps = vec![if solo {
        hear(None, HAUNTED)
    } else {
        night.clone()
    }];
    let mut from = haunted;
    let mut opened = BTreeSet::new();
    for turn in 0..required {
        // The guest draws at most four vaults for this bot. Compare actual
        // walks from this landing, skipping any disconnected sites.
        let mut blocked = Vec::new();
        let best = candidates
            .iter()
            .enumerate()
            .filter_map(|(i, &(id, at, _))| {
                let Some(path) = grid.path(from, at) else {
                    blocked.push(id);
                    return None;
                };
                Some((i, length(from, &path), path))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if candidates.len() - blocked.len() < required - turn {
            return Err(unreachable(&blocked));
        }
        let (i, _, path) = best.ok_or_else(|| unreachable(&blocked))?;
        let (id, approach, target) = candidates.remove(i);
        follow(&mut steps, &mut opened, HAUNTED, path);
        if solo && turn == 0 {
            steps.push(night.clone());
        }
        // Select the key, then walk a short straight line facing the keyhole.
        steps.push(use_item(8));
        let feet = grid.feet(approach).ok_or_else(|| unreachable(&[id]))?;
        let face = |distance: f64| {
            let mut at = feet;
            for axis in [0, 2] {
                at[axis] += distance * f64::from(target[axis] - approach[axis]);
            }
            // Walk view follows the final displacement. A low keyhole
            // needs a downward pitch even on an otherwise level walk.
            at[1] += distance * (centre(target)[1] - feet[1] - 1.62).min(0.);
            walk(HAUNTED, at)
        };
        let click = click(HAUNTED, target);
        steps.extend([face(-0.125), face(0.), click.clone()]);
        if solo && turn > 0 {
            // Recover from a push during the turn. Walking towards the
            // keyhole preserves aim if the first turn is still in progress.
            // An open vault cannot take a second key.
            steps.extend([wait(turn_ticks + 2), face(-0.125), face(0.), click]);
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
        let meet = grid
            .path(from, ghost)
            .ok_or_else(|| unreachable(&["ghost_1"]))?;
        follow(&mut steps, &mut opened, HAUNTED, meet);
        steps.push(use_item(1));
        fight(&mut steps, HAUNTED, health.div_ceil(6));
        let chase = grid
            .path(ghost, haunted)
            .ok_or_else(|| unreachable(&["haunted_1"]))?;
        follow(&mut failure, &mut BTreeSet::new(), GHOST, chase);
        failure.push(Step {
            told: Some(GHOST.into()),
            act: Act::UseItem { slot: 0 },
        });
        fight(&mut failure, GHOST, 20_usize.div_ceil(damage));
        failure.push(hear(None, "The ghosts win"));
    }
    steps.push(hear(None, "The haunted win"));
    Ok(Scenario {
        players: if solo { 1 } else { 2 },
        steps,
        expect: Expect::Opponents {
            winner: "haunted".into(),
            opponent: "ghost".into(),
        },
        failure,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::definition::pinned_blocks;
    use atoll_store::Store;
    use atoll_world::{MapStore, manor};

    #[test]
    fn a_winnable_walk_does_not_certify_an_unreachable_fourth_vault() {
        let mut map = manor::generate(1).metadata;
        map.dimensions
            .get_mut("minecraft:overworld")
            .unwrap()
            .bounds = None;
        map.spawns.get_mut("haunted_1").unwrap().position.xyz = [300.5, 64., 0.5];
        map.objectives
            .retain(|id, _| matches!(id.as_str(), "lock_1" | "lock_2" | "lock_3" | "lock_4"));
        for i in 1..=4 {
            let id = format!("lock_{i}");
            let x = 300.5 + f64::from(i);
            map.markers.get_mut(&id).unwrap().position.xyz = [x, 64., 0.5];
            map.objectives.get_mut(&id).unwrap().position.xyz = [x, 65., 1.5];
        }
        let settings = Settings::from([("origin".into(), "0 0 0".into())]);
        let floor = |end| {
            move |[x, y, z]: Tile| {
                (y == 63 && z == 0 && (300..=end).contains(&x)).then_some("minecraft:stone")
            }
        };
        let plan = |end| on_map(&settings, 1, &map, floor(end));
        let script = plan(303).unwrap();
        let issue = check_vaults(&map, floor(303), None).unwrap_err();
        assert_eq!(issue.message, "The bots cannot reach lock_4.");
        check_vaults(&map, floor(304), None).unwrap();
        let actual: BTreeSet<_> = script
            .steps
            .iter()
            .filter_map(|s| match &s.act {
                Act::UseBlock { at } => at.block(&settings),
                _ => None,
            })
            .collect();
        assert_eq!(
            actual,
            BTreeSet::from([[301, 65, 1], [302, 65, 1], [303, 65, 1]])
        );
        let issue = plan(302).unwrap_err();
        assert!(issue.message.contains("lock_3") && issue.message.contains("lock_4"));
        assert!(!issue.message.contains("lock_2"));
    }

    #[test]
    fn seeded_walks_turn_distinct_vaults_then_defeat_the_hunter() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let maps = MapStore::new(store.clone());
        for seed in [0, 1, 2, 9, 17, 91, u64::MAX] {
            let platform = manor::generate(seed);
            let world = maps.stage_platform(&platform).unwrap();
            let blocks = pinned_blocks(&store, world.id()).unwrap();
            check_vaults(
                &platform.metadata,
                |at| blocks.get(&at),
                Some((&Settings::new(), 16)),
            )
            .unwrap_or_else(|issue| panic!("seed {seed}: {}", issue.message));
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
                let suite =
                    on_map(&settings, seed, &platform.metadata, |at| blocks.get(&at)).unwrap();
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
