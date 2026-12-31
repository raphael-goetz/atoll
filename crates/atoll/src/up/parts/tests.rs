//! Exercise the shipped component from installation through durable settlement.
//! Game events enter at the private adapter boundary, with no socket required.

mod alarms;
mod crowd;
mod fixture;
mod quests;
mod reset;
mod stock;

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
    Answer, Caller, DeliveryRequest, PreparedDelivery, Service, failures,
    interaction::{Interaction, Interactions, Reading},
    ledger::{self, Account, Owner},
    receipts, records,
};
use atoll_ops::{
    Authority, Call, Context, Mode, Plan, Principal, PrincipalKind, Registry, auth::PartAuthority,
};
use atoll_store::{Error, Event, EventStream, ReadTransaction, Result, Storage, Store, WriteTx};
use atoll_types::{
    AccountId, ApiError, ContentId, ErrorCode, InstanceId, NetworkId, OperationId, PlayerId,
    Timestamp, TokenId,
    players::{Destination, PlayerRef, Profile},
};
use serde_json::{Value, json};

use super::{Host, effects, gate};
use fixture::{Files, Quest, Reviewer};

type Job = Box<dyn PreparedDelivery>;

fn worker(store: &Store, network: NetworkId) -> (Host, Arc<Reviewer>) {
    let auth = Authenticator::new(store.clone());
    let reviewer = Arc::new(Reviewer {
        auth: auth.clone(),
        revoked: AtomicBool::new(false),
    });
    // Like the installation's own identity, which works in one network.
    let mut principal = Principal::anonymous();
    principal.scope = format!("network:{network}");
    let context = auth
        .context(principal)
        .with_service(reviewer.clone() as Arc<dyn PartAuthority>);
    (
        Host::new(store.clone(), network, context, auth, Default::default()),
        reviewer,
    )
}

// The rights are the part's own. Only the roles decide who receives them.
struct Granted;

impl Authority for Granted {
    fn check(
        &self,
        _: &Principal,
        _: &str,
        _: Option<&WriteTx>,
    ) -> std::result::Result<(), ApiError> {
        Ok(())
    }
}

