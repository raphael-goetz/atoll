//! Exercise the shipped component from installation through durable settlement.
//! Game events enter at the private adapter boundary, with no socket required.

mod fixture;

use std::{
    sync::{
        Arc, Barrier,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use atoll_auth::{
    Authenticator,
    players::{Subject, console::reference},
};
use atoll_control::settlement::{
    Answer, Caller, DeliveryRequest, FactRequest, PreparedDelivery, Service, failures,
    interaction::{Interaction, Interactions},
    ledger::{self, Account, Owner},
    receipts, records,
};
use atoll_ops::{Principal, auth::PartAuthority};
use atoll_store::{Error, EventStream, ReadTransaction, Result, Storage, Store, View};
use atoll_types::{
    ApiError, ErrorCode, InstanceId, NetworkId, PlayerId,
    players::{Destination, PlayerRef, Profile},
};
use serde_json::{Value, json};

use super::{Host, effects};
use fixture::{Quest, Reviewer};

type Job = Box<dyn PreparedDelivery>;

fn worker(store: &Store, network: NetworkId) -> (Host, Arc<Reviewer>) {
    let auth = Authenticator::new(store.clone());
    let reviewer = Arc::new(Reviewer {
        auth: auth.clone(),
        revoked: AtomicBool::new(false),
    });
    let context = auth
        .context(Principal::anonymous())
        .with_service(reviewer.clone() as Arc<dyn PartAuthority>);
    (
        Host::new(store.clone(), network, context, Default::default()),
        reviewer,
    )
}

fn prepare(host: &Host, request: &DeliveryRequest) -> Result<Job> {
    host.prepare_in(&host.active()?, request)
}

fn deliver(host: &Host, request: &DeliveryRequest) -> Result<Answer> {
    let job = prepare(host, request)?;
    host.store.write(|tx| job.commit(tx))
}

// Both instances read the same initial progress. Only the writer order is
// nondeterministic. A slower machine cannot accidentally serialize the reads.
fn race(store: &Store, jobs: [Job; 2]) -> [Result<Answer>; 2] {
    let ready = Barrier::new(2);
    thread::scope(|scope| {
        let writers = jobs.map(|job| {
            let ready = &ready;
            scope.spawn(move || {
                ready.wait();
                store.write(|tx| job.commit(tx))
            })
        });
        writers.map(|writer| writer.join().unwrap())
    })
}

fn progress(host: &Host, quest: &Quest) -> Result<Value> {
    let active = host.active()?;
    let (owner, item) = active.contribution("trail.progress").unwrap();
    let state = records::State::new(
        quest.network,
        &owner.manifest.id,
        item,
        &owner.documents.definitions["trail.progress"],
    )?;
    let key = json!({"quest":quest.pins.root.id,"player":quest.player});
    let row = host.store.read(|tx| state.get(tx, &key))?;
    assert_eq!(row.pins.as_ref(), Some(&quest.pins));
    Ok(row.value.unwrap())
}

fn tokens(store: &Store, quest: &Quest) -> Result<u64> {
    let account = Account {
        owner: Owner::Player(quest.player.to_string()),
        currency: "trail:tokens".into(),
    };
    Ok(store
        .read(|tx| ledger::balance(tx, quest.network, &account))?
        .amount)
}

fn enrol(host: &Host, quest: &Quest, subject: Subject) -> anyhow::Result<()> {
    let accept = quest.interaction("accept");
    assert!(
        matches!(host.prepare(&accept), Err(e) if e.code == ErrorCode::Forbidden),
        "operations must not impersonate a game event"
    );
    let player = quest.player;
    let click = Interaction {
        network: subject.network,
        event: accept.trigger,
        player,
        recipient: subject.player,
        pins: quest.pins.clone(),
        check: Arc::new(move |tx| {
            if reference(tx, subject)? != player {
                return Err(ApiError::new(ErrorCode::Conflict, "The player changed"));
            }
            Ok(())
        }),
    };
    let reply = host.handle(&click)?;
    assert_eq!(reply, ["trail.beacon_quests:trail.accepted"]);
    // Even a replay needs fresh evidence. Failure must be visible to the
    // operator and a verified retry must recover the first answer.
    let mut stale = click.clone();
    stale.check = Arc::new(|_| Err(ApiError::new(ErrorCode::Conflict, "The visit ended")));
    assert_eq!(host.handle(&stale).unwrap_err().code, ErrorCode::Conflict);
    let failed = || {
        host.store
            .read(|tx| failures::failed(tx, quest.network, "trail.beacon_quests"))
    };
    assert!(failed()?);
    assert_eq!(host.handle(&click)?, reply);
    assert!(!failed()?);
    assert_eq!(
        progress(host, quest)?,
        json!({"status":"active","step":"lighthouse"})
    );
    Ok(())
}

fn advance(host: &Host, quest: &Quest, arena: InstanceId) -> Result<()> {
    let rounds = [quest.win(arena, 1), quest.win(arena, 2)];
    let results = race(
        &host.store,
        [prepare(host, &rounds[0])?, prepare(host, &rounds[1])?],
    );
    let (won, first, stale) = match results {
        [Ok(first), Err(stale)] => (0, first, stale),
        [Err(stale), Ok(first)] => (1, first, stale),
        other => panic!("expected exactly one conflict, got {other:?}"),
    };
    assert_eq!(ApiError::from(stale).code, ErrorCode::Conflict);
    assert_eq!(first.messages, ["trail.beacon_quests:trail.advanced"]);
    let retry = &rounds[1 - won];
    assert!(host.store.read(|tx| receipts::replay(tx, retry))?.is_none());
    // Replaying the successful win must not satisfy the second step.
    assert_eq!(deliver(host, &rounds[won])?, first);
    assert_eq!(
        progress(host, quest)?,
        json!({"status":"active","step":"second"})
    );
    deliver(host, retry)?;
    assert_eq!(
        progress(host, quest)?,
        json!({"status":"active","step":"beacon"})
    );
    Ok(())
}

fn reject_turn_in(
    host: &Host,
    reviewer: &Reviewer,
    quest: &Quest,
    turn: &DeliveryRequest,
) -> Result<()> {
    let store = &host.store;
    let tail = store.read(ReadTransaction::outbox_tail)?;
    let approved = prepare(host, turn)?;
    reviewer.revoked.store(true, Ordering::SeqCst);
    let error = store.write(|tx| approved.commit(tx)).unwrap_err();
    assert_eq!(ApiError::from(error).code, ErrorCode::Forbidden);
    reviewer.revoked.store(false, Ordering::SeqCst);

    // Fail the enclosing transaction after writing every effect, the audit
    // entry and the receipt. No partial answer may survive a restart.
    let interrupted = prepare(host, turn)?;
    let result: Result<()> = store.write(|tx| {
        let answer = interrupted.commit(tx)?;
        assert_eq!(answer.movements.len(), 1);
        Err(Error::Io(std::io::ErrorKind::StorageFull.into()))
    });
    assert!(matches!(result, Err(Error::Io(_))));
    assert_eq!(store.read(ReadTransaction::outbox_tail)?, tail);
    assert!(store.read(|tx| receipts::replay(tx, turn))?.is_none());
    assert_eq!(tokens(store, quest)?, 0);
    assert_eq!(
        progress(host, quest)?,
        json!({"status":"active","step":"beacon"})
    );
    Ok(())
}

fn check_reads(host: &Host, quest: &Quest) -> anyhow::Result<()> {
    let mut request = quest.interaction("participation");
    request.trigger.kind.clone_from(&request.consumer);
    request.trigger.body = json!({});
    request.caller = Caller::Staff("reviewer".into());
    request.subject = None;
    request.arguments = json!({"quest":quest.pins.root.id});
    let page = host.prepare(&request)?;
    assert_eq!(
        page.output(),
        &json!({"active":0,"completed":1,"steps":[],"next_cursor":null})
    );

    let finished = |caller| {
        let fact = FactRequest {
            network: quest.network,
            generation: request.generation,
            fact: "trail.finished".into(),
            caller,
            key: json!({"quest":quest.pins.root.id,"player":quest.player}),
        };
        host.store
            .read(|tx| Ok(host.fact(View::Snapshot(tx), &fact)?))
    };
    assert_eq!(finished(quest.player)?, json!(true));
    let denied = finished(PlayerRef::generate()).unwrap_err();
    assert_eq!(ApiError::from(denied).code, ErrorCode::Forbidden);
    check_eligibility_guard(host, quest)?;
    Ok(())
}

// Even when an answer can be reconstructed from a receipt, the caller's
// eligibility may have changed between preparation and the final writer.
fn check_eligibility_guard(host: &Host, quest: &Quest) -> Result<()> {
    let active = host.active()?;
    let mut guard = super::Reads::default();
    let key = json!({"quest":quest.pins.root.id,"player":quest.player});
    let allowed = host.store.read(|tx| {
        guard.fact(
            tx,
            &active,
            quest.network,
            "trail.finished",
            &key,
            Some(quest.player),
        )
    })?;
    assert_eq!(allowed, json!(true));
    let (owner, item) = active.contribution("trail.progress").unwrap();
    let state = records::State::new(
        quest.network,
        &owner.manifest.id,
        item,
        &owner.documents.definitions["trail.progress"],
    )?;
    let result = host.store.write(|tx| {
        guard.check(tx, quest.network)?;
        state.change(
            tx,
            &guard.rows[0],
            None,
            None,
            atoll_types::Timestamp::now(),
        )?;
        guard.check(tx, quest.network)
    });
    assert!(matches!(result, Err(Error::Conflict { .. })));
    Ok(())
}

#[tokio::test]
async fn beacon_quests_retries_conflicting_rounds_and_replays_one_payment_after_restart()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let (quest, turn) = {
        let store = Store::open(dir.path())?;
        let auth = Authenticator::new(store.clone());
        let subject = Subject {
            network,
            player: PlayerId(uuid::Uuid::from_u128(1)),
        };
        let lobby = Destination {
            proxy: InstanceId::generate(),
            backend: InstanceId::generate(),
            world: "lobby".into(),
        };
        let arena = Destination {
            backend: InstanceId::generate(),
            world: "arena".into(),
            ..lobby.clone()
        };
        let session = auth.player_login(
            subject,
            Profile {
                name: "Visitor".into(),
                skin: None,
            },
            lobby.clone(),
        )?;
        let player = store.read(|tx| Ok(reference(tx, subject)?))?;
        let quest = Quest::install(&store, network, player).await?;
        let (host, reviewer) = worker(&store, network);
        enrol(&host, &quest, subject)?;
        let moved = auth.player_transfer(&session, arena.clone())?;
        assert!(auth.player_context(&session).is_err());
        assert_eq!(
            store.read(|tx| Ok(reference(tx, moved.subject())?))?,
            player
        );
        let enrolled = store.read(|tx| records::enrolments(tx, network, player))?;
        assert_eq!(enrolled.as_slice(), std::slice::from_ref(&quest.pins));
        advance(&host, &quest, arena.backend)?;
        auth.player_transfer(&moved, lobby)?;
        let turn = quest.interaction("turn_in");
        reject_turn_in(&host, &reviewer, &quest, &turn)?;
        (quest, turn)
    };
    let (answer, before, after) = {
        let store = Store::open(dir.path())?;
        let (host, _) = worker(&store, network);
        assert_eq!(tokens(&store, &quest)?, 0);
        let before = store.read(ReadTransaction::outbox_tail)?;
        let [left, right] = race(&store, [prepare(&host, &turn)?, prepare(&host, &turn)?]);
        let answer = left?;
        assert_eq!(right?, answer);
        assert_eq!(answer.messages, ["trail.beacon_quests:trail.completed"]);
        assert_eq!(answer.movements.len(), 1);
        (answer, before, store.read(ReadTransaction::outbox_tail)?)
    };

    // The reply went missing. Recover it from a new host with no warm state.
    let store = Store::open(dir.path())?;
    let (host, reviewer) = worker(&store, network);
    // The receipt cannot bypass a later revocation or authenticate a
    // different click that reuses its ID.
    reviewer.revoked.store(true, Ordering::SeqCst);
    let denied = deliver(&host, &turn).unwrap_err();
    assert_eq!(ApiError::from(denied).code, ErrorCode::Forbidden);
    reviewer.revoked.store(false, Ordering::SeqCst);
    let mut changed = turn.clone();
    changed.trigger.body["action"] = json!("abandon");
    let conflict = deliver(&host, &changed).unwrap_err();
    assert_eq!(ApiError::from(conflict).code, ErrorCode::Conflict);
    assert_eq!(deliver(&host, &turn)?, answer);
    assert_eq!(tokens(&store, &quest)?, 10);
    check_reads(&host, &quest)?;
    assert_eq!(store.read(ReadTransaction::outbox_tail)?, after);
    let mut events = store.subscribe_from(before);
    let mut completed = 0;
    for _ in before..after {
        let event = events.recv().await?.unwrap();
        if event.topic == effects::PUBLISHED {
            assert_eq!(event.payload["kind"], "trail.completed");
            assert_eq!(event.payload["body"], json!({"outcome":"completed"}));
            assert!(
                !event
                    .payload
                    .to_string()
                    .contains(&quest.player.to_string())
            );
            completed += 1;
        }
    }
    assert_eq!(completed, 1);
    // A prepared replay cannot recover a private answer erased in flight.
    let replay = prepare(&host, &turn)?;
    store.write(|tx| receipts::erase(tx, network, quest.player))?;
    let expired = store.write(|tx| replay.commit(tx)).unwrap_err();
    assert_eq!(ApiError::from(expired).code, ErrorCode::Conflict);
    assert_eq!(tokens(&store, &quest)?, 10);
    Ok(())
}
