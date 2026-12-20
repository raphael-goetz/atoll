use std::time::Duration;

use atoll_store::{EventStream, ReadTransaction, Storage};
use atoll_types::{
    AccountId, CaseId, ErrorCode,
    moderation::{AddressRange, Explanation, SanctionScope},
    players::PlayerRef,
    sanctions::{Issue, Revoke},
};
use serde_json::json;

use super::*;

// Bound the replay by the committed high water mark so unrelated events
// and missing publications cannot cause an indefinite wait.
async fn committed(store: &Store) -> Vec<Event> {
    let tail = store.read(ReadTransaction::outbox_tail).unwrap();
    let mut stream = store.subscribe_from(0);
    let mut events = Vec::new();
    for _ in 0..tail {
        let next = tokio::time::timeout(Duration::from_secs(5), stream.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        events.push(next);
    }
    events
}

#[tokio::test]
async fn real_publication_and_restore_use_their_own_audit_time_and_generation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let cms = Kraken::new(store.clone(), network);
    let author = AccountId::generate();
    let publish = |draft: atoll_kraken::Draft| {
        let proposal = cms.submit_draft(draft.id, draft.edit_version).unwrap();
        cms.publish(draft.id, proposal.digest, author).unwrap()
    };
    let first = publish(cms.create_draft("dev", "private-title", author).unwrap());
    let second = publish(cms.create_draft("dev", "newer", author).unwrap());
    let restore = publish(cms.rollback(first.release, author).unwrap());
    let events: Vec<_> = committed(&store)
        .await
        .iter()
        .filter_map(|event| project(&store, event).unwrap())
        .collect();
    assert_eq!(events.len(), 3);
    for (event, (manifest, expected)) in events.iter().zip([
        (first, "kraken.release.published"),
        (second, "kraken.release.published"),
        (restore, "kraken.release.rolled_back"),
    ]) {
        assert_eq!(event.scope, format!("network:{network}"));
        assert_eq!(event.target, None);
        assert_eq!(
            serde_json::to_value(&event.envelope).unwrap(),
            json!({
                "id": manifest.release, "type": expected, "version": 1,
                "occurred_at": cms.release_audit(manifest.release).unwrap().at,
                "environment": "dev",
                "payload": {"release": manifest.release, "generation": manifest.generation}
            })
        );
    }
}

#[tokio::test]
async fn sanction_never_exports_player_identity_selectors_channels_or_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let reference = SanctionId::generate();
    let now = Timestamp::now();
    let issue = Issue {
        subject: PlayerRef::generate(),
        expected_revision: 0,
        case_id: CaseId::generate(),
        reason: "private-rationale".into(),
        address: Some(AddressRange {
            ipv6: true,
            prefix: 128,
            token: [8; 32],
        }),
        kind: SanctionKind::Mute {
            channels: ["private-channel".into()].into(),
        },
        scope: SanctionScope::Network,
        explanation: Explanation::plain("private-chat"),
        starts_at: now,
        expires_at: None,
    };
    let revoke = Revoke {
        subject: issue.subject,
        id: reference,
        expected_revision: 1,
        reason: "private-appeal".into(),
    };
    store
        .write(|tx| {
            sanction_decided(tx, network, reference, Change::Issue(&issue), now)?;
            sanction_decided(tx, network, reference, Change::Revoke(&revoke), now)?;
            Ok(())
        })
        .unwrap();
    let events = committed(&store).await;
    assert_eq!(events.len(), 2);
    assert_ne!(events[0].payload["event"], events[1].payload["event"]);
    for (event, category) in events.iter().zip(["mute", "revoke"]) {
        let source = project(&store, event).unwrap().unwrap();
        let envelope = source.envelope;
        assert_eq!(source.scope, format!("network:{network}"));
        assert_eq!(
            event.payload,
            json!({
                "network": network, "event": envelope.id, "at": now,
                "reference": reference, "category": category
            })
        );
        let wire = serde_json::to_value(&envelope).unwrap();
        assert_eq!(
            wire,
            json!({
                "id": envelope.id, "type": "sanction.decided", "version": 1,
                "occurred_at": now, "environment": "network",
                "payload": {"reference": reference, "category": category}
            })
        );
        assert_eq!(serde_json::from_value::<Envelope>(wire).unwrap(), envelope);
    }
}

#[tokio::test]
async fn aborted_publications_disappear_and_only_test_events_have_targets() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let target = OperationId::generate();
    let map = MapId::generate();
    let release = MapReleaseId::generate();
    let at = Timestamp::now();
    let aborted = store.write::<()>(|tx| {
        map_published(tx, "local", map, release)?;
        Err(ApiError::new(ErrorCode::Unavailable, "audit unavailable").into())
    });
    assert!(aborted.is_err());
    let id = store
        .write(|tx| {
            map_published(tx, "local", map, release)?;
            Ok(test(tx, "local", target, at)?)
        })
        .unwrap();
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    let events = committed(&store).await;
    assert_eq!(events.len(), 2);
    let publication = project(&store, &events[0]).unwrap().unwrap();
    assert_eq!(publication.scope, "local");
    assert_eq!(publication.target, None);
    assert_eq!(publication.envelope.kind, EventType::MapPublished);
    assert_eq!(publication.envelope.id, release.to_string());
    let payload = serde_json::to_value(&publication.envelope).unwrap();
    assert_eq!(payload["payload"], json!({"map": map, "release": release}));
    let sent = project(&store, &events[1]).unwrap().unwrap();
    assert_eq!(sent.scope, "local");
    assert_eq!(sent.target, Some(target));
    assert_eq!(sent.envelope.id, id);
    assert_eq!(sent.envelope.kind, EventType::Test);
    assert_eq!(
        sent.envelope,
        project(&store, &events[1]).unwrap().unwrap().envelope
    );
    assert_eq!(
        serde_json::to_value(&sent.envelope).unwrap()["payload"],
        json!({})
    );
}
