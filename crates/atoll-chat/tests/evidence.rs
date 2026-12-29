//! Drive real dispatches against a virtual server clock. All text is synthetic.
#![cfg(test)]

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use atoll_chat::{
    Audience, Enforcement, Pipeline, Preference,
    evidence::{Investigation, MAX_PER_AUTHOR, Occupancy},
};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp,
    chat::{ChatGroupId, Configuration, Dispatch, Message, Origin, Retention, Route, Window},
    moderation::{Check, CheckContext},
    players::PlayerRef,
};

fn at(ms: u64) -> Timestamp {
    "2026-01-01T00:00:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .checked_add(Duration::from_millis(ms))
        .unwrap()
}

fn fails<T>(result: Result<T, ApiError>, code: ErrorCode) {
    assert_eq!(result.err().map(|error| error.code), Some(code));
}

fn capture(config: &mut Configuration, name: &str, window: Option<Window>) {
    let channel = config.channels.iter_mut().find(|c| c.name == name).unwrap();
    channel.retention = Retention::Private(window);
}

struct Peers<const N: usize = 3>([PlayerRef; N]);

impl Peers {
    fn new() -> Self {
        Self(std::array::from_fn(|_| PlayerRef::generate()))
    }
}

impl<const N: usize> Peers<N> {
    fn send(
        &self,
        pipe: &mut Pipeline,
        sender: PlayerRef,
        route: Route,
        raw: &str,
        ms: u64,
    ) -> Dispatch {
        let context = CheckContext::new(
            sender,
            Check::Chat {
                channel: route.channel().into(),
            },
        );
        let message = Message {
            sender,
            route,
            raw: raw.into(),
            origin: Origin::Unsigned,
            client_timestamp: None,
        };
        let sent = pipe.dispatch(
            &message,
            &context,
            Enforcement::Snapshot(&[]),
            self,
            at(ms),
            |_| true,
        );
        assert!(sent.record.delivered > 0);
        sent
    }
}

impl<const N: usize> Audience for Peers<N> {
    fn candidates(&self, _: &Route) -> &[PlayerRef] {
        &self.0
    }
    fn reply_target(&self, _: PlayerRef) -> Option<PlayerRef> {
        None
    }
    fn member(&self, _: PlayerRef, _: &Route) -> bool {
        true
    }
    fn muted(&self, _: PlayerRef, _: &Route) -> bool {
        false
    }
    fn blocked(&self, _: PlayerRef, _: PlayerRef) -> bool {
        false
    }
    fn visible(&self, viewer: PlayerRef, other: PlayerRef) -> bool {
        viewer != self.0[2] && other != self.0[2]
    }
    fn preference(&self, _: PlayerRef, _: &Route) -> Preference {
        Preference::Receive
    }
}

#[test]
fn an_erased_player_leaves_every_buffer_and_is_not_captured_again() {
    let network = NetworkId::generate();
    let mut config = Configuration::default();
    let limit = Window {
        seconds: 60,
        ..Window::default()
    };
    capture(&mut config, "direct", Some(limit));
    let mut pipe = Pipeline::new(network, config).unwrap();
    let peers = Peers::new();
    let [erased, other, _] = peers.0;
    let history = pipe.history();
    let theirs = peers.send(&mut pipe, erased, Route::Public, "synthetic one", 0);
    let private = peers.send(&mut pipe, erased, Route::Direct(other), "synthetic two", 1);
    let kept = peers.send(&mut pipe, other, Route::Public, "synthetic three", 2);
    let shown = |history: &atoll_chat::evidence::History, id| {
        let evidence = history.public(network, id, at(9)).unwrap();
        serde_json::to_string(&evidence).unwrap()
    };
    assert!(shown(&history, kept.record.id).contains(&erased.to_string()));

    let players = BTreeSet::from([erased]);
    fails(
        history.forget(NetworkId::generate(), &players),
        ErrorCode::Forbidden,
    );
    let before = history.expire(at(9)).unwrap();
    history.forget(network, &players).unwrap();
    fails(
        history.public(network, theirs.record.id, at(9)),
        ErrorCode::NotFound,
    );
    fails(
        history.participant(network, other, private.record.id, at(9)),
        ErrorCode::NotFound,
    );
    let text = shown(&history, kept.record.id);
    assert!(text.contains("synthetic three"));
    assert!(!text.contains(&erased.to_string()));
    let after = history.expire(at(9)).unwrap();
    assert_eq!((before.entries, after.entries), (2, 1));
    assert!(after.bytes < before.bytes);

    // A session that ends a moment later does not refill the buffer.
    let late = peers.send(&mut pipe, erased, Route::Public, "synthetic four", 3);
    let reply = peers.send(&mut pipe, other, Route::Public, "synthetic five", 4);
    history.forget(network, &players).unwrap();
    fails(
        history.public(network, late.record.id, at(9)),
        ErrorCode::NotFound,
    );
    assert!(!shown(&history, reply.record.id).contains(&erased.to_string()));

    // Usage accounting still empties the buffer exactly.
    assert_eq!(history.expire(at(999_000)).unwrap(), Occupancy::default());
}