fn staff(auth: &Authenticator, scope: String, rights: &[&str]) -> Context {
    let mut principal = Principal::new(AccountId::generate().to_string(), rights.iter().copied())
        .authenticated(PrincipalKind::Staff, TokenId::generate(), Granted);
    principal.scope = scope;
    auth.context(principal)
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

/// The records of the quests.
fn state(host: &Host) -> Result<records::State> {
    let active = host.active()?;
    let (owner, item) = active.contribution("trail.progress").unwrap();
    let schema = &owner.documents.definitions["trail.progress"];
    records::State::new(host.network, &owner.manifest.id, item, schema)
}

fn progress(host: &Host, quest: &Quest) -> Result<Value> {
    let state = state(host)?;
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
    let on_disk = || std::fs::read(host.store.data_dir().join(atoll_store::DATABASE));
    let before = on_disk()?;
    let page = host.prepare(&request)?;
    assert!(on_disk()? == before, "a read has written to the disk");
    assert_eq!(
        page.output(),
        &json!({"active":0,"completed":1,"steps":[],"next_cursor":null})
    );
    check_fact(host, quest)?;
    Ok(())
}

// A service may have decided on a fact. The writer has to find the record
// behind it unchanged.
fn check_fact(host: &Host, quest: &Quest) -> Result<()> {
    let active = host.active()?;
    let mut guard = super::Reads::default();
    let key = json!({"quest":quest.pins.root.id,"player":quest.player});
    let finished = host
        .store
        .read(|tx| guard.fact(tx, &active, quest.network, "trail.finished", &key))?;
    assert_eq!(finished, json!(true));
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
        let quest = Quest::install(&store, network, player, fixture::folder()).await?;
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
    let listener = staff(
        &Authenticator::new(store.clone()),
        format!("network:{network}"),
        &["trail.completed.read"],
    );
    let public = atoll_auth::registry()?
        .public_events(&listener)?
        .remove("trail.completed")
        .unwrap();
    let mut events = store.subscribe_from(before);
    let mut completed = 0;
    // One occurrence. Listeners and recipes have to agree on its ID.
    let mut ids = Vec::new();
    for _ in before..after {
        let event = events.recv().await?.unwrap();
        if let Some(seen) = public.delivery(&listener, &event)? {
            assert_eq!(seen.version, 1);
            assert_eq!(seen.body, json!({"outcome":"completed"}));
            assert!(
                !event
                    .payload
                    .to_string()
                    .contains(&quest.player.to_string())
            );
            ids.push(json!(seen.envelope.id));
        }
        if event.topic == effects::PUBLISHED {
            ids.push(event.payload["id"].clone());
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
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], ids[1]);
    // A prepared replay cannot recover a private answer erased in flight.
    let replay = prepare(&host, &turn)?;
    store.write(|tx| receipts::erase(tx, network, quest.player))?;
    let expired = store.write(|tx| replay.commit(tx)).unwrap_err();
    assert_eq!(ApiError::from(expired).code, ErrorCode::Conflict);
    assert_eq!(tokens(&store, &quest)?, 10);
    Ok(())
}

#[tokio::test]
async fn a_list_shows_every_player_their_own_rows_in_their_language() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let mut files = fixture::folder();
    files.remove("part.lock");
    let header = std::str::from_utf8(&files["part.toml"])?.replacen(
        "provide = [",
        "provide = [\n    { kind=\"texts\", id=\"trail.german\", file=\"texts/de.json\" },",
        1,
    );
    files.insert("part.toml".into(), header.into_bytes());
    let german = json!({"trail.list.title":"Aufgaben","trail.list.steps":"{of} Schritte"});
    files.insert("texts/de.json".into(), serde_json::to_vec(&german)?);
    let quest = Quest::install(&store, network, PlayerRef::generate(), files).await?;
    let (host, _) = worker(&store, network);
    let reading = |player: PlayerRef, locale: &str| Reading {
        network,
        player,
        release: quest.pins.release,
        list: "trail.quest_list".into(),
        locale: locale.into(),
        at: 1,
    };
    let show = |reading: &Reading| -> anyhow::Result<_> {
        let mut view = host.read(reading)?;
        assert_eq!(view.rows.len(), 1, "{view:?}");
        let row = view.rows.remove(0);
        assert_eq!(row.entry, quest.pins.root.id);
        assert!(!row.name.is_empty() && row.picture.starts_with("minecraft:"));
        Ok((view.title, row.lines, row.click))
    };
    let open = |title: &str, steps: &str| {
        let lines = vec![steps.to_owned(), "Click to accept".to_owned()];
        (title.to_owned(), lines, Some("accept".to_owned()))
    };
    let own = reading(quest.player, "en-GB");
    let tail = || store.read(ReadTransaction::outbox_tail);
    let before = tail()?;
    assert_eq!(show(&own)?, open("Quests", "3 steps"));
    // A message without a translation stays English.
    let german = reading(quest.player, "de-AT");
    assert_eq!(show(&german)?, open("Aufgaben", "3 Schritte"));
    assert_eq!(tail()?, before);

    deliver(&host, &quest.interaction("accept"))?;
    deliver(&host, &quest.win(InstanceId::generate(), 1))?;
    let (_, lines, click) = show(&own)?;
    assert_eq!(lines, ["1 of 3 steps done", "Click to give up"]);
    assert_eq!(click.as_deref(), Some("abandon"));
    let other = reading(PlayerRef::generate(), "fr");
    assert_eq!(show(&other)?, open("Quests", "3 steps"));

    // Before the quest was published nobody had one. Whoever has started it
    // keeps the row.
    let cms = atoll_kraken::Kraken::new(store.clone(), network);
    let earlier = cms.release(quest.pins.release)?.parent.unwrap();
    let mut empty = other.clone();
    empty.release = earlier;
    let view = host.read(&empty)?;
    assert!(view.rows.is_empty());
    assert_eq!(
        view.note.as_deref(),
        Some("There are no quests right now. Look in again later.")
    );
    let mut kept = own.clone();
    kept.release = earlier;
    assert_eq!(show(&kept)?.1, lines);

    // The player reads a sentence and the owner of the network sees it too.
    // Another player who reads the list later does not take that away.
    let part = "trail.beacon_quests";
    let health = || store.read(|tx| failures::health(tx, network, part));
    let mut broken = own.clone();
    broken.release = atoll_types::ReleaseId::generate();
    let view = host.read(&broken)?;
    assert_eq!((view.title.as_str(), view.rows.len()), ("Quests", 0));
    assert!(view.note.unwrap().contains("cannot be shown right now"));
    show(&own)?;
    let noted = health()?;
    assert!(noted.lists.entries && !noted.click);
    store.write(|tx| failures::forget(tx, network, part))?;
    show(&own)?;
    assert_eq!(health()?, failures::Health::default());
    // Lists and clicks are apart. One that opens repairs no click.
    let click = |success| failures::clicked(&store, network, 1, &[(part.into(), success)]);
    click(false)?;
    show(&own)?;
    assert!(health()?.click);
    click(true)?;

    // A crowd waits for its turn. Without one the player reads that, and
    // nobody takes it for a fault of the part.
    let place = || host.gate.enter(part, gate::Turn::list());
    let crowd = [place()?, place()?];
    assert_eq!(host.read(&own).unwrap_err().code, ErrorCode::RateLimited);
    assert_eq!(health()?, failures::Health::default());
    drop(crowd);
    show(&own)?;
    let mut unknown = own.clone();
    unknown.list = "trail.places".into();
    assert!(host.read(&unknown).is_err());
    Ok(())
}

