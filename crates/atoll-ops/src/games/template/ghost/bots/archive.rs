//! Run the real planner on an external world and its unmodified places.
//! Keep map archives outside the checkout.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::PathBuf,
};

use atoll_store::Store;
use atoll_world::{MapMetadata, MapStore};

use super::{
    super::{Settings, numbers, places, sites},
    pinned, pinned_blocks,
    terrain::Grid,
};
use crate::games::Act;

#[test]
#[ignore = "Set ATOLL_TEST_MAP_DIR to a directory with world.zip and places.json"]
fn imported_house_walks() {
    let input = PathBuf::from(std::env::var_os("ATOLL_TEST_MAP_DIR").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let maps = MapStore::new(store.clone());
    let world = maps
        .stage_zip(File::open(input.join("world.zip")).unwrap())
        .unwrap();
    let places_file = File::open(input.join("places.json")).unwrap();
    let metadata: MapMetadata = serde_json::from_reader(places_file).unwrap();
    let revision = maps.stage_metadata(world.id(), &metadata).unwrap().id();
    let map = maps.metadata(revision).unwrap();
    assert!(map == metadata);
    let mut settings: Settings = numbers()
        .into_iter()
        .map(|field| (field.name.into(), field.default.to_string()))
        .collect();
    settings.insert("origin".into(), "0 0 0".into());
    settings.insert("kit.haunted".into(), "haunted".into());
    settings.insert("kit.ghost".into(), "ghost".into());
    places(&mut settings, &map).unwrap();

    let tile = |point: [f64; 3]| point.map(|axis| axis.floor() as i32);
    let locks: BTreeMap<_, _> = sites(&map, "lock")
        .into_iter()
        .map(|id| {
            (
                tile(map.objectives[id].position.xyz),
                tile(map.markers[id].position.xyz),
            )
        })
        .collect();
    let mut failure = None;
    let mut grid = Grid::new(pinned_blocks(&maps, revision, &mut failure));
    let start = tile(map.spawns["haunted_1"].position.xyz);
    let reachable = locks
        .values()
        .filter(|&&at| grid.path(start, at).is_some())
        .count();
    let floors = locks.values().map(|at| at[1]).collect::<BTreeSet<_>>();
    println!(
        "{reachable}/{} locks reachable, {} floors, {} lamps, {} settings",
        locks.len(),
        floors.len(),
        sites(&map, "lamp").len(),
        settings.len()
    );
    drop(grid);
    assert!(failure.is_none());
    assert!(reachable >= 3);
    for house in ["1", "0"] {
        settings.insert("house".into(), house.into());
        let suite = pinned(&store, revision, &settings, 1).unwrap().unwrap();
        suite.check(&settings).unwrap();
        let mut stood = start;
        let mut clicked = BTreeSet::new();
        for step in &suite.steps {
            match &step.act {
                Act::Walk { to } => stood = to.block(&settings).unwrap(),
                Act::UseBlock { at } => {
                    let block = at.block(&settings).unwrap();
                    if let Some(approach) = locks.get(&block) {
                        assert!(stood == *approach, "A key was used away from its marker.");
                        clicked.insert(block);
                    }
                }
                _ => {}
            }
        }
        assert_eq!(clicked.len(), 3);
        let visited = clicked.iter().map(|p| locks[p][1]).collect::<BTreeSet<_>>();
        println!(
            "{} bots, {} locks on {} floors, {} winning steps, {} losing steps",
            suite.players,
            clicked.len(),
            visited.len(),
            suite.steps.len(),
            suite.failure.len()
        );
    }
}

#[test]
fn the_walk_uses_the_saved_floor_and_the_saved_lock_positions() {
    use atoll_world::{Cuboid, Platform, manor};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let maps = MapStore::new(store.clone());
    let mut map = manor::generate(1).metadata;
    map.spawns.get_mut("haunted_1").unwrap().position.xyz = [-7.5, 64., 0.5];
    map.objectives
        .retain(|id, _| matches!(id.as_str(), "lock_1" | "lock_2" | "lock_3" | "lock_4"));
    for i in 1..=4 {
        let id = format!("lock_{i}");
        let x = -7.5 + f64::from(i);
        map.markers.get_mut(&id).unwrap().position.xyz = [x, 64., 0.5];
        map.objectives.get_mut(&id).unwrap().position.xyz = [x, 65., 1.5];
    }
    let mut house = Platform {
        spawn: [-8, 64, 0],
        metadata: map,
        blocks: vec![Cuboid {
            min: [-8, 63, 0],
            max: [-5, 63, 1],
            block: "minecraft:stone",
        }],
    };
    let saved = maps.stage_platform(&house).unwrap();
    house.blocks[0].max[0] = -6;
    let broken = maps.stage_platform(&house).unwrap();
    let settings = Settings::from([("origin".into(), "0 0 0".into())]);
    let problem = pinned(&store, broken.id(), &settings, 1)
        .unwrap()
        .unwrap_err();
    assert!(problem.message.contains("lock_3") && problem.message.contains("lock_4"));
    let walk = pinned(&store, saved.id(), &settings, 1).unwrap().unwrap();
    let clicked = walk
        .steps
        .iter()
        .filter_map(|s| match &s.act {
            Act::UseBlock { at } => at.block(&settings),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(
        clicked,
        BTreeSet::from([[-7, 65, 1], [-6, 65, 1], [-5, 65, 1]])
    );
}
