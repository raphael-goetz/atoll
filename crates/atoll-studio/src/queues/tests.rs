#![cfg(not(target_arch = "wasm32"))]

use crate::route_tests::{change, open, serve_raw};
use atoll_api::Limits;
use atoll_store::Store;

use super::*;

fn sample(network: NetworkId, group: GroupId, instance: InstanceId) -> Snapshot {
    let ticket = |age, ready, detached, connecting, reason| {
        json!({
            "room":group,"age_seconds":age,"ready":ready,"detached":detached,"connecting":connecting,
            "ticket":"secret-ticket","deferred":reason,"player":"secret-player"
        })
    };
    let queues: Queues = serde_json::from_value(json!({
        "queued":2,"connecting":1,"retained":1,"oldest_seconds":63,
        "rooms":{group.to_string():{"deadline":"2026-09-11T08:03:11Z","locked":["secret-roster"]}},
        "tickets":[
            ticket(63,true,false,false,"capacity"),
            ticket(42,false,false,false,"secret-future-reason"),
            ticket(700,false,true,false,"rating"),
            ticket(300,true,false,true,"party")
        ],
        "matches":[{"group":group,"instance":instance,"generation":7,"slot":2,"phase":"running",
            "id":"seat_01ARZ3NDEKTSV4RRFFQ69G5FAV","players":4}]
    }))
    .unwrap();
    let seats: Seats = serde_json::from_value(json!({
        "held":6,"occupied":27,"grants":1,"suspended":true,
        "reservations":[{"session":"secret-session"}]
    }))
    .unwrap();
    let mut snapshot = queues.snapshot(
        network,
        seats,
        BTreeMap::from([(group, "Harbor".to_owned())]),
    );
    snapshot.updated = "08:03:07 UTC".to_owned();
    snapshot
}

#[component]
fn RenderSnapshot(network: NetworkId, group: GroupId, instance: InstanceId) -> Element {
    sample(network, group, instance).render(true)
}

#[test]
fn live_room_counts_exclude_grace_and_in_flight_moves_and_links_keep_scope() {
    let network = NetworkId::generate();
    let group = GroupId::generate();
    let instance = InstanceId::generate();
    let snapshot = sample(network, group, instance);
    assert_eq!(snapshot.rooms[0].cells[..2], [number(2u32), number(1u32)]);
    assert_eq!(
        snapshot.rooms[0].cells[2],
        TableCell::Number(63., "1m 3s".into())
    );
    assert_eq!(
        snapshot.rooms[0].href,
        Route::group(Some(network), group).to_string()
    );
    assert_eq!(
        snapshot.matches[0].href,
        Route::instance(Some(network), group, instance, None, None, None).to_string()
    );

    let html = dioxus::ssr::render_element(rsx! { RenderSnapshot { network,group,instance } });
    for label in [
        "Last updated 08:03:07 UTC",
        "Admission suspended",
        "27 occupied",
        "6 held",
        "Harbor",
        "1 locked until 08:03:11 UTC",
        "No capacity (1)",
        "Other (1)",
        "Running",
        "Generation",
        "Arena slot",
        &snapshot.rooms[0].href,
        &snapshot.matches[0].href,
    ] {
        assert!(html.contains(label), "{label}");
    }
    for private in ["secret-", "Incomplete party", "Rating window"] {
        assert!(!html.contains(private), "{private}");
    }
}

#[test]
fn stale_data_survives_temporary_errors_but_never_loss_of_access() {
    for loss in [
        ErrorCode::Unauthorized,
        ErrorCode::Forbidden,
        ErrorCode::NotFound,
    ] {
        let mut feed = Feed {
            snapshot: Some(sample(
                NetworkId::generate(),
                GroupId::generate(),
                InstanceId::generate(),
            )),
            failure: None,
        };
        feed.fail(ErrorCode::RateLimited);
        assert!(feed.snapshot.is_some() && feed.failure.is_some());
        feed.fail(loss);
        assert!(feed.snapshot.is_none() && feed.failure.is_some());
    }
}

#[tokio::test]
async fn queue_deep_link_requires_a_network_and_reads_both_authorized_views() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server, _, _) = serve_raw(&store, Limits::default()).await;
    let catalog = client.discover().await.unwrap();
    assert!(available(&catalog));
    for hidden in ["queue.inspect", "reservation.inspect"] {
        let mut restricted = catalog.clone();
        restricted.retain(|op| op.name != hidden);
        assert!(!available(&restricted));
    }
    open(
        &client,
        "/queues",
        &["Select a network to inspect its queues and matches."],
    )
    .await;
    open(&client, "/queues?network=invalid", &["Unknown network ID"]).await;
    let network = change(
        &client,
        "network.create",
        json!({
            "name":"pier", "budget":{"cpu_millis":1000,"memory_mib":1024}
        }),
    )
    .await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let path = format!("/queues?network={network}");
    let other = NetworkId::generate();
    assert_eq!(
        path.parse::<Route>().unwrap().with_network(Some(other)),
        Route::queues(Some(other))
    );
    open(
        &client,
        &path,
        &[
            "Queues and matches",
            "Pause updates",
            "Network admission",
            "0 occupied",
            "0 held",
            "No active waiting rooms",
            "No allocated matches",
        ],
    )
    .await;
    server.abort();
}