#[tokio::test]
async fn an_entry_that_cannot_be_read_costs_the_player_only_its_own_row() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let player = PlayerRef::generate();
    let quest = Quest::install(&store, network, player, fixture::folder()).await?;
    let (host, _) = worker(&store, network);
    // The player has started another quest, but its release does not have it.
    let mut gone = quest.pins.clone();
    gone.root.id = ContentId::generate();
    let state = state(&host)?;
    store.write(|tx| {
        let row = state.get(tx, &json!({"quest":gone.root.id,"player":player}))?;
        let started = json!({"step":"lighthouse","status":"active"});
        state.change(tx, &row, Some(started), Some(&gone), Timestamp::now())
    })?;
    let mut reading = Reading {
        network,
        player,
        release: quest.pins.release,
        list: "trail.quest_list".into(),
        locale: "en".into(),
        at: 1,
    };
    let view = host.read(&reading)?;
    let shown: Vec<_> = view.rows.iter().map(|row| row.entry).collect();
    assert_eq!((shown, view.note), (vec![quest.pins.root.id], None));
    let health = store.read(|tx| failures::health(tx, network, "trail.beacon_quests"))?;
    assert!(health.lists.entries);

    // With nothing else to show, the player does not read that there are no
    // quests.
    let cms = atoll_kraken::Kraken::new(store.clone(), network);
    reading.release = cms.release(quest.pins.release)?.parent.unwrap();
    let view = host.read(&reading)?;
    assert!(view.rows.is_empty());
    assert!(view.note.unwrap().contains("cannot be shown right now"));
    Ok(())
}

#[tokio::test]
async fn a_part_that_does_not_run_offers_no_command_until_it_is_whole_again() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let files = fixture::folder();
    let words = files["texts/en.json"].clone();
    let quest = Quest::install(&store, network, PlayerRef::generate(), files).await?;
    // Every start of the network reads the files of its parts again.
    let offered = || -> anyhow::Result<_> {
        let (host, _) = worker(&store, network);
        host.offer_commands(&host.active()?)?;
        let commands = host.auth.part_commands(network);
        Ok((commands.into_keys().collect::<Vec<_>>(), host))
    };
    assert_eq!(offered()?.0, ["quests"]);
    let hash = atoll_store::BlobId::digest(&words).to_string();
    let file = dir.path().join("blobs").join(&hash[..2]).join(&hash[2..]);
    std::fs::remove_file(&file)?;
    let (commands, host) = offered()?;
    assert!(commands.is_empty());
    // Whoever still has the menu open reads that it did not work.
    let reading = Reading {
        network,
        player: quest.player,
        release: quest.pins.release,
        list: "trail.quest_list".into(),
        locale: "en".into(),
        at: 1,
    };
    assert!(host.read(&reading).is_err());
    std::fs::write(&file, words)?;
    assert_eq!(offered()?.0, ["quests"]);
    Ok(())
}

