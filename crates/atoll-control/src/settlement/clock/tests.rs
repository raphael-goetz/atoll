use super::*;

/// Like the public function, but without the pause before the first try.
fn set(
    tx: &mut WriteTx,
    network: NetworkId,
    part: &str,
    name: &str,
    at: Option<u64>,
    body: &str,
) -> Result<()> {
    schedule(tx, network, part, name, at.map(|at| (at, at)), body, None)
}

#[test]
fn an_alarm_that_sets_the_next_one_cannot_ring_without_a_pause() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    store.write(|tx| set(tx, network, "team.one", "again", Some(1), ""))?;
    for _ in 0..2 {
        let before = now_ms();
        let due = first(&store, network)?.unwrap();
        store.write(|tx| {
            ack(tx, &due.alarm)?;
            super::set(tx, network, "team.one", "again", Some(1), "")
        })?;
        let next = first(&store, network)?.unwrap();
        // The part still sees the time that it chose.
        assert_eq!(next.alarm.at, 1);
        assert!(next.next >= before + 30_000);
    }
    let later = now_ms() + 3_600_000;
    store.write(|tx| super::set(tx, network, "team.one", "again", Some(later), ""))?;
    assert_eq!(first(&store, network)?.unwrap().next, later);
    Ok(())
}

fn first(store: &Store, network: NetworkId) -> Result<Option<Scheduled>> {
    store.read(|tx| next(tx, network, &BTreeSet::new()))
}

#[test]
fn deadlines_sort_by_time_and_are_scoped_to_the_network_and_part() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let other = NetworkId::generate();
    store.write(|tx| {
        set(tx, network, "team.one", "close", Some(10), "later")?;
        set(tx, network, "team.two", "close", Some(2), "earlier")?;
        set(tx, other, "team.two", "close", Some(1), "private")
    })?;
    let earlier = first(&store, network)?.unwrap().alarm;
    assert_eq!(earlier.at, 2);
    assert_eq!(
        earlier.event_body(),
        serde_json::json!({"name":"close", "body":"earlier"})
    );
    store.write(|tx| set(tx, network, "team.two", "close", None, ""))?;
    assert!(store.write(|tx| ack(tx, &earlier)).is_err());
    assert_eq!(first(&store, network)?.unwrap().alarm.at, 10);
    assert_eq!(first(&store, other)?.unwrap().alarm.body, "private");
    Ok(())
}

#[test]
fn rollback_and_restart_preserve_the_id_but_replacing_the_same_alarm_changes_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let schedule = |tx: &mut WriteTx| set(tx, network, "team.one", "close", Some(1), "payload");
    let original = {
        let store = Store::open(dir.path())?;
        store.write(schedule)?;
        let original = first(&store, network)?.unwrap().alarm;
        let failed: Result<()> = store.write(|tx| {
            ack(tx, &original)?;
            schedule(tx)?;
            Err(Error::Io(std::io::ErrorKind::StorageFull.into()))
        });
        assert!(failed.is_err());
        assert_eq!(first(&store, network)?.unwrap().alarm, original);
        original
    };
    let store = Store::open(dir.path())?;
    assert_eq!(first(&store, network)?.unwrap().alarm, original);
    store.write(schedule)?;
    let replacement = first(&store, network)?.unwrap().alarm;
    assert_ne!(replacement.id, original.id);
    assert!(store.write(|tx| ack(tx, &original)).is_err());
    store.write(|tx| {
        // A successful delivery can schedule the next occurrence under the
        // very same name. Neither duplicate ack nor lost reply can remove it.
        ack(tx, &replacement)?;
        schedule(tx)
    })?;
    store.write(|tx| finish(tx, &replacement, true, 5))?;
    let last = first(&store, network)?.unwrap().alarm;
    assert_ne!(last.id, replacement.id);
    store.write(|tx| ack(tx, &last))?;
    assert!(store.write(|tx| ack(tx, &last)).is_err());
    assert!(first(&store, network)?.is_none());
    Ok(())
}

