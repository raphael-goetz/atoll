//! A bot has to walk around the furniture, even when the seed moves a door.
//! Plan the route once when making the suite. Both the simulation and the
//! server then see the very same ordinary walk, use and attack steps.

#[cfg(test)]
mod archive;
mod terrain;

use std::collections::{BTreeSet, HashMap};
use terrain::{Grid, Move};

use atoll_store::{BlobId, Store};
use atoll_types::{ApiError, ErrorCode};
use atoll_world::{
    MapMetadata, MapStore, Platform,
    chunk::{Chunk, ChunkKind},
    manor,
};

use super::{Issue, Settings, sites};
use crate::games::{Act, Expect, Place, Scenario, Step};

// Reuse the guest's exact deterministic draw without pulling WIT bindings
// into the operation registry.
#[allow(dead_code, unreachable_pub)]
#[path = "../../../../../atoll-game-sdk/src/rng.rs"]
mod rng;
use super::route;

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

/// Load only the chunks visited by this walk. Keep the compact block
/// palettes, dropping raw chunk bytes and any unrelated data as we go.
fn pinned_blocks<'a>(
    maps: &'a MapStore,
    revision: BlobId,
    failure: &'a mut Option<ApiError>,
) -> impl FnMut(Tile) -> Option<String> + 'a {
    let mut chunks = HashMap::new();
    move |[x, y, z]| {
        let key = [x.div_euclid(16), z.div_euclid(16)];
        // Bound memory independently of the size of the saved map.
        if failure.is_some() || (chunks.len() >= 256 && !chunks.contains_key(&key)) {
            return None;
        }
        let sections = chunks.entry(key).or_insert_with(|| {
            match maps.chunk(
                revision,
                "minecraft:overworld",
                ChunkKind::Terrain,
                key[0],
                key[1],
            ) {
                Ok(Chunk::Present(data)) => data.sections,
                Ok(Chunk::Empty(_) | Chunk::Absent) => Default::default(),
                Ok(Chunk::Corrupt(_) | Chunk::Unsupported(_)) => {
                    *failure = Some(ApiError::new(
                        ErrorCode::InvalidInput,
                        format!("Cannot read the terrain at {x}, {z}."),
                    ));
                    Default::default()
                }
                Err(error) => {
                    *failure = Some(error.into());
                    Default::default()
                }
            }
        });
        let palette = sections.get(&y.div_euclid(16))?.blocks.as_ref()?;
        let [u, v, w] = [x, y, z].map(|n| n.rem_euclid(16) as u8);
        let state = palette.get(u, v, w)?;
        if state.properties.is_empty() {
            return Some(state.name.clone());
        }
        let props = state
            .properties
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>();
        Some(format!("{}[{}]", state.name, props.join(",")))
    }
}

pub(in crate::games) fn pinned(
    store: &Store,
    revision: BlobId,
    settings: &Settings,
    seed: u64,
) -> Result<Result<Scenario, Issue>, ApiError> {
    let maps = MapStore::new(store.clone());
    let map = maps.metadata(revision)?;
    let mut failure = None;
    let result = on_map(
        settings,
        seed,
        &map,
        pinned_blocks(&maps, revision, &mut failure),
    );
    failure.map_or(Ok(result), Err)
}

fn unreachable(ids: &[&str]) -> Issue {
    Issue::new(
        "/map/markers",
        format!("The bots cannot reach {}.", ids.join(", ")),
    )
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

pub(in crate::games::template) fn scenario(settings: &Settings, seed: u64) -> Scenario {
    let platform = manor::generate(seed);
    let blocks = terrain(&platform);
    on_map(settings, seed, &platform.metadata, |p| {
        blocks.get(&p).copied()
    })
    .unwrap_or_else(|_| Scenario {
        players: 1,
        steps: Vec::new(),
        failure: Vec::new(),
        expect: Expect::Winner { name: None },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reachable_drawn_vaults_count_towards_the_quota() {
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
        let plan = |end| {
            on_map(&settings, 1, &map, |[x, y, z]| {
                (y == 63 && z == 0 && (300..=end).contains(&x)).then_some("minecraft:stone")
            })
        };
        let script = plan(303).unwrap();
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
