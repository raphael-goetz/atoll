//! Shared adapter contract. Each test receives an empty store or a factory that
//! reopens the same database and blob directory, with no redb calls in the suite.

use std::{
    collections::HashSet,
    fs, io,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, SystemTime},
};

use atoll_store::{
    BlobError, BlobId, Error, Event, EventStream, Migration, ReadTransaction, Result, Storage,
    Table, WriteTransaction,
};
use atoll_types::{ApiError, ErrorCode, GroupId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::timeout;

const COUNT: Table<str, u32> = Table::new("counts", 1);
const AUDIT: Table<u64, String> = Table::new("audit", 1);
const RECEIPT: Table<str, u64> = Table::new("receipts", 1);

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Group {
    replicas: u32,
}

pub(super) fn crud<S: Storage>(open: impl Fn() -> Result<S>) -> Result<()> {
    const GROUPS: Table<GroupId, Group> = Table::new("groups", 1);
    let id = GroupId::generate();
    let store = open()?;
    assert_eq!(store.read(|tx| tx.get(GROUPS, &id))?, None);
    let version = store.write(|tx| {
        let version = tx.put(GROUPS, &id, &Group { replicas: 3 }, Some(0))?;
        let row = tx.get(GROUPS, &id)?.unwrap();
        assert_eq!(row.version, version);
        assert_eq!(row.value.replicas, 3);
        Ok(version)
    })?;
    drop(store);
    let store = open()?;
    store.read(|snapshot| {
        let before = snapshot.get(GROUPS, &id)?.unwrap();
        assert_eq!(before.version, version);
        let updated =
            store.write(|tx| tx.put(GROUPS, &id, &Group { replicas: 2 }, Some(version)))?;
        assert_ne!(updated, version);
        assert_eq!(snapshot.get(GROUPS, &id)?, Some(before));
        Ok(())
    })?;
    let row = store.read(|tx| tx.get(GROUPS, &id))?.unwrap();
    assert_eq!(row.value.replicas, 2);
    store.write(|tx| {
        assert!(tx.delete(GROUPS, &id, Some(row.version))?);
        assert!(!tx.delete(GROUPS, &id, None)?);
        assert_eq!(tx.get(GROUPS, &id)?, None);
        Ok(())
    })?;
    drop(store);
    let store = open()?;
    assert_eq!(store.read(|tx| tx.get(GROUPS, &id))?, None);
    store.write(|tx| tx.put(GROUPS, &id, &row.value, Some(0)))?;
    let stale = store
        .write(|tx| tx.delete(GROUPS, &id, Some(version)))
        .unwrap_err();
    assert_eq!(ApiError::from(stale).code, ErrorCode::Conflict);
    Ok(())
}

pub(super) fn conflicts(store: impl Storage) -> Result<()> {
    let v = store.write(|tx| tx.put(COUNT, "a", &0, Some(0)))?;
    let duplicate = store
        .write(|tx| tx.put(COUNT, "a", &7, Some(0)))
        .unwrap_err();
    assert_eq!(ApiError::from(duplicate).code, ErrorCode::Conflict);
    assert!(matches!(
        store.write(|tx| tx.delete(COUNT, "missing", Some(v))),
        Err(Error::Conflict { actual: 0, .. })
    ));
    let barrier = Barrier::new(2);
    let results = thread::scope(|scope| {
        let writers = [2, 3].map(|n| {
            let store = &store;
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                store.write(|tx| tx.put(COUNT, "a", &n, Some(v)))
            })
        });
        writers.map(|writer| writer.join().unwrap())
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(Error::Conflict { .. })))
            .count(),
        1
    );
    let row = store.read(|tx| tx.get(COUNT, "a"))?.unwrap();
    assert!([2, 3].contains(&row.value));
    Ok(())
}

fn publish(store: &impl Storage, reject: bool) -> Result<u64> {
    store.write(|tx| {
        let version = tx.put(COUNT, "ready", &7, Some(0))?;
        tx.put(AUDIT, &1, &"capacity.changed".to_owned(), Some(0))?;
        tx.put(RECEIPT, "request", &version, Some(0))?;
        let seq = tx.append("changed", json!({"revision": version}))?;
        if reject {
            return Err(ApiError::new(ErrorCode::Forbidden, "rejected").into());
        }
        Ok(seq)
    })
}