// Two recipes hear the end of a quest. Nobody can read the message of the
// first one, because this public event names no player. The second one counts
// without a page of records, so the port of its cursor stays empty.
fn with_listeners(mut files: Files) -> anyhow::Result<Files> {
    files.remove("part.lock");
    let header = std::str::from_utf8(&files["part.toml"])?.replacen(
        "provide = [",
        r#"provide = [
    { kind="recipe", id="trail.after_a", file="after-a.json" },
    { kind="recipe", id="trail.after_b", file="after-b.json" },
    { kind="service", id="trail.counts", file="components/quests.wasm", definitions=[],
      functions={participation={
        inputs={quest="atoll.text"},
        outputs={active="atoll.number", completed="atoll.number", steps="atoll.list", next_cursor="atoll.proposal"}
      }}
    },"#,
        1,
    );
    files.insert("part.toml".into(), header.into_bytes());
    for (file, uses, constants) in [
        (
            "after-a.json",
            "atoll.notify",
            json!({"message":"trail.accepted"}),
        ),
        (
            "after-b.json",
            "trail.counts.participation",
            json!({"quest":"any"}),
        ),
    ] {
        let recipe = json!({
            "version":1, "on":{"event":"trail.completed","version":1},
            "inputs":{}, "outputs":{}, "connections":[],
            "steps":[{"id":"only","uses":uses,"constants":constants}]
        });
        files.insert(file.into(), serde_json::to_vec(&recipe)?);
    }
    Ok(files)
}

#[tokio::test]
async fn a_recipe_that_fails_does_not_keep_an_event_from_the_next_one() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let files = with_listeners(fixture::folder())?;
    Quest::install(&store, network, PlayerRef::generate(), files).await?;
    let host = worker(&store, network).0;
    let event = Event {
        seq: 1,
        topic: effects::PUBLISHED.into(),
        payload: serde_json::to_value(effects::Published {
            network,
            source: "trail.beacon_quests".into(),
            consumer: "trail.turn_in".into(),
            id: OperationId::generate(),
            occurred_at: 1,
            kind: "trail.completed".into(),
            version: 1,
            body: json!({"outcome":"completed"}),
            history: Default::default(),
        })?,
    };
    let active = host.active()?;
    let send = |open: Option<&failures::Missing>| {
        host.dispatch(&active, "trail.beacon_quests", &event, open)
    };
    let missing = send(None)?;
    assert_eq!(missing.names.len(), 1);
    assert_eq!(missing.recipes, ["trail.after_a".to_owned()].into());
    // The next try reaches only the recipe that is missing. The other one
    // costs no commit, also when a crash has lost the list.
    let on_disk = || std::fs::read(store.data_dir().join(atoll_store::DATABASE));
    let before = on_disk()?;
    for open in [None, Some(&missing)] {
        assert_eq!(send(open)?, missing);
    }
    assert!(
        on_disk()? == before,
        "a served recipe has written to the disk"
    );
    let stranger = failures::Missing {
        names: [atoll_store::BlobId::digest(b"nobody")].into(),
        ..missing
    };
    assert_eq!(send(Some(&stranger))?, failures::Missing::default());
    let registry = atoll_auth::registry()?;
    let auth = Authenticator::new(store.clone());
    let auditor = staff(&auth, "local".into(), &["audit.read"]);
    let filter = json!({"scope":format!("network:{network}"),"outcome":"success","limit":100});
    let page = read(&registry, &auditor, "audit.query", filter).await?;
    let delivered: Vec<_> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["operation"] == "part.deliver")
        .map(|row| row["target"].clone())
        .collect();
    assert_eq!(delivered, [json!("trail.after_b")]);
    Ok(())
}

// A reviewed change over the shipped component. It depends on one record of
// the player, which only the plan sees: a write cannot use a bounded page.
fn with_survey(mut files: Files) -> anyhow::Result<Files> {
    files.remove("part.lock");
    let header = std::str::from_utf8(&files["part.toml"])?.replacen(
        "provide = [",
        r#"provide = [
    { kind="operation", id="trail.survey", file="survey.json" },
    { kind="service", id="trail.surveys", file="components/quests.wasm", definitions=[],
      functions={participation={
        inputs={quest="trail.quest", player="atoll.player"},
        outputs={active="atoll.number", completed="atoll.number", steps="atoll.list", next_cursor="atoll.text"},
        facts={done={fact="trail.finished", key={quest="quest", player="player"}}}
      }}
    },"#,
        1,
    );
    files.insert("part.toml".into(), header.into_bytes());
    let mut survey: Value = serde_json::from_slice(&files["types/participation.json"])?;
    survey["risk"] = json!("write");
    survey["uses"] = json!("trail.surveys.participation");
    survey["input"] = json!({
        "type":"object", "additionalProperties":false, "required":["quest","player"],
        "properties":{
            "quest":{"type":"string","x-atoll-type":"trail.quest"},
            "player":{"type":"string","x-atoll-type":"atoll.player"}
        }
    });
    files.insert("survey.json".into(), serde_json::to_vec(&survey)?);
    Ok(files)
}