#[test]
fn erasing_a_bystander_keeps_another_recipients_report_verifiable() {
    use atoll_moderation::cases::{self, Filing, Reporter};
    use atoll_store::{Storage, Store};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let mut pipe = Pipeline::new(network, Configuration::default()).unwrap();
    let peers = Peers::new();
    let [reporter, bystander, _] = peers.0;
    let subject = PlayerRef::generate();
    let history = pipe.history();
    let sent = peers.send(&mut pipe, subject, Route::Public, "reported", 0);
    assert_eq!(sent.record.delivered, 2);
    history
        .forget(network, &BTreeSet::from([bystander]))
        .unwrap();
    let statement = CaseId::generate();
    let snapshot = history
        .freeze_public(network, reporter, statement, sent.record.id, at(1))
        .unwrap();
    assert_eq!(snapshot.evidence.dispatch.record.delivered, 1);
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains(&bystander.to_string())
    );
    fails(
        history.freeze_public(network, bystander, statement, sent.record.id, at(1)),
        ErrorCode::NotFound,
    );
    store
        .write(|tx| {
            let filed = cases::report(
                tx,
                network,
                Filing {
                    statement,
                    reporter: Reporter::Player(reporter),
                    subject,
                    reason: "Report".into(),
                    evidence: vec![snapshot],
                    at: at(1),
                },
            )?;
            let case = cases::get(tx, network, filed.case_id)?;
            assert!(case.intact(&case.evidence[0]));
            Ok(())
        })
        .unwrap();
}

#[test]
fn erasure_rows_outlive_the_longest_window_and_are_pruned() {
    use atoll_chat::privacy;
    use atoll_store::{Storage, Store};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let player = PlayerRef::generate();
    store
        .write(|tx| Ok(privacy::erase(tx, network, player, at(0))?))
        .unwrap();
    let hours = |n: u64| at(n * 3_600_000);
    for (now, rows) in [(hours(24), 1), (hours(25), 0)] {
        let due = store.read(|tx| Ok(privacy::preview(tx, now)?)).unwrap();
        let pruned = store.write(|tx| Ok(privacy::retain(tx, now)?)).unwrap();
        assert_eq!((due, pruned), (1 - rows, 1 - rows));
        let erased = store.read(|tx| Ok(privacy::erased(tx, network)?)).unwrap();
        assert_eq!(erased.len(), rows);
        let elsewhere = store
            .read(|tx| Ok(privacy::erased(tx, NetworkId::generate())?))
            .unwrap();
        assert!(elsewhere.is_empty());
    }
}

