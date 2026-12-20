//! Drive real dispatches against a virtual server clock. All text is synthetic.
#![cfg(test)]

use std::time::{Duration, Instant};

use atoll_chat::{
    Audience, Enforcement, Pipeline, Preference,
    evidence::{Investigation, Occupancy},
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

struct Peers([PlayerRef; 3]);

impl Peers {
    fn new() -> Self {
        Self(std::array::from_fn(|_| PlayerRef::generate()))
    }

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

impl Audience for Peers {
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
    fn preference(&self, player: PlayerRef, _: &Route) -> Preference {
        if player == self.0[1] {
            Preference::Mask
        } else {
            Preference::Receive
        }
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
fn only_the_acknowledged_variant_or_an_exact_live_grant_permits_private_reads() {
    let network = NetworkId::generate();
    let peers = Peers::new();
    let [plain, masked, hidden] = peers.0;
    let mut config = Configuration::default();
    capture(&mut config, "party", Some(Window::default()));
    let mut pipe = Pipeline::new(network, config).unwrap();
    let history = pipe.history();
    let sender = PlayerRef::generate();
    let route = Route::Party(ChatGroupId::generate());
    let sent = peers.send(&mut pipe, sender, route, "sample", 0);
    let id = sent.record.id;
    let view = history.participant(network, masked, id, at(0)).unwrap();
    assert_eq!(view.displays.len(), 1);
    assert_ne!(view.displays[0].text, "sample");
    let encoded = serde_json::to_string(&view).unwrap();
    for player in [plain, sender, hidden, masked] {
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
