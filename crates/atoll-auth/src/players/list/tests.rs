use super::*;
use atoll_ops::{
    PrincipalKind,
    privacy::{POLICY, Policy},
};
use atoll_store::{Store, WriteTransaction};
use atoll_types::{
    InstanceId, OperationId,
    players::{Destination, Profile, SessionEpoch},
};

use crate::{
    Authenticator, Scope,
    players::{SESSIONS, privacy::PrivacyRegistry},
};

fn closed(auth: &Authenticator, network: NetworkId, index: u8) -> (Subject, Session) {
    let subject = Subject {
        network,
        player: format!("00000000-0000-4000-8000-{index:012}")
            .parse()
            .unwrap(),
    };
    let active = auth
        .player_login(
            subject,
            Profile {
                name: format!("Reef{index}"),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "lobby".into(),
            },
        )
        .unwrap();
    auth.player_disconnect(subject, active.session().epoch)
        .unwrap();
    (subject, active.session().clone())
}

fn args(cursor: Option<Cursor>) -> PlayerListQuery {
    PlayerListQuery {
        prefix: None,
        limit: Some(1),
        cursor,
    }
}

#[test]
fn visits_ignore_expired_epochs_before_the_sweep_and_count_a_transfer_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let network = NetworkId::generate();
    let (subject, session) = closed(&auth, network, 1);
    let now = Timestamp::now();
    let ago = |seconds| now.checked_sub(Duration::from_secs(seconds)).unwrap();
    let interval = |from, to| Session {
        epoch: SessionEpoch::generate(),
        started_at: ago(from),
        ended_at: Some(ago(to)),
        ..session.clone()
    };
    let history = vec![
        interval(180_000, 172_800), // exactly at the exclusive cutoff
        interval(120_000, 115_000),
        interval(115_000, 110_000), // immediate transfer
        interval(109_000, 108_000),
    ];
    let policy = |history| Policy {
        history,
        ..Policy::default()
    };
    store
        .write(|tx| {
            tx.put(POLICY, &(), &policy(2), None)?;
            tx.put(SESSIONS, &subject, &history, None)?;
            Ok(())
        })
        .unwrap();

    let read = || {
        store
            .read(|tx| Ok(page(tx, network, args(None), now)?))
            .unwrap()
    };
    let retained = read();
    let row = &retained.items[0];
    assert_eq!(row.visits, 2);
    assert_eq!(row.seconds, 11_000);
    assert_eq!(row.first_seen, Some(ago(120_000)));
    assert_eq!(row.last_seen, Some(ago(108_000)));

    // The audit transaction must refuse a page selected before a policy
    // change. An active profile remains searchable without expired dates.
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let token = auth.login("owner", &password, "fixture").unwrap().token;
    let ctx = auth.context(
        auth.authenticate(&token, PrincipalKind::Staff, Some(Scope::Network(network)))
            .unwrap(),
    );
    let check = List::read_check(&retained).unwrap();
    store
        .write(|tx| {
            check(&ctx, tx)?;
            tx.put(POLICY, &(), &policy(1), None)?;
            assert_eq!(check(&ctx, tx).unwrap_err().code, ErrorCode::Forbidden);
            Ok(())
        })
        .unwrap();
    let current = read();
    let row = &current.items[0];
    assert_eq!(row.name, "Reef1");
    assert_eq!((row.visits, row.seconds), (0, 0));
    assert_eq!((row.first_seen, row.last_seen), (None, None));
    store
        .write(|tx| {
            PrivacyRegistry::default().retain(tx, subject, ago(86_400), now)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        serde_json::to_value(current).unwrap(),
        serde_json::to_value(read()).unwrap()
    );
}

#[test]
fn equal_visit_times_are_ordered_by_reference_and_have_no_empty_tail_page() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let network = NetworkId::generate();
    let (first, mut session) = closed(&auth, network, 1);
    let (second, _) = closed(&auth, network, 2);
    let now = Timestamp::now();
    session.ended_at = Some(now);
    store
        .write(|tx| {
            for subject in [first, second] {
                session.epoch = SessionEpoch::generate();
                tx.put(SESSIONS, &subject, &vec![session.clone()], None)?;
            }
            Ok(())
        })
        .unwrap();

    store
        .read(|tx| {
            let first = page(tx, network, args(None), now)?;
            let second = page(tx, network, args(Some(first.next_cursor.unwrap())), now)?;
            assert!(first.items[0].reference < second.items[0].reference);
            assert!(second.next_cursor.is_none());
            Ok(())
        })
        .unwrap();
}
