mod terrain {
    include!("../../../atoll-world/tests/support/arena.rs");
}

// Only a published world can become a map entry.
pub(super) fn reviewed_world(store: &Store, network: NetworkId) -> atoll_world::MapRelease {
    let game = store.blobs().put(b"guest").unwrap();
    published_world(store, network, "arena", Some(game))
}

pub(super) fn published_world(
    store: &Store,
    network: NetworkId,
    name: &str,
    game: Option<atoll_store::BlobId>,
) -> atoll_world::MapRelease {
    use atoll_world::{Decision, MapStore};

    let maps = MapStore::new(store.clone());
    let scope = format!("network:{network}");
    let (base, mut profile) = terrain::arena(store);
    profile.game = game;
    store
        .write(|tx| {
            let map = maps.create(tx, &scope, name, None, &base)?.id;
            maps.configure(tx, &scope, "admin", map, None, &profile)?
                .commit(tx)?;
            let key = maps
                .submit(tx, &scope, "builder", map, "main", base.id())?
                .commit(tx)?
                .key();
            let evidence = maps
                .validate_candidate(tx, &scope, "builder", key)?
                .commit(tx)?;
            maps.review(tx, &scope, "reviewer", key, Decision::Approve)?
                .commit(tx)?;
            Ok(maps
                .publish(tx, &scope, "publisher", key, evidence.digest)?
                .commit(tx)?)
        })
        .unwrap()
}