async fn next(events: &mut impl EventStream) -> Event {
    timeout(Duration::from_secs(10), events.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

pub(super) async fn atomic_recovery<S: Storage>(open: impl Fn() -> Result<S>) -> Result<()> {
    let store = open()?;
    let data = store.data_dir().to_owned();
    assert!(data.is_absolute());
    fs::write(data.join("consumer-state"), b"local")?;
    assert!(matches!(publish(&store, true), Err(Error::Rejected(_))));
    drop(store);
    let store = open()?;
    assert_eq!(store.data_dir(), data);
    assert_eq!(fs::read(store.data_dir().join("consumer-state"))?, b"local");
    assert!(store.blobs().get(BlobId::digest(b"local")).is_err());
    store.read(|tx| {
        assert!(tx.get(COUNT, "ready")?.is_none());
        assert!(tx.get(AUDIT, &1)?.is_none());
        assert!(tx.get(RECEIPT, "request")?.is_none());
        Ok(())
    })?;
    let seq = publish(&store, false)?;
    assert_eq!(seq, 1);
    drop(store);
    let store = open()?;
    let version = store.read(|tx| {
        let row = tx.get(COUNT, "ready")?.unwrap();
        assert_eq!(row.value, 7);
        assert_eq!(tx.get(RECEIPT, "request")?.unwrap().value, row.version);
        assert_eq!(tx.get(AUDIT, &1)?.unwrap().value, "capacity.changed");
        Ok(row.version)
    })?;
    let mut events = store.subscribe_from(0);
    let event = next(&mut events).await;
    assert_eq!(event.seq, seq);
    assert_eq!(event.topic, "changed");
    assert_eq!(event.payload, json!({"revision": version}));
    // Simulate delivery followed by loss of the acknowledgement.
    drop(events);
    let mut retry = store.subscribe_from(0);
    assert_eq!(next(&mut retry).await, event);
    drop(retry);
    let mut resumed = store.subscribe_from(seq);
    assert_eq!(store.write(|tx| tx.append("later", ()))?, seq + 1);
    assert_eq!(next(&mut resumed).await.seq, seq + 1);
    Ok(())
}

pub(super) async fn concurrent_outbox(store: impl Storage) -> Result<()> {
    const WRITERS: u64 = 4;
    const PER_WRITER: u64 = 24;
    let mut live = store.subscribe_from(0);
    // Poll an empty log, then cancel. No background receiver may consume the next event.
    assert!(
        timeout(Duration::from_millis(20), live.recv())
            .await
            .is_err()
    );
    // Keep a second empty-log wait alive across the first commit.
    let mut waiting = Box::pin(live.recv());
    assert!(
        timeout(Duration::from_millis(20), &mut waiting)
            .await
            .is_err()
    );
    let barrier = Arc::new(Barrier::new(WRITERS as usize));
    let jobs = (0..WRITERS)
        .map(|writer| {
            let store = store.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                store.write(|tx| {
                    let mut assigned = Vec::new();
                    for index in 0..PER_WRITER {
                        let seq = tx.append("worker", (writer, index))?;
                        assigned.push((seq, json!([writer, index])));
                    }
                    Ok(assigned)
                })
            })
        })
        .collect::<Vec<_>>();
    let first = timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()?
        .unwrap();
    let mut committed = Vec::new();
    for job in jobs {
        committed.extend(job.join().unwrap()?);
    }
    committed.sort_by_key(|(seq, _)| *seq);
    assert_eq!(first.seq, 1);
    assert_eq!(first.payload, committed[0].1);
    let mut replay = store.subscribe_from(first.seq);
    for (index, (seq, payload)) in committed.into_iter().enumerate().skip(1) {
        assert_eq!(seq, index as u64 + 1);
        let event = next(&mut live).await;
        assert_eq!(event.seq, seq);
        assert_eq!(event.payload, payload);
        assert_eq!(next(&mut replay).await, event);
    }
    // A producer can get multiple batches ahead of a slow subscriber.
    let last = store.write(|tx| tx.append("tail", ()))?;
    drop(store);
    assert_eq!(next(&mut live).await.seq, last);
    assert_eq!(
        timeout(Duration::from_secs(10), live.recv())
            .await
            .unwrap()?,
        None
    );
    Ok(())
}

