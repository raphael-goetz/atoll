//! Exercise durable pins and the boundary between private storage and public downloads.
#![cfg(test)]

use std::time::Duration;

use atoll_content::ContentSet;
use atoll_pack::{
    compiler::{CompileOptions, CompiledPack, PackManifest, Target, compile},
    host::{HostError, PackHost, PublicBaseUrl, retained_blobs},
};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::ReleaseId;

const CURRENT: Target = Target::Java26_4_1;
const FIXTURE: Target = Target::Java1_21_4;

fn build(store: &Store, target: Target, required: bool) -> CompiledPack {
    compile(
        &ContentSet::default(),
        store.blobs(),
        CompileOptions {
            required,
            ..CompileOptions::new(target)
        },
    )
    .unwrap()
}

#[test]
fn pins_are_immutable_per_scope_and_target_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let release = ReleaseId::generate();
    let store = Store::open(dir.path()).unwrap();
    let host = PackHost::new(store.clone());
    let first = build(&store, CURRENT, true);
    let alternative = build(&store, CURRENT, false);
    let fixture = build(&store, FIXTURE, true);
    let manifest = host.stage("local", release, &first).unwrap();
    assert_eq!(manifest, host.stage("local", release, &first).unwrap());
    assert!(matches!(
        host.stage("local", release, &alternative),
        Err(HostError::Conflict)
    ));
    host.stage("other", release, &alternative).unwrap();
    host.stage("local", release, &fixture).unwrap();
    assert!(matches!(
        host.item_registry("local", release, CURRENT),
        Err(HostError::NotFound)
    ));
    let published = host.publish("local", release, CURRENT).unwrap();
    assert_eq!(published, host.publish("local", release, CURRENT).unwrap());
    assert_eq!(published.manifest, manifest);
    assert!(host.list("other").unwrap().is_empty());
    assert!(host.open(fixture.manifest.pack.blake3).unwrap().is_none());
    let stored: PackManifest =
        serde_json::from_slice(&store.blobs().get(manifest).unwrap()).unwrap();
    stored
        .verify(&first.zip, &store.blobs().get(published.registry).unwrap())
        .unwrap();
    assert_eq!(first.manifest, stored);
    assert!(host.open(manifest).unwrap().is_none());
    assert!(host.open(published.registry).unwrap().is_none());
    let roots = store.read(retained_blobs).unwrap();
    store.blobs().put(b"unreferenced").unwrap();
    assert_eq!(store.blobs().gc(&roots, Duration::ZERO).unwrap(), 1);
    drop(host);
    drop(store);

    let reopened = PackHost::new(Store::open(dir.path()).unwrap());
    assert_eq!(reopened.list("local").unwrap(), [published]);
    assert_eq!(
        reopened.item_registry("local", release, CURRENT).unwrap(),
        first.manifest.item_registry(&first.registry).unwrap()
    );
    for (scope, target) in [("other", CURRENT), ("local", FIXTURE)] {
        assert!(matches!(
            reopened.item_registry(scope, release, target),
            Err(HostError::NotFound)
        ));
    }
    let reader = reopened.open(first.manifest.pack.blake3).unwrap().unwrap();
    assert_eq!(reader.read_chunk(0, usize::MAX).unwrap(), first.zip);
    assert!(reader.read_chunk(u64::MAX, 1).unwrap().is_empty());
    assert_eq!(
        reopened.publish("local", release, FIXTURE).unwrap().target,
        FIXTURE
    );
    assert!(!reopened.publish("other", release, CURRENT).unwrap().packs[0].required);
}

#[test]
fn refused_builds_and_missing_artifacts_cannot_open_an_address() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = PackHost::new(store.clone());
    let release = ReleaseId::generate();
    let mut pack = build(&store, CURRENT, true);
    let digest = pack.manifest.pack.blake3;
    pack.zip[0] ^= 1;
    assert!(matches!(
        host.stage("local", release, &pack),
        Err(HostError::InvalidBuild(_))
    ));
    assert!(matches!(
        host.publish("local", release, CURRENT),
        Err(HostError::NotFound)
    ));
    pack.zip[0] ^= 1;
    host.stage("local", release, &pack).unwrap();
    let mut roots = store.read(retained_blobs).unwrap();
    assert!(roots.remove(&digest));
    assert_eq!(store.blobs().gc(&roots, Duration::ZERO).unwrap(), 1);
    assert!(matches!(
        host.publish("local", release, CURRENT),
        Err(HostError::Artifact(_))
    ));
    assert!(host.list("local").unwrap().is_empty());
    assert!(host.open(digest).unwrap().is_none());
    host.stage("local", release, &pack).unwrap();
    host.publish("local", release, CURRENT).unwrap();
    assert!(host.open(digest).unwrap().is_some());
}

#[test]
fn public_addresses_are_absolute_and_do_not_embed_authority_or_query_data() {
    let id = BlobId::digest(b"zip");
    let base: PublicBaseUrl = "https://cdn.invalid/root///".parse().unwrap();
    assert_eq!(
        base.pack_url(id),
        format!("https://cdn.invalid/root/packs/{id}.zip")
    );
    for invalid in [
        "",
        "/packs",
        "file:///data",
        "ftp://cdn.invalid",
        "https://user@cdn.invalid",
        "https://cdn.invalid/?query",
        "https://cdn.invalid/#fragment",
        "http://cdn.invalid/\n",
    ] {
        assert!(invalid.parse::<PublicBaseUrl>().is_err());
    }
}

#[test]
fn failed_receipt_rolls_back_the_candidate_index_and_all_archive_pins() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = PackHost::new(store.clone());
    let release = ReleaseId::generate();
    let pack = build(&store, CURRENT, true);
    let proof = host.prepare_stage("local", release, &pack).unwrap();
    let failed: atoll_store::Result<()> = store.write(|tx| {
        assert!(proof.commit(tx)?.is_some());
        Err(atoll_types::ApiError::new(atoll_types::ErrorCode::Unavailable, "Audit failed").into())
    });
    assert!(failed.is_err());
    assert!(matches!(
        host.publish("local", release, CURRENT),
        Err(HostError::NotFound)
    ));
    assert!(store.read(retained_blobs).unwrap().is_empty());
    assert!(store.write(|tx| proof.commit(tx)).unwrap().is_some());
    assert!(host.open(pack.manifest.pack.blake3).unwrap().is_none());
}
