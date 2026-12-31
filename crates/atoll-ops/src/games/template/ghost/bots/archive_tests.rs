//! Run the real planner on an external world and its unmodified places.
//! Keep map archives outside the checkout.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::PathBuf,
};

use atoll_store::{BlobId, Storage, Store, backup::checkpoint_digest};
use atoll_world::{MapMetadata, MapStore};

use super::{
    super::{Settings, sites},
    on_map,
    terrain::Grid,
};
use crate::games::{
    Act, Template, Values,
    definition::{BotMap, Source, generate, pinned_blocks},
};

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
    // A match reads a native save. Use the same writable checkpoint intake
    // as Build, with the imported world unchanged by the editor.
    let record = store
        .write(|tx| Ok(maps.create(tx, "local", "House", None, &world)?))
        .unwrap();
    let workspace = maps.open_workspace("local", record.id, "main").unwrap();
    let root = dir.path().join("build");
    let draft = dir.path().join("import");
    maps.export(world.id(), &draft).unwrap();
    let digest = checkpoint_digest(&draft).unwrap();
    let control = root.join(".atoll");
    fs::create_dir_all(control.join("checkpoints")).unwrap();
    fs::rename(draft, control.join("checkpoints").join(&digest)).unwrap();
    let generation = workspace.generation();
    fs::write(control.join("generation"), generation.to_string()).unwrap();
    fs::write(
        control.join("CURRENT"),
        format!("generation = {generation}\ndigest = \"{digest}\"\n"),
    )
    .unwrap();
    let native = maps
        .checkpoint_writable(&workspace, world.id(), &root, digest.parse().unwrap(), None)
        .unwrap();
    maps.close_workspace(&workspace).unwrap();
    let revision = maps.stage_metadata(native, &metadata).unwrap().id();
    let map = maps.metadata(revision).unwrap();
    assert!(map == metadata);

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
    let blocks = pinned_blocks(&store, revision).unwrap();
    atoll_types::game::check_places_with(
        &Template::GhostHouse.map_places(),
        &serde_json::to_value(&map).unwrap(),
        |at @ [x, y, z]| {
            let safe = blocks.can_stand(at);
            if !safe {
                let column = [y - 1, y, y + 1].map(|h| blocks.get(&[x, h, z]));
                eprintln!("Standing place {at:?} has floor, feet and head {column:?}");
            }
            safe
        },
    )
    .unwrap();
    let runtime = store.blobs().put(b"runtime").unwrap();
    maps.prepare_game_arena(&blocks.snapshot, runtime).unwrap();
    let read = |at| blocks.get(&at);
    let mut grid = Grid::new(read).within(map.dimensions["minecraft:overworld"].bounds);
    // Check the saved approaches here. Generation below verifies the
    // layouts for the actual hand size before planning each bot walk.
    let start = tile(map.spawns["haunted_1"].position.xyz);
    let reachable = locks
        .values()
        .filter(|&&at| grid.path(start, at).is_some())
        .count();
    let floors = locks.values().map(|at| at[1]).collect::<BTreeSet<_>>();
    println!(
        "{reachable}/{} locks reachable, {} floors, {} lamps",
        locks.len(),
        floors.len(),
        sites(&map, "lamp").len()
    );
    drop(grid);
    assert_eq!(reachable, locks.len());
    let map = BotMap {
        metadata: map,
        blocks: Some(blocks),
    };
    for house in [1, 0] {
        let template = Template::GhostHouse;
        let values = template
            .resolve(&Values {
                numbers: BTreeMap::from([("house".into(), house)]),
                ..Values::default()
            })
            .unwrap();
        let manifest = generate(&Source {
            template,
            key: "house",
            name: "House",
            values: &values,
            seed: 1,
            component: BlobId::digest(b"guest"),
            world: revision,
            map: &map,
            pushed: None,
        })
        .unwrap()
        .manifest;
        let settings = manifest.guest.settings;
        let suite = manifest.scenario;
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
    let plan = |world| {
        let map = maps.metadata(world).unwrap();
        let blocks = pinned_blocks(&store, world).unwrap();
        on_map(&settings, 1, &map, |at| blocks.get(&at))
    };
    let problem = plan(broken.id()).unwrap_err();
    assert!(problem.message.contains("lock_3") && problem.message.contains("lock_4"));
    let walk = plan(saved.id()).unwrap();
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
