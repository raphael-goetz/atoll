// Own test program: an optional import benchmark over private worlds.
//! Optional read-only import benchmark. Paths and uploaded content are never logged.

use std::{env, time::Instant};

use atoll_store::Store;
use atoll_world::{MapStore, chunk::ChunkKind};

#[test]
#[ignore = "set ATOLL_WORLD_CORPUS to a platform-separated list of private world roots"]
fn local_corpus() -> Result<(), Box<dyn std::error::Error>> {
    let paths = env::var_os("ATOLL_WORLD_CORPUS").ok_or("missing ATOLL_WORLD_CORPUS")?;
    let mut worlds = 0;
    for root in env::split_paths(&paths) {
        worlds += 1;
        let temp = tempfile::tempdir()?;
        let maps = MapStore::new(Store::open(temp.path())?);
        let start = Instant::now();
        let staged = maps.stage_directory(&root)?;
        let elapsed = start.elapsed();
        let manifest = maps.manifest(staged.id())?;
        let mut counts = [0; 3];
        for index in manifest.regions.values() {
            let region = maps.index(*index)?;
            let channel = match region.kind {
                ChunkKind::Terrain => 0,
                ChunkKind::Entities => 1,
                ChunkKind::Poi => 2,
            };
            counts[channel] += region.slots.len();
        }
        let [terrain, entities, poi] = counts;
        println!(
            "world {worlds}, data version {}, terrain {terrain}, entities {entities}, POI {poi}, import and verify {elapsed:.3?}",
            manifest.data_version
        );
    }
    assert!(worlds > 0);
    Ok(())
}
