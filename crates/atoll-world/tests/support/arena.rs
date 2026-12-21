// A materialized world with one complete Anvil chunk and four safe player
// starts. Shared with allocation and operation tests through the public API.
use std::fs;

use atoll_store::{Storage, Store};
use atoll_world::{MapStore, Prepared, ValidationProfile};

include!("arena_data.rs");

pub(crate) fn arena(store: &Store) -> (Prepared, ValidationProfile) {
    stage(store, false)
}

pub(crate) fn stage(store: &Store, blocked: bool) -> (Prepared, ValidationProfile) {
    let maps = MapStore::new(store.clone());
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("region")).unwrap();
    fs::write(
        root.path().join("level.dat"),
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\x0a\0\x07Version\x08\0\x04Name\0\x0626.4.1\0\0",
    )
    .unwrap();
    let terrain = terrain(blocked);
    let mut region = vec![0; 8192];
    region[..4].copy_from_slice(&[0, 0, 2, 1]);
    region.extend((terrain.len() as u32 + 1).to_be_bytes());
    region.push(3);
    region.extend(terrain);
    region.resize(12288, 0);
    fs::write(root.path().join("region/r.0.0.mca"), region).unwrap();
    let base = maps.stage_directory(root.path()).unwrap();
    let mut metadata = maps.metadata(base.id()).unwrap();
    starts(&mut metadata);
    (
        maps.stage_metadata(base.id(), &metadata).unwrap(),
        ValidationProfile::vanilla(store.blobs().put(b"runtime").unwrap()),
    )
}
