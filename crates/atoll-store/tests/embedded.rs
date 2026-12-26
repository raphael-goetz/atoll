//! Run the common storage contract against one isolated embedded directory per test.

#[cfg(test)]
mod conformance;

use atoll_store::{Error, ReadTransaction, Result, Storage, Store, Table, WriteTransaction};

#[test]
fn crud_and_snapshot_isolation() -> Result<()> {
    let data = tempfile::tempdir()?;
    conformance::crud(|| Store::open(data.path()))
}

#[test]
fn typed_visits_observe_one_transaction_and_private_blobs_collect_separately() -> Result<()> {
    use std::{collections::HashSet, time::Duration};

    const DATA: Table<str, u64> = Table::new("fixture.visit", 1);
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    assert!(store.read(|tx| tx.scan(DATA))?.is_empty());
    store.write(|tx| {
        let version = tx.put(DATA, "a", &1, Some(0))?;
        tx.put(DATA, "b", &2, Some(0))?;
        let rows = tx.scan(DATA)?;
        assert_eq!(rows[0].1.version, version);
        assert_eq!(rows[1].0, "b");
        tx.delete(DATA, "a", Some(version))?;
        Ok(())
    })?;
    store.read(|tx| {
        assert_eq!(tx.scan(DATA)?.len(), 1);
        let newer = Table::<str, u64>::new(DATA.name, 2);
        assert!(matches!(tx.scan(newer), Err(Error::SchemaMismatch { .. })));
        assert!(matches!(
            tx.visit(DATA, |_, _| Err(Error::Exhausted)),
            Err(Error::Exhausted)
        ));
        Ok(())
    })?;
    let public = store.blobs();
    let private = public.private_exports()?;
    let hash = private.put(b"fixture")?;
    assert!(public.get(hash).is_err());
    public.put(b"fixture")?;
    assert_eq!(private.gc(&HashSet::new(), Duration::ZERO)?, 1);
    assert!(private.get(hash).is_err());
    assert_eq!(public.get(hash)?, b"fixture");
    Ok(())
}

#[test]
fn a_group_visit_reads_only_the_keys_of_its_group() -> Result<()> {
    const PAIRS: Table<(String, u32), u32> = Table::new("pairs", 1);
    const RAW: Table<(String, u32), String> = Table::new("pairs", 1);
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let group = |name: &str| {
        let name = name.to_owned();
        store.read(|tx| {
            let mut seen = Vec::new();
            tx.visit_group(PAIRS, &name, |key, row| {
                seen.push((key, row.value));
                Ok(())
            })?;
            Ok(seen)
        })
    };
    assert_eq!(group("a")?, [], "an uncreated table is empty");
    store.write(|tx| {
        for (name, key, value) in [("a", 1, 10), ("a", 2, 20), ("ab", 1, 30), ("a\",", 1, 40)] {
            tx.put(PAIRS, &(name.to_owned(), key), &value, Some(0))?;
        }
        // Not a number: a visit that decoded this row would fail.
        tx.put(RAW, &("b".to_owned(), 1), &"text".to_owned(), Some(0))?;
        let mut inside = 0;
        tx.visit_group(PAIRS, &"a".to_owned(), |_, _| {
            inside += 1;
            Ok(())
        })?;
        assert_eq!(inside, 2);
        Ok(())
    })?;
    assert_eq!(group("a")?, [(1, 10), (2, 20)]);
    assert_eq!(group("ab")?, [(1, 30)]);
    assert_eq!(group("c")?, []);
    assert!(group("b").is_err());
    Ok(())
}

#[test]
fn optimistic_concurrency() -> Result<()> {
    let data = tempfile::tempdir()?;
    conformance::conflicts(Store::open(data.path())?)
}

#[tokio::test]
async fn atomic_recovery_and_replay() -> Result<()> {
    let data = tempfile::tempdir()?;
    conformance::atomic_recovery(|| Store::open(data.path())).await
}

#[tokio::test]
async fn concurrent_outbox() -> Result<()> {
    let data = tempfile::tempdir()?;
    conformance::concurrent_outbox(Store::open(data.path())?).await
}

#[test]
fn migration_rollback_and_retry() -> Result<()> {
    let data = tempfile::tempdir()?;
    conformance::migrations(|| Store::open(data.path()))
}

#[test]
fn blob_recovery_and_gc() -> Result<()> {
    let data = tempfile::tempdir()?;
    conformance::blob_recovery(|| Store::open(data.path()), data.path())
}

#[test]
fn exclusive_owner_and_private_tables() -> Result<()> {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    assert!(Store::open(data.path()).is_err());
    for name in ["", "__atoll.catalog", "__atoll.outbox"] {
        let table = Table::<str, u32>::new(name, 1);
        assert!(matches!(
            store.read(|tx| tx.get(table, "x")),
            Err(Error::InvalidTable)
        ));
        assert!(matches!(
            store.write(|tx| tx.put(table, "x", &1, None)),
            Err(Error::InvalidTable)
        ));
    }
    Ok(())
}

