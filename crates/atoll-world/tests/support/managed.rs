// Both kinds of publication have the same roster and runtime. Only the
// authored platform is ready for direct delivery to a managed server.
include!("arena.rs");

pub(crate) fn managed(store: &Store) -> (Prepared, ValidationProfile) {
    let maps = MapStore::new(store.clone());
    let mut metadata = MapMetadata::default();
    starts(&mut metadata);
    let base = maps
        .stage_platform(&atoll_world::Platform {
            metadata,
            spawn: [2, 64, 2],
            blocks: vec![atoll_world::Cuboid {
                min: [0, 63, 0],
                max: [15, 63, 15],
                block: "minecraft:stone",
            }],
        })
        .unwrap();
    (
        base,
        ValidationProfile::vanilla(store.blobs().put(b"runtime").unwrap()),
    )
}