async fn read(
    registry: &Registry,
    ctx: &Context,
    name: &str,
    input: Value,
) -> std::result::Result<Value, ApiError> {
    let call = Call {
        input,
        ..Default::default()
    };
    registry.dispatch(&ctx.fresh(), name, call).await
}

async fn plan(
    registry: &Registry,
    ctx: &Context,
    name: &str,
    input: &Value,
) -> std::result::Result<(Plan, Context, Call), ApiError> {
    let mut call = Call {
        mode: Mode::Plan,
        input: input.clone(),
        plan_id: None,
    };
    let output = registry.dispatch(&ctx.fresh(), name, call.clone()).await?;
    let plan: Plan = serde_json::from_value(output).unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    let approved = ctx.fresh().with_approval(&plan, &ctx.principal);
    Ok((plan, approved, call))
}

#[tokio::test]
async fn the_registry_reaches_the_component_and_settles_an_operation_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let files = with_survey(fixture::folder())?;
    let player = fixture::visitor(&store, network)?;
    let quest = Quest::install(&store, network, player, files).await?;
    let host = Arc::new(worker(&store, network).0);
    let auth = Authenticator::new(store.clone()).with_part_service(host.clone());
    let registry = atoll_auth::registry()?;
    let scope = format!("network:{network}");
    let ctx = staff(&auth, scope.clone(), &["trail.progress.read"]);
    let input = json!({"quest":quest.pins.root.id});
    let empty = read(&registry, &ctx, "trail.participation", input.clone()).await?;
    assert_eq!(
        empty,
        json!({"active":0,"completed":0,"steps":[],"next_cursor":null})
    );
    let stranger = staff(&auth, scope.clone(), &["trail.completed.read"]);
    let denied = read(&registry, &stranger, "trail.participation", input.clone()).await;
    assert_eq!(denied.unwrap_err().code, ErrorCode::Forbidden);

    let survey = json!({"quest":quest.pins.root.id,"player":quest.player});
    let (review, approved, call) = plan(&registry, &ctx, "trail.survey", &survey).await?;
    assert_eq!(review.impact.changes, json!({"effects":[],"result":empty}));
    let first = registry
        .dispatch(&approved, "trail.survey", call.clone())
        .await?;
    assert_eq!(first, empty);

    // The next plan is bound to a record that its result does not show.
    let (_, late, stale) = plan(&registry, &ctx, "trail.survey", &survey).await?;
    deliver(&host, &quest.interaction("accept"))?;
    let error = registry.dispatch(&late, "trail.survey", stale).await;
    assert!(atoll_ops::is_stale_plan(&error.unwrap_err()));
    // A lost response comes from the receipt, not from the new state.
    let replay = registry.dispatch(&approved, "trail.survey", call).await?;
    assert_eq!(replay, first);
    let output = read(&registry, &ctx, "trail.participation", input).await?;
    assert_eq!(
        output["steps"],
        json!([{"step":"lighthouse","waiting":1,"abandoned":0}])
    );

    // The registry names who ran the operation. The host records only the
    // recipe, which nobody called.
    let auditor = staff(&auth, "local".into(), &["audit.read"]);
    let filter = json!({"scope":scope,"outcome":"success","limit":100});
    let page = read(&registry, &auditor, "audit.query", filter).await?;
    let rows = page["items"].as_array().unwrap();
    let actors = |operation: &str| -> Vec<_> {
        let named = rows.iter().filter(|row| row["operation"] == operation);
        named.map(|row| row["actor"].clone()).collect()
    };
    assert_eq!(actors("trail.survey"), [json!(ctx.principal.id)]);
    assert_eq!(actors("part.deliver"), [json!("local")]);
    Ok(())
}
