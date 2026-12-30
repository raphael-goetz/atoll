use atoll_store::{EventStream, ReadTransaction, Storage, Store};
use atoll_types::{PlayerId, ReleaseId, Timestamp};
use atoll_world::{MapId, MapReleaseId};
use serde_json::json;

use super::super::{PendingResults, RESULTS, privacy, tests::example};
use super::*;

fn arena() -> ArenaPin {
    ArenaPin {
        content: ReleaseId::generate(),
        world: MapId::generate(),
        release: MapReleaseId::generate(),
        manifest: BlobId::digest(b"reviewed"),
    }
}

fn winner(now: Timestamp) -> StoredResult {
    let mut row = example(now);
    row.record.winner_player = Some(PlayerId(uuid::Uuid::from_u128(1)));
    row.record.result_at = Some(now);
    row.record.sealed_at = Some(now);
    row
}

#[tokio::test]
async fn the_notice_is_atomic_redacted_and_expires_with_the_result() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let row = winner(now);
    let notice = RoundNotice::new(network, &row.record.key);
    let pending = PendingResults {
        network,
        rows: vec![(row, Some(arena()))],
    };
    {
        let store = Store::open(dir.path())?;
        let failed: atoll_store::Result<()> = store.write(|tx| {
            pending.commit(tx)?;
            Err(atoll_store::Error::Io(
                std::io::ErrorKind::StorageFull.into(),
            ))
        });
        assert!(failed.is_err());
        store.read(|tx| {
            assert!(tx.scan(RESULTS)?.is_empty());
            assert!(tx.scan(SOURCES)?.is_empty());
            assert_eq!(tx.outbox_tail()?, 0);
            Ok(())
        })?;
        store.write(|tx| Ok(pending.commit(tx)?))?;
    }
    let store = Store::open(dir.path())?;
    assert_eq!(store.read(|tx| tx.outbox_tail())?, 1);
    let event = store.subscribe_from(0).recv().await?.unwrap();
    assert_eq!(event.topic, ROUND_CONFIRMED);
    assert_eq!(
        event.payload,
        json!({"network": network, "digest": notice.digest})
    );
    store.write(|tx| {
        assert!(tx.get(SOURCES, &notice.key())?.is_some());
        assert_eq!(privacy::retain(tx, now)?, 1);
        assert!(tx.get(SOURCES, &notice.key())?.is_none());
        pending.commit(tx)?;
        assert!(tx.scan(RESULTS)?.is_empty());
        assert_eq!(tx.outbox_tail()?, 1);
        Ok(())
    })
}

#[test]
fn only_authoritative_times_and_individual_winners_can_prove_a_win() {
    let now = Timestamp::now();
    let mut row = winner(now);
    row.record.result_at = now.checked_sub(std::time::Duration::from_secs(2));
    let sealed = u64::try_from(now.into_jiff().as_millisecond()).unwrap();
    assert_eq!(occurrence(&row), Some(sealed - 2_000));
    row.development = true;
    assert_eq!(occurrence(&row), None);
    row.development = false;
    row.record.result_at = None;
    assert_eq!(occurrence(&row), None);
    row.record.result_at = Some(now);
    row.record.winner_player = None;
    assert_eq!(occurrence(&row), None);
    row.record.winner = None;
    assert_eq!(occurrence(&row), Some(sealed));
    row.record.outcome = RoundEnd::Aborted;
    row.record.result_at = None;
    assert_eq!(occurrence(&row), Some(sealed));
    row.generation += 1;
    assert_eq!(occurrence(&row), None);
}
