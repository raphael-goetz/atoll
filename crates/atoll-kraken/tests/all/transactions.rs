//! Race and replay tests using the storage conformance suite's barrier and
//! reopen pattern against real schema, content and index writes.

use std::{sync::Barrier, thread, time::Duration};

use atoll_kraken::{ContentRevision, Kraken, ListFilter, Schema};
use atoll_store::{EventStream, ReadTransaction, Storage, Store, Table};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use serde_json::json;
use tokio::time::timeout;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn race(
    write: impl Fn(u32) -> atoll_kraken::Result<ContentRevision> + Sync,
) -> (ContentRevision, ApiError) {
    let start = Barrier::new(2);
    let results = thread::scope(|scope| {
        let writers = [0, 1].map(|n| {
            let start = &start;
            let write = &write;
            scope.spawn(move || {
                start.wait();
                write(n)
            })
        });
        writers.map(|writer| {
            writer
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    });
    match results {
        [Ok(winner), Err(loser)] | [Err(loser), Ok(winner)] => (winner, loser),
        _ => panic!("expected exactly one committed write"),
    }
}

#[test]
fn one_key_owner_and_one_winner_per_expected_revision() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_schema(Schema::new("card", 1, json!({})))?;
    let (created, duplicate) =
        race(|n| cms.create("hub:card".parse().unwrap(), "card", 1, json!(n)));
    assert_eq!(duplicate.code, ErrorCode::Conflict);
    assert_eq!(cms.get_by_key(&created.key, None)?.unwrap(), created);
    let (updated, stale) = race(|n| cms.update(created.id, 1, 1, json!(n + 10)));
    assert_eq!(stale.code, ErrorCode::Conflict);
    assert_eq!(stale.details, json!({"expected":1, "actual":2}));
    assert_eq!(updated.parent, Some(1));
    assert_eq!(cms.get(created.id, None)?.unwrap(), updated);
    assert_eq!(cms.get(created.id, Some(1))?.unwrap(), created);
    assert_eq!(cms.history(created.id, 10, None)?.items.len(), 2);
    assert_eq!(
        cms.list(&ListFilter::Schema("card".into()), 10, None)?
            .items
            .len(),
        1
    );
    Ok(())
}

#[test]
fn concurrent_edges_cannot_close_a_cycle() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let mut schema = Schema::new("menu", 1, json!({}));
    schema.references.insert("/next".into(), "menu".into());
    cms.register_schema(schema)?;
    let a = cms.create("hub:a".parse()?, "menu", 1, json!({}))?;
    let b = cms.create("hub:b".parse()?, "menu", 1, json!({}))?;
    let (saved, cycle) = race(|n| {
        let (source, target) = if n == 0 { (a.id, b.id) } else { (b.id, a.id) };
        cms.update(source, 1, 1, json!({"next":target}))
    });
    assert_eq!(cycle.code, ErrorCode::InvalidInput);
    assert_eq!(cycle.details["path"], "/next");
    let other = cms.get(saved.dependencies[0].id, None)?.unwrap();
    assert_eq!(other.revision, 1);
    assert!(other.dependencies.is_empty());
    Ok(())
}

#[tokio::test]
async fn reopen_and_replay_only_committed_changes_in_order() -> TestResult {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let cms = Kraken::new(Store::open(dir.path())?, network);
    let schema = Schema::new("card", 1, json!({"type":"string"}));
    cms.register_schema(schema.clone())?;
    assert!(cms.register_schema(schema).is_err());
    let first = cms.create("hub:card".parse()?, "card", 1, json!("first"))?;
    assert!(
        cms.create(first.key.clone(), "card", 1, json!("duplicate"))
            .is_err()
    );
    assert!(cms.update(first.id, 1, 1, json!(false)).is_err());
    let second = cms.update(first.id, 1, 1, json!("second"))?;
    assert!(cms.delete(first.id, 1).is_err());
    let third = cms.rename(first.id, 2, "hub:new".parse()?)?;
    let fourth = cms.delete(first.id, 3)?;
    drop(cms);

    let store = Store::open(dir.path())?;
    let mut log = store.subscribe_from(0);
    let cms = Kraken::new(store.clone(), network);
    assert_eq!(cms.get(first.id, None)?.unwrap(), fourth);
    drop(cms);
    drop(store);
    let mut events = Vec::new();
    while let Some(event) = timeout(Duration::from_secs(10), log.recv()).await?? {
        events.push(event);
    }
    assert_eq!(events.len(), 5);
    assert_eq!(events[0].seq, 1);
    assert_eq!(events[0].topic, "kraken.schema.registered");
    assert_eq!(
        events[0].payload,
        json!({"network":network, "schema":"card", "schema_version":1})
    );
    for (topic, entry) in [
        ("kraken.content.created", first),
        ("kraken.content.updated", second),
        ("kraken.content.renamed", third),
        ("kraken.content.deleted", fourth),
    ] {
        let event = &events[entry.revision as usize];
        assert_eq!(event.seq, entry.revision + 1);
        assert_eq!(event.topic, topic);
        assert_eq!(
            event.payload,
            json!({
                "network":network, "id":entry.id, "revision":entry.revision,
                "schema":entry.schema, "schema_version":entry.schema_version, "digest":entry.digest,
            })
        );
    }
    Ok(())
}

#[test]
fn late_revision_write_failure_rolls_back_keys_and_membership() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_schema(Schema::new("card", 1, json!({})))?;
    // Simulate a newer on-disk revision table. Its first write fails after
    // both index edits have been staged in this transaction.
    let incompatible: Table<str, ()> = Table::new("kraken.revisions", 2);
    store.migrate(incompatible, &[])?;
    assert_eq!(
        cms.create("hub:card".parse()?, "card", 1, json!({}))
            .unwrap_err()
            .code,
        ErrorCode::Internal
    );
    for table in [
        "kraken.keys",
        "kraken.members",
        "kraken.heads",
        "kraken.blobs",
    ] {
        assert_eq!(store.read(|tx| tx.schema_version(table))?, None);
    }
    Ok(())
}