#[test]
fn freeze_requires_delivery_and_survives_the_exclusive_fifteen_minute_boundary() {
    let network = NetworkId::generate();
    let mut pipe = Pipeline::new(network, Configuration::default()).unwrap();
    let peers = Peers::new();
    let [reporter, _, hidden] = peers.0;
    let history = pipe.history();
    let case = CaseId::generate();
    let sent = peers.send(
        &mut pipe,
        PlayerRef::generate(),
        Route::Public,
        "sample",
        100,
    );
    let id = sent.record.id;
    // A concurrent read can have sampled the clock before the enqueue.
    fails(history.public(network, id, at(99)), ErrorCode::NotFound);
    assert!(history.records(network, 1, at(99)).unwrap().is_empty());
    fails(
        history.public(NetworkId::generate(), id, at(100)),
        ErrorCode::Forbidden,
    );
    fails(
        history.freeze_public(network, hidden, case, id, at(100)),
        ErrorCode::NotFound,
    );
    let frozen = history
        .freeze_public(network, reporter, case, id, at(900_099))
        .unwrap();
    assert_eq!(history.expire(at(900_099)).unwrap().entries, 1);
    fails(
        history.freeze_public(network, reporter, case, id, at(900_100)),
        ErrorCode::NotFound,
    );
    assert_eq!(history.expire(at(900_100)).unwrap(), Occupancy::default());
    assert_eq!(frozen.case_id, case);
    assert_eq!(frozen.frozen_at, at(900_099));
    assert_eq!(frozen.evidence.dispatch.record, sent.record);
    assert!(frozen.evidence.dispatch.displayed == sent.displayed);
    let bytes = serde_json::to_vec(&(case, at(900_099), &frozen.evidence)).unwrap();
    assert_eq!(frozen.digest, blake3::hash(&bytes).to_hex().to_string());
}

#[test]
fn recent_reports_follow_each_author_across_channel_chatter_and_eviction() {
    let network = NetworkId::generate();
    let mut pipe = Pipeline::new(network, Configuration::default()).unwrap();
    let history = pipe.history();
    let peers = Peers::new();
    let [reporter, _, hidden] = peers.0;
    let subject = PlayerRef::generate();
    let other = PlayerRef::generate();
    let statement = CaseId::generate();
    let source = peers.send(&mut pipe, subject, Route::Public, "source", 0);
    let mut ids = Vec::new();
    for i in 0..=MAX_PER_AUTHOR {
        let body = format!("line {i}");
        let sent = peers.send(&mut pipe, other, Route::Public, &body, i as u64 * 1_000);
        ids.push(sent.record.id);
    }
    let now = at(MAX_PER_AUTHOR as u64 * 1_000);
    assert_eq!(history.expire(now).unwrap().entries, MAX_PER_AUTHOR + 1);
    fails(history.public(network, ids[0], now), ErrorCode::NotFound);
    assert!(history.public(network, ids[1], now).is_ok());
    let freeze = |viewer, author| {
        history
            .freeze_recent_public(network, viewer, author, statement, now)
            .unwrap()
    };
    assert!(freeze(hidden, subject).is_empty());
    let preserved = freeze(reporter, subject);
    assert_eq!(preserved.len(), 1);
    assert_eq!(preserved[0].evidence.dispatch.record.id, source.record.id);
    // A linked report may cite older entries. Read only the chosen author's
    // deliveries, once per id, in the order the reporter supplied.
    let citations = [ids[1], ids[0], source.record.id, ids[1], ids[4]];
    let cited = |viewer| {
        history
            .freeze_cited_public(network, viewer, other, statement, &citations, now)
            .unwrap()
    };
    assert!(cited(hidden).is_empty());
    let selected = cited(reporter);
    assert!(
        selected
            .iter()
            .map(|s| s.evidence.dispatch.record.id)
            .eq([ids[1], ids[4]])
    );
    let recent = freeze(reporter, other);
    assert_eq!(recent.len(), 8);
    assert!(
        recent
            .iter()
            .map(|s| s.evidence.dispatch.record.id)
            .eq(ids.into_iter().rev().take(8))
    );
    assert!(
        history
            .freeze_recent_public(network, reporter, subject, statement, at(900_000))
            .unwrap()
            .is_empty()
    );
    assert!(atoll_moderation::cases::verify(&preserved[0]));
}