/// Bypass Drop in a separate process to exercise redb recovery, including
/// loss of the process before a notification can reach any consumer.
#[tokio::test]
async fn abrupt_exit_recovery() -> Result<()> {
    use std::process::{self, Command};
    use std::time::Duration;

    use atoll_store::{EventStream, Migration};

    const OLD: Table<u64, u64> = Table::new("durability", 1);
    const NEW: Table<u64, String> = Table::new("durability", 2);
    const EXIT: i32 = 61;
    const CHILD: &str = "ATOLL_TEST_DURABILITY_CHILD";

    if let Some(phase) = std::env::var_os(CHILD) {
        let store = Store::open(".")?;
        if phase == "migrate" {
            let step = Migration {
                from: 1,
                transform: |n| {
                    if n == 2 {
                        process::exit(EXIT);
                    }
                    Ok(n.to_string().into())
                },
            };
            store.migrate(NEW, &[step])?;
            panic!("migration did not reach the interruption point");
        }
        store.write(|tx| {
            tx.put(OLD, &1, &1, Some(0))?;
            tx.put(OLD, &2, &2, Some(0))?;
            tx.append("published", 1)?;
            if phase == "writing" {
                process::exit(EXIT);
            }
            Ok(())
        })?;
        process::exit(EXIT);
    }

    let data = tempfile::tempdir()?;
    let interrupt = |phase: &str| -> Result<()> {
        let result = Command::new(std::env::current_exe()?)
            .current_dir(data.path())
            .args(["--exact", "abrupt_exit_recovery"])
            .env(CHILD, phase)
            .output()?;
        assert_eq!(result.status.code(), Some(EXIT), "{result:?}");
        Ok(())
    };
    interrupt("writing")?;
    let store = Store::open(data.path())?;
    assert_eq!(store.read(|tx| tx.get(OLD, &1))?, None);
    drop(store);

    interrupt("committed")?;
    interrupt("migrate")?;
    let store = Store::open(data.path())?;
    store.read(|tx| {
        assert_eq!(tx.schema_version(OLD.name)?, Some(1));
        assert_eq!(tx.get(OLD, &1)?.unwrap().value, 1);
        assert_eq!(tx.get(OLD, &2)?.unwrap().value, 2);
        Ok(())
    })?;
    store.migrate(
        NEW,
        &[Migration {
            from: 1,
            transform: |n| Ok(n.to_string().into()),
        }],
    )?;
    assert_eq!(store.read(|tx| tx.get(NEW, &2))?.unwrap().value, "2");
    let mut events = store.subscribe_from(0);
    drop(store);
    let received = tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .unwrap()?
        .unwrap();
    assert_eq!(received.seq, 1);
    assert_eq!(received.topic, "published");
    assert_eq!(events.recv().await?, None);
    Ok(())
}

#[test]
fn unreadable_json_never_replaces_a_row_or_blocks_the_outbox() -> Result<()> {
    const GAUGE: Table<str, f64> = Table::new("gauges", 1);
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let revision = store.write(|tx| tx.put(GAUGE, "load", &1.5, None))?;
    assert!(matches!(
        store.write(|tx| tx.put(GAUGE, "load", &f64::NAN, Some(revision))),
        Err(Error::Json(_))
    ));
    let row = store.read(|tx| tx.get(GAUGE, "load"))?.unwrap();
    assert_eq!(row.version, revision);
    assert_eq!(row.value, 1.5);

    let too_deep = (0..140).fold(serde_json::Value::Null, |v, _| {
        serde_json::Value::Array(vec![v])
    });
    assert!(matches!(
        store.write(|tx| tx.append("invalid", too_deep)),
        Err(Error::Json(_))
    ));
    assert_eq!(store.write(|tx| tx.append("valid", 0))?, 1);
    Ok(())
}

#[tokio::test]
async fn subscribe_after_a_snapshot_includes_intervening_commits() -> Result<()> {
    use atoll_store::EventStream;

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let tail = store.read(|snapshot| {
        let start = snapshot.outbox_tail()?;
        store.write(|tx| {
            assert_eq!(tx.outbox_tail()?, start);
            let seq = tx.append("intervening", ())?;
            assert_eq!(tx.outbox_tail()?, seq);
            Ok(())
        })?;
        assert_eq!(snapshot.outbox_tail()?, start);
        Ok(start)
    })?;
    let mut stream = store.subscribe_from(tail);
    drop(store);
    assert_eq!(stream.recv().await?.unwrap().topic, "intervening");
    assert_eq!(stream.recv().await?, None);
    Ok(())
}

#[test]
fn the_control_store_accepts_runtime_artifacts() -> Result<()> {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    assert_eq!(
        store.blobs().max_bytes(),
        atoll_store::RUNTIME_ARTIFACT_MAX_BYTES
    );
    assert!(store.blobs().max_bytes() > atoll_store::DEFAULT_BLOB_MAX_BYTES);
    Ok(())
}

/// Collects what this thread logs.
#[derive(Clone, Default)]
struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_write_that_keeps_the_store_busy_is_logged_with_its_caller() -> Result<()> {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        store.write(|_| {
            std::thread::sleep(std::time::Duration::from_millis(1100));
            Ok(())
        })
    })?;
    let text = String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
    assert!(text.contains("A write kept the store busy"), "{text}");
    assert!(text.contains("tests/embedded.rs:"), "{text}");
    Ok(())
}