pub(super) fn migrations<S: Storage>(open: impl Fn() -> Result<S>) -> Result<()> {
    const V3: Table<str, Group> = Table::new("counts", 3);
    const FIRST: Migration = Migration {
        from: 1,
        transform: |n| Ok(json!({"count": n})),
    };
    const SECOND: Migration = Migration {
        from: 2,
        transform: |row| Ok(json!({"replicas": row["count"]})),
    };
    let store = open()?;
    let version = store.write(|tx| {
        tx.put(COUNT, "a", &1, None)?;
        tx.put(COUNT, "b", &2, None)
    })?;
    assert!(matches!(
        store.migrate(V3, &[FIRST]),
        Err(Error::InvalidMigration(2))
    ));
    let invalid = Migration {
        from: 2,
        transform: |row| {
            if row["count"] == 2 {
                Ok(Value::Null)
            } else {
                (SECOND.transform)(row)
            }
        },
    };
    assert!(store.migrate(V3, &[FIRST, invalid]).is_err());
    drop(store);
    let store = open()?;
    store.read(|tx| {
        assert_eq!(tx.schema_version("counts")?, Some(1));
        assert_eq!(tx.get(COUNT, "a")?.unwrap().value, 1);
        assert_eq!(tx.get(COUNT, "b")?.unwrap().value, 2);
        assert!(matches!(
            tx.get(V3, "missing"),
            Err(Error::SchemaMismatch { .. })
        ));
        Ok(())
    })?;
    store.migrate(V3, &[FIRST, SECOND])?;
    drop(store);
    let store = open()?;
    store.migrate(V3, &[FIRST, SECOND])?;
    store.read(|tx| {
        assert_eq!(tx.schema_version("counts")?, Some(3));
        assert_eq!(tx.get(V3, "a")?.unwrap().value.replicas, 1);
        let b = tx.get(V3, "b")?.unwrap();
        assert_eq!(b.value.replicas, 2);
        assert_eq!(b.version, version);
        Ok(())
    })?;
    assert!(matches!(
        store.migrate(COUNT, &[]),
        Err(Error::SchemaMismatch { .. })
    ));
    assert!(matches!(
        store.write(|tx| tx.put(COUNT, "c", &3, None)),
        Err(Error::SchemaMismatch { .. })
    ));
    Ok(())
}

pub(super) fn blob_recovery<S: Storage>(
    open: impl Fn() -> Result<S>,
    data: &std::path::Path,
) -> Result<()> {
    let store = open()?;
    let complete = b"sealed object";
    let id = BlobId::digest(complete);
    let saved = store.blobs().put(b"retained")?;
    let partial = data.join("blobs/.partial-interrupted");
    fs::write(&partial, &complete[..5])?;
    drop(store);
    let store = open()?;
    let blobs = store.blobs();
    assert!(matches!(blobs.get(id), Err(BlobError::Io(e)) if e.kind() == io::ErrorKind::NotFound));
    assert_eq!(blobs.get(saved)?, b"retained");
    assert_eq!(blobs.put(complete)?, id);
    let hex = id.to_string();
    let object = data.join("blobs").join(&hex[..2]).join(&hex[2..]);
    assert_eq!(fs::read(&object)?, complete);
    fs::write(&object, b"broken")?;
    assert!(matches!(blobs.get(id), Err(BlobError::Corrupt)));
    assert_eq!(blobs.put(complete)?, id);
    assert_eq!(blobs.get(id)?, complete);

    let grace = Duration::from_secs(3600);
    let keep = HashSet::from([saved]);
    assert_eq!(blobs.gc(&keep, grace)?, 0);
    assert!(partial.exists());
    let old = SystemTime::now() - grace * 2;
    for path in [&partial, &object] {
        fs::File::open(path)?.set_modified(old)?;
    }
    assert_eq!(blobs.gc(&keep, grace)?, 1);
    assert!(!partial.exists());
    assert!(!object.exists());
    assert_eq!(blobs.gc(&keep, Duration::ZERO)?, 0);
    assert_eq!(blobs.get(saved)?, b"retained");
    Ok(())
}