#[test]
fn reports_fit_the_transport_budget_without_truncating_audiences() {
    let network = NetworkId::generate();
    let mut pipe = Pipeline::new(network, Configuration::default()).unwrap();
    let peers = Peers::<1024>(std::array::from_fn(|_| PlayerRef::generate()));
    let subject = PlayerRef::generate();
    for i in 0..8 {
        peers.send(
            &mut pipe,
            subject,
            Route::Public,
            &format!("line {i}"),
            i * 1_000,
        );
    }
    let snapshots = pipe
        .history()
        .freeze_recent_public(network, peers.0[0], subject, CaseId::generate(), at(8_000))
        .unwrap();
    assert!((1..8).contains(&snapshots.len()));
    assert!(serde_json::to_vec(&snapshots).unwrap().len() <= 220 * 1024);
    assert!(
        snapshots
            .iter()
            .all(|s| s.evidence.dispatch.record.delivered == 1023)
    );
}

#[test]
fn public_burst_at_one_hundred_messages_per_second_evicts_oldest_first() {
    let network = NetworkId::generate();
    let mut config = Configuration::default();
    config.public_window.bytes = 8_192;
    let budget = config.public_window.bytes as usize;
    let mut pipe = Pipeline::new(network, config).unwrap();
    let history = pipe.history();
    let peers = Peers::new();
    let players: [_; 100] = std::array::from_fn(|_| PlayerRef::generate());
    let mut ids = Vec::new();
    let start = Instant::now();
    for symbol in 'a'..='j' {
        let body = symbol.to_string().repeat(500);
        for player in players {
            let ms = ids.len() as u64 * 10;
            let sent = peers.send(&mut pipe, player, Route::Public, &body, ms);
            ids.push(sent.record.id);
            let used = history.expire(at(ms)).unwrap();
            assert!(used.bytes <= budget && used.bytes >= 500 * used.entries);
            assert!(used.entries > 0);
        }
    }
    let used = history.expire(at(10_000)).unwrap();
    println!(
        "1,000 dispatches in {:?}, {} retained, {} bytes",
        start.elapsed(),
        used.entries,
        used.bytes
    );
    assert!(used.entries < ids.len());
    fails(
        history.public(network, ids[0], at(10_000)),
        ErrorCode::NotFound,
    );
    let records = history.records(network, 100, at(10_000)).unwrap();
    assert_eq!(records.len(), used.entries);
    assert!(
        records
            .iter()
            .map(|r| r.id)
            .eq(ids.into_iter().rev().take(used.entries))
    );
}

#[test]
fn oversize_capture_cannot_exceed_budget_or_cancel_delivery() {
    let network = NetworkId::generate();
    let mut config = Configuration::default();
    config.public_window.bytes = 1;
    let mut pipe = Pipeline::new(network, config).unwrap();
    Peers::new().send(&mut pipe, PlayerRef::generate(), Route::Public, "sample", 0);
    assert_eq!(pipe.history().expire(at(0)).unwrap(), Occupancy::default());
}

#[test]
fn private_capture_is_opt_in_and_disabling_it_discards_old_entries() {
    let network = NetworkId::generate();
    let sender = PlayerRef::generate();
    let peers = Peers::new();
    let recipient = peers.0[0];
    let mut config = Configuration::default();
    let mut pipe = Pipeline::new(network, config.clone()).unwrap();
    let history = pipe.history();
    let route = Route::Direct(recipient);
    let uncaptured = peers
        .send(&mut pipe, sender, route.clone(), "before", 0)
        .record
        .id;
    fails(
        history.participant(network, recipient, uncaptured, at(0)),
        ErrorCode::NotFound,
    );
    let window = Window {
        seconds: 3,
        bytes: 4096,
    };
    config.revision += 1;
    capture(&mut config, "direct", Some(window));
    pipe.install(config.clone()).unwrap();
    let id = peers
        .send(&mut pipe, sender, route.clone(), "during", 100)
        .record
        .id;
    fails(history.public(network, id, at(100)), ErrorCode::NotFound);
    assert!(history.records(network, 100, at(100)).unwrap().is_empty());
    for player in [sender, recipient] {
        let view = history.participant(network, player, id, at(100)).unwrap();
        assert_eq!(view.displays[0].text, "during");
    }
    fails(
        history.participant(network, peers.0[1], id, at(100)),
        ErrorCode::NotFound,
    );
    fails(
        history.participant(network, sender, uncaptured, at(100)),
        ErrorCode::NotFound,
    );
    for policy in [None, Some(window)] {
        config.revision += 1;
        capture(&mut config, "direct", policy);
        pipe.install(config.clone()).unwrap();
        fails(
            history.participant(network, sender, id, at(100)),
            ErrorCode::NotFound,
        );
    }
    let later = peers.send(&mut pipe, sender, route, "later", 200).record.id;
    assert!(
        history
            .participant(network, recipient, later, at(3_199))
            .is_ok()
    );
    fails(
        history.participant(network, recipient, later, at(3_200)),
        ErrorCode::NotFound,
    );
}

