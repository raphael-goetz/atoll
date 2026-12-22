//! Exercise durable, network-scoped routing history and publication fences.
#![cfg(test)]

use atoll_control::{
    Boundary, Change, CreateNetwork, GetRoutingPolicy, PublishRoutingPolicy, Query, Resources,
    RoutingHistory, RoutingPublication, ValidateRoutingPolicy,
};
use atoll_routing::{Rule, RuleSet};
use atoll_store::{Storage, Store};
use atoll_types::{ApiError, ErrorCode, NetworkId, Timestamp};

const LOCAL: Boundary = Boundary::Installation;

fn apply<C: Change>(store: &Store, change: C) -> Result<C::Output, ApiError> {
    Ok(store.write(|tx| {
        let prepared = change.preview(tx, store, LOCAL, Timestamp::now())?;
        Ok(prepared.commit(tx)?)
    })?)
}

fn query<Q: Query>(store: &Store, read: Q) -> Q::Output {
    store.read(|tx| Ok(read.query(tx, LOCAL)?)).unwrap()
}

fn network(store: &Store, name: &str) -> NetworkId {
    apply(
        store,
        CreateNetwork {
            name: name.into(),
            budget: Resources {
                cpu_millis: 1000,
                memory_mib: 1024,
            },
            headroom: Resources::default(),
        },
    )
    .unwrap()
    .id
}

fn publish(network_id: NetworkId, expected_revision: u64, name: &str) -> PublishRoutingPolicy {
    PublishRoutingPolicy {
        network_id,
        expected_revision,
        policy: RuleSet {
            rules: vec![Rule {
                name: name.into(),
                ..Rule::default()
            }],
        },
    }
}

#[test]
fn invalid_or_stale_publications_do_not_advance_the_active_head_or_history() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network_id = network(&store, "test");
    let other = network(&store, "other");
    let active = || GetRoutingPolicy { network_id };
    assert_eq!(query(&store, active()), RoutingPublication::default());
    let first = apply(&store, publish(network_id, 0, "first")).unwrap();
    assert_eq!(first.revision, 1);
    let invalid = publish(network_id, 1, "");
    let validation = query(
        &store,
        ValidateRoutingPolicy {
            network_id,
            policy: invalid.policy.clone(),
        },
    );
    let error = apply(&store, invalid).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.field_paths(), ["policy.rules[0].name"]);
    assert_eq!(
        error.details["errors"],
        serde_json::json!(validation.errors)
    );
    assert_eq!(
        apply(&store, publish(network_id, 0, "stale"))
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(query(&store, active()), first);
    let stale = store
        .read(|tx| {
            Ok(publish(network_id, 1, "stale").preview(tx, &store, LOCAL, Timestamp::now())?)
        })
        .unwrap();
    let second = apply(&store, publish(network_id, 1, "second")).unwrap();
    assert_eq!(second.revision, 2);
    assert!(store.write(|tx| Ok(stale.commit(tx)?)).is_err());

    // A later failure in the surrounding transaction must undo the head and the row.
    let aborted: atoll_store::Result<()> = store.write(|tx| {
        publish(network_id, 2, "aborted")
            .preview(tx, &store, LOCAL, Timestamp::now())?
            .commit(tx)?;
        Err(ApiError::new(ErrorCode::Internal, "Test rollback").into())
    });
    assert!(aborted.is_err());
    drop(store);
    let reopened = Store::open(dir.path()).unwrap();
    assert_eq!(query(&reopened, active()), second);
    assert_eq!(
        query(&reopened, GetRoutingPolicy { network_id: other }).revision,
        0
    );
    let page = |before, limit| {
        query(
            &reopened,
            RoutingHistory {
                network_id,
                before,
                limit,
            },
        )
    };
    assert_eq!(page(None, None), [second.clone(), first.clone()]);
    assert_eq!(page(None, Some(1)), [second]);
    assert_eq!(page(Some(2), Some(1)), [first]);
    assert!(page(Some(1), None).is_empty());
    assert_eq!(
        apply(&reopened, publish(network_id, 2, "third"))
            .unwrap()
            .revision,
        3
    );
}
