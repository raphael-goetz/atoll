use atoll_store::EventStream;
use atoll_types::{ReleaseId, Timestamp};

use super::super::{GamePlacement, PendingResults, privacy, tests::example};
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
        rows: vec![(row, false, Some(arena()))],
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

#[test]
fn each_participant_gets_one_stable_outcome_that_erasure_invalidates() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let pin = arena();
    let mut row = winner(now);
    let notice = RoundNotice::new(network, &row.record.key);
    let player = row.record.winner_player.unwrap();
    row.record.placements = vec![
        GamePlacement {
            player: player.to_string(),
            rank: 1,
            score: 9,
        },
        GamePlacement {
            player: row.record.stats[0].player.clone(),
            rank: 1,
            score: 9,
        },
    ];
    let pending = PendingResults {
        network,
        rows: vec![(row.clone(), false, Some(pin))],
    };
    store.write(|tx| Ok(pending.commit(tx)?))?;
    let round = store.read(|tx| load(tx, notice))?.unwrap();
    let map = ContentId::generate();
    let calls = round.deliveries(notice, (map, None));
    assert_eq!(calls.len(), 2);
    let win = &calls[0];
    let loss = &calls[1];
    assert_eq!(win.player, player);
    assert_ne!(win.event.id, loss.event.id);
    assert_eq!(win.event.body, json!({"map": map, "outcome": "win"}));
    assert_eq!(loss.event.body, json!({"map": map, "outcome": "loss"}));
    assert_eq!(
        win.event.proof.as_ref().unwrap().body,
        json!({
            "game": "arena", "instance": row.instance_id, "generation": 1,
            "match": 1, "round": 1, "release": pin.content
        })
    );
    let retried = store.read(|tx| load(tx, notice))?.unwrap();
    assert_eq!(retried.deliveries(notice, (map, None))[0].event, win.event);
    let game = ContentId::generate();
    let named = &round.deliveries(notice, (map, Some(game)))[0];
    assert_eq!(
        named.event.body,
        json!({"map": map, "game": game, "outcome": "win"})
    );
    store.read(|tx| Ok(verify_round(tx, named)?))?;
    store.write(|tx| {
        verify_round(tx, win)?;
        verify_round(tx, loss)?;
        let mut forged = loss.clone();
        forged.event.body["outcome"] = json!("win");
        assert!(verify_round(tx, &forged).is_err());
        let mut swapped = win.clone();
        swapped.player = loss.player;
        assert!(verify_round(tx, &swapped).is_err());
        let mut changed = win.clone();
        changed.event.occurred_at += 1;
        assert!(verify_round(tx, &changed).is_err());
        let mut other = notice;
        other.network = NetworkId::generate();
        assert!(load(tx, other)?.is_none());
        privacy::erase(
            tx,
            &privacy::Subject {
                network,
                player,
                names: &[],
            },
            now,
        )?;
        assert!(verify_round(tx, win).is_err());
        assert!(verify_round(tx, loss).is_err());
        Ok(())
    })?;
    assert!(round_deliveries(&store, notice)?.is_empty());
    Ok(())
}

#[test]
fn the_map_must_uniquely_match_the_verified_world_and_component() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let pin = arena();
    let round = Round {
        row: winner(Timestamp::now()),
        arena: pin,
        occurred_at: 1,
        versions: (1, 1),
    };
    let projection =
        |release: MapReleaseId, component: &str| -> atoll_store::Result<RevisionMetadata> {
            let payload = json!({
                "world": pin.world, "release": release,
                "manifest": pin.manifest, "component": component,
            });
            Ok(RevisionMetadata {
                id: ContentId::generate(),
                key: "games:map".parse().unwrap(),
                revision: 1,
                schema: builtin::MAP.into(),
                schema_version: builtin::VERSION,
                parent: None,
                payload: (),
                dependencies: Vec::new(),
                digest: store.blobs().put(&serde_json::to_vec(&payload)?)?,
                tombstone: false,
            })
        };
    let build = &round.row.record.digest;
    let wrong_build = projection(pin.release, &"e".repeat(64))?;
    let wrong_release = projection(MapReleaseId::generate(), build)?;
    let correct = projection(pin.release, build)?;
    let alias = projection(pin.release, build)?;
    let entries = [wrong_build, wrong_release, correct.clone()];
    assert_eq!(
        projected_map(&store, &round, entries.iter())?,
        Some(correct.id)
    );
    let conflict = projected_map(&store, &round, [&correct, &alias].into_iter()).unwrap_err();
    assert_eq!(conflict.code, ErrorCode::Conflict);

    // The game is the entry with the same program on this map.
    let game = |map: ContentId, component: &str| -> atoll_store::Result<RevisionMetadata> {
        let mut game = projection(pin.release, component)?;
        game.schema = builtin::GAME.into();
        game.dependencies.push(atoll_kraken::Dependency {
            path: "/map/id".into(),
            id: map,
            schema: builtin::MAP.into(),
        });
        Ok(game)
    };
    let capture = game(correct.id, build)?;
    let entries = [
        correct.clone(),
        game(ContentId::generate(), build)?,
        game(correct.id, &"e".repeat(64))?,
        capture.clone(),
    ];
    let found =
        |entries: &[RevisionMetadata]| projected_game(&store, &round, correct.id, entries.iter());
    assert_eq!(found(&entries)?, Some(capture.id));
    assert_eq!(found(&entries[..3])?, None);
    assert_eq!(found(&[capture, game(correct.id, build)?])?, None);
    Ok(())
}
