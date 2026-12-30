//! Run the real planner on an external world and its unmodified places.
//! Keep map archives outside the checkout.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::File,
    path::PathBuf,
};

use atoll_store::{BlobId, Store};
use atoll_world::{MapMetadata, MapStore, chunk::ChunkKind};

use super::{
    super::{Settings, numbers, places, sites},
    on_map,
    terrain::Grid,
};
use crate::games::Act;

fn blocks(maps: &MapStore, revision: BlobId) -> HashMap<[i32; 3], String> {
    let mut terrain = HashMap::new();
    for &id in maps.manifest(revision).unwrap().regions.values() {
        let region = maps.index(id).unwrap();
        if region.dimension != "minecraft:overworld" || region.kind != ChunkKind::Terrain {
            continue;
        }
        for &slot in region.slots.keys() {
            let x = region.region[0] * 32 + i32::from(slot % 32);
            let z = region.region[1] * 32 + i32::from(slot / 32);
            let chunk = maps
                .chunk(revision, &region.dimension, region.kind, x, z)
                .unwrap()
                .into_data()
                .unwrap();
            for (y, section) in chunk.sections {
                let Some(palette) = section.blocks else {
                    continue;
                };
                for i in 0..4096 {
                    let [u, v, w] = [i % 16, i / 256, (i / 16) % 16];
                    let state = palette.get(u as u8, v as u8, w as u8).unwrap();
                    if state.name == "minecraft:air" {
                        continue;
                    }
                    let mut text = state.name.clone();
                    if !state.properties.is_empty() {
                        let props = state
                            .properties
                            .iter()
                            .map(|(key, value)| format!("{key}={value}"))
                            .collect::<Vec<_>>();
                        text.push_str(&format!("[{}]", props.join(",")));
                    }
                    terrain.insert([16 * x + u, 16 * y + v, 16 * z + w], text);
                }
            }
        }
    }
    terrain
}

#[test]
#[ignore = "Set ATOLL_TEST_MAP_DIR to a directory with world.zip and places.json"]
fn imported_house_walks() {
    let input = PathBuf::from(std::env::var_os("ATOLL_TEST_MAP_DIR").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let maps = MapStore::new(Store::open(dir.path()).unwrap());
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
    let terrain = blocks(&maps, revision);
    let read = |at| terrain.get(&at).map(String::as_str);
    let mut grid = Grid::new(read);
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
    assert!(reachable >= 3);
    for house in ["1", "0"] {
        settings.insert("house".into(), house.into());
        let suite = on_map(&settings, 1, &map, read).unwrap();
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