#[test]
fn only_an_acknowledged_delivery_or_an_exact_live_grant_permits_private_reads() {
    let network = NetworkId::generate();
    let peers = Peers::new();
    let [first, second, hidden] = peers.0;
    let mut config = Configuration::default();
    capture(&mut config, "party", Some(Window::default()));
    let mut pipe = Pipeline::new(network, config).unwrap();
    let history = pipe.history();
    let sender = PlayerRef::generate();
    let route = Route::Party(ChatGroupId::generate());
    let sent = peers.send(&mut pipe, sender, route, "sample", 0);
    let id = sent.record.id;
    let view = history.participant(network, second, id, at(0)).unwrap();
    assert_eq!(view.displays.len(), 1);
    assert_eq!(view.displays[0].text, "sample");
    let encoded = serde_json::to_string(&view).unwrap();
    for player in [first, sender, hidden, second] {
        assert!(!encoded.contains(&player.to_string()));
    }
    fails(
        history.participant(network, hidden, id, at(0)),
        ErrorCode::NotFound,
    );
    let actor = AccountId::generate();
    let case = CaseId::generate();
    let grant = Investigation {
        network,
        investigator: actor,
        case_id: case,
        id,
        expires_at: at(1_000),
    };
    for (owner, staff, scope, source) in [
        (NetworkId::generate(), actor, case, id),
        (network, AccountId::generate(), case, id),
        (network, actor, CaseId::generate(), id),
        (
            network,
            actor,
            case,
            atoll_types::chat::MessageId::generate(),
        ),
    ] {
        fails(
            history.investigate(owner, staff, scope, source, &grant, at(0)),
            ErrorCode::Forbidden,
        );
    }
    let found = history
        .investigate(network, actor, case, id, &grant, at(999))
        .unwrap();
    assert!(found.dispatch.displayed == sent.displayed);
    fails(
        history.investigate(network, actor, case, id, &grant, at(1_000)),
        ErrorCode::Forbidden,
    );
}

#[test]
fn private_pressure_cannot_displace_public_or_other_private_evidence() {
    let network = NetworkId::generate();
    let mut config = Configuration::default();
    let window = Window {
        seconds: 60,
        bytes: 4096,
    };
    capture(&mut config, "direct", Some(window));
    capture(&mut config, "party", Some(window));
    let mut pipe = Pipeline::new(network, config).unwrap();
    let history = pipe.history();
    let peers = Peers::new();
    let sender = PlayerRef::generate();
    let recipient = peers.0[0];
    let public = peers.send(&mut pipe, sender, Route::Public, "public", 0);
    let party = peers.send(
        &mut pipe,
        sender,
        Route::Party(ChatGroupId::generate()),
        "party",
        0,
    );
    let mut direct = Vec::new();
    for (index, symbol) in ('a'..='j').enumerate() {
        let body = symbol.to_string().repeat(500);
        let sent = peers.send(
            &mut pipe,
            sender,
            Route::Direct(recipient),
            &body,
            index as u64 * 1_000,
        );
        direct.push(sent.record.id);
    }
    let now = at(10_000);
    fails(
        history.participant(network, recipient, direct[0], now),
        ErrorCode::NotFound,
    );
    assert!(
        history
            .participant(network, recipient, direct[9], now)
            .is_ok()
    );
    assert!(
        history
            .participant(network, recipient, party.record.id, now)
            .is_ok()
    );
    assert_eq!(
        history.records(network, 100, now).unwrap(),
        vec![public.record]
    );
}