#[test]
fn failed_delivery_preserves_the_deadline_and_receipt_and_does_not_block_the_next() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    store.write(|tx| {
        set(tx, network, "team.one", "stuck", Some(1), "")?;
        set(tx, network, "team.one", "ready", Some(2), "")
    })?;
    let original = first(&store, network)?.unwrap().alarm;
    store.write(|tx| finish(tx, &original, false, 10))?;
    let ready = first(&store, network)?.unwrap().alarm;
    assert_eq!(ready.name, "ready");
    store.write(|tx| ack(tx, &ready))?;
    let retry = first(&store, network)?.unwrap();
    assert_eq!(retry.alarm, original);
    assert!(retry.next > 10);
    store.write(|tx| {
        use crate::settlement::failures;
        failures::record(tx, network, "team.one", 1, None)?;
        failures::clear(tx, network, "team.one", 1, None)?;
        assert!(failures::failed(tx, network, "team.one")?);
        assert!(!failures::failed(tx, network, "team.two")?);
        set(tx, network, "team.one", "stuck", None, "")?;
        assert!(!failures::failed(tx, network, "team.one")?);
        Ok(())
    })?;
    Ok(())
}

#[test]
fn quotas_allow_replacement_and_release_capacity_on_cancellation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let schedule = |tx: &mut WriteTx, name: &str| set(tx, network, "team.one", name, Some(1), "");
    store.write(|tx| {
        for i in 0..MAX_ALARMS {
            schedule(tx, &i.to_string())?;
        }
        Ok(())
    })?;
    assert!(store.write(|tx| schedule(tx, "extra")).is_err());
    store.write(|tx| {
        schedule(tx, "0")?;
        set(tx, network, "team.two", "extra", Some(1), "")?;
        set(tx, network, "team.one", "0", None, "")?;
        schedule(tx, "extra")
    })?;
    assert!(store.write(|tx| schedule(tx, "")).is_err());
    assert!(
        store
            .write(|tx| set(
                tx,
                network,
                "team.one",
                "extra",
                Some(1),
                &"x".repeat(MAX_BODY_BYTES + 1)
            ))
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn the_sleep_cannot_miss_an_earlier_commit_and_the_outbox_carries_no_private_data()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    store.write(|tx| set(tx, network, "team.one", "first", Some(u64::MAX), ""))?;
    let tail = store.read(|tx| tx.outbox_tail())?;
    // This write lands after the head lookup and before subscription.
    let player = PlayerRef::generate();
    let reference = player.to_string();
    store.write(|tx| {
        set(tx, network, "team.one", &reference, Some(1), "")?;
        set(tx, network, "team.one", "private", Some(2), &reference)
    })?;
    tokio::time::timeout(
        Duration::from_secs(30),
        wait(&store, network, tail, Some(u64::MAX)),
    )
    .await
    .unwrap()?;
    let mut events = store.subscribe_from(tail);
    let signal = events.recv().await?.unwrap();
    assert_eq!(signal.topic, CHANGED);
    assert_eq!(signal.payload, serde_json::to_value(network)?);
    let pending = first(&store, network)?.unwrap().alarm;
    assert_eq!(store.read(|tx| alarms_for_player(tx, network, player))?, 2);
    assert_eq!(store.write(|tx| erase_player(tx, network, player))?, 2);
    assert!(store.write(|tx| ack(tx, &pending)).is_err());
    let future = first(&store, network)?.unwrap().alarm;
    assert_eq!(future.name, "first");
    assert!(store.write(|tx| ack(tx, &future)).is_err());
    Ok(())
}

#[tokio::test]
async fn the_clock_wakes_offline_after_restart_while_another_part_is_stuck() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    {
        let store = Store::open(dir.path())?;
        store.write(|tx| {
            set(tx, network, "team.one", "stuck", Some(1), "")?;
            set(tx, network, "team.one", "later", Some(2), "")?;
            set(tx, network, "team.two", "ready", Some(3), "")
        })?;
    }
    let store = Store::open(dir.path())?;
    let db = store.clone();
    let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
    let clock = run(store.clone(), network, move |alarm| {
        let db = db.clone();
        let sent = sent.clone();
        async move {
            if alarm.part == "team.one" {
                return std::future::pending().await;
            }
            db.write(|tx| ack(tx, &alarm))?;
            sent.send(alarm).unwrap();
            Ok(())
        }
    });
    let observed = tokio::select! {
        result = clock => panic!("the clock exited early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(30), received.recv()) => result.unwrap().unwrap(),
    };
    assert_eq!(observed.name, "ready");
    assert!(store.read(|tx| tx.get(ALARMS, &observed.key()))?.is_none());
    assert_eq!(first(&store, network)?.unwrap().alarm.name, "stuck");
    Ok(())
}