#[test]
fn a_stream_reports_interior_and_trailing_holes() {
    let network = NetworkId::generate();
    let mut pipe = Pipeline::new(network, Configuration::default()).unwrap();
    let peers = Peers::new();
    let [a, b, _] = peers.0;
    for (i, p) in [a, b, a, b].into_iter().enumerate() {
        peers.send(
            &mut pipe,
            p,
            Route::Public,
            &format!("line {i}"),
            i as u64 * 1000,
        );
    }
    let h = pipe.history();
    let early = h.public_since(network, 1, 4, |_| true, at(1_000)).unwrap();
    assert_eq!(early.next, 2);
    assert!(!early.gap);
    h.forget(network, &BTreeSet::from([b])).unwrap();
    let read = |after| {
        h.public_since(network, after, 1, |_| true, at(4000))
            .unwrap()
    };
    let middle = read(1);
    assert!(middle.gap);
    assert_eq!(middle.next, 3);
    let tail = read(3);
    assert!(tail.gap && tail.items.is_empty());
    assert_eq!(tail.next, 4);
    assert!(!read(4).gap);
}

#[test]
fn the_staff_stream_resumes_after_its_cursor_and_reports_evicted_history() {
    let network = NetworkId::generate();
    let mut config = Configuration::default();
    config.public_window.bytes = 8_192;
    let mut pipe = Pipeline::new(network, config).unwrap();
    let peers = Peers::new();
    let [first, second, _] = peers.0;
    let history = pipe.history();
    assert_eq!(history.latest(network).unwrap(), 0);
    for i in 0..4u64 {
        let sender = if i % 2 == 0 { first } else { second };
        peers.send(
            &mut pipe,
            sender,
            Route::Public,
            &format!("line {i}"),
            i * 1_000,
        );
    }
    let all = history
        .public_since(network, 0, 10, |_| true, at(10_000))
        .unwrap();
    assert_eq!(all.items.len(), 4);
    assert!(!all.gap);
    assert_eq!(all.next, history.latest(network).unwrap());
    // Everybody was shown the same text, so there is one variant.
    assert_eq!(all.items[0].texts, ["line 0"]);
    // A filtered page still advances over the entries it skipped.
    let mine = history
        .public_since(network, 0, 10, |r| r.sender == second, at(10_000))
        .unwrap();
    assert_eq!(mine.items.len(), 2);
    assert_eq!(mine.next, all.next);
    let resumed = history
        .public_since(network, all.items[1].cursor, 1, |_| true, at(10_000))
        .unwrap();
    assert_eq!(resumed.items.len(), 1);
    assert_eq!(resumed.items[0].texts[0], "line 2");
    assert_eq!(resumed.next, all.items[2].cursor);
    let empty = history
        .public_since(network, all.next, 10, |_| true, at(10_000))
        .unwrap();
    assert!(empty.items.is_empty() && !empty.gap);
    // A cursor from before a host restart: start over and say so.
    let restarted = history
        .public_since(network, all.next + 1, 10, |_| true, at(10_000))
        .unwrap();
    assert!(restarted.gap);
    assert_eq!(restarted.items, all.items);
    assert_eq!(restarted.next, all.next);
    // Fill the window: the oldest entries go and an old cursor learns of the gap.
    for i in 4..200u64 {
        peers.send(
            &mut pipe,
            first,
            Route::Public,
            &format!("line {i}"),
            i * 1_000,
        );
    }
    let late = history
        .public_since(network, all.items[0].cursor, 5, |_| true, at(300_000))
        .unwrap();
    assert!(late.gap);
    assert!(late.items[0].cursor > all.next);
    fails(
        history.public_since(NetworkId::generate(), 0, 1, |_| true, at(0)),
        ErrorCode::Forbidden,
    );
}
