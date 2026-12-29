#![cfg(not(target_arch = "wasm32"))]

use std::rc::Rc;

use crate::{
    App,
    route_tests::{change, interact, open, serve_raw, settle},
};
use atoll_api::Limits;
use atoll_store::{Storage, Store};
use dioxus_history::{History, MemoryHistory};

use super::*;

fn sample(group: GroupId, instance: InstanceId) -> Snapshot {
    let ticket = |rank, age, ready, detached, connecting, reason| {
        json!({
            "room":group,"rank":rank,"age_seconds":age,"ready":ready,"detached":detached,"connecting":connecting,
            "ticket":"secret-ticket","deferred":reason,"player":"secret-player"
        })
    };
    let queues: Queues = serde_json::from_value(json!({
        "queued":3,"connecting":1,"retained":1,"oldest_seconds":63,
        "rooms":{group.to_string():{"deadline":"2026-09-11T08:03:11Z","locked":["secret-roster"]}},
        "tickets":[
            ticket(2,63,true,false,false,"capacity"),
            ticket(1,42,false,false,false,"secret-future-reason"),
            ticket(3,700,false,true,false,"rating"),
            ticket(4,300,true,false,true,"party"),
            {"rank":1,"age_seconds":9,"ready":true,"detached":false,"connecting":false}
        ],
        "matches":[{"group":group,"instance":instance,"generation":7,"slot":2,"phase":"running",
            "id":"seat_01ARZ3NDEKTSV4RRFFQ69G5FAV","players":4}]
    }))
    .unwrap();
    let seats: Seats = serde_json::from_value(json!({
        "held":6,"occupied":27,"grants":1,"suspended":false,
        "reservations":[{"session":"secret-session"}]
    }))
    .unwrap();
    queues.snapshot(seats, BTreeMap::from([(group, "Harbor".to_owned())]), None)
}

#[component]
fn RenderSnapshot(network: NetworkId, group: GroupId, instance: InstanceId) -> Element {
    use_context_provider(|| atoll_ui::page::TechnicalDetails(Signal::new(true)));
    let snapshot = sample(group, instance);
    rsx! {
        {game_lines(&snapshot.lines(network), None)}
        {snapshot.places(network)}
        {snapshot.render(network)}
    }
}

#[test]
fn live_room_counts_exclude_lost_connections_and_moves_and_keep_links_scoped() {
    let network = NetworkId::generate();
    let group = GroupId::generate();
    let instance = InstanceId::generate();
    let snapshot = sample(group, instance);
    let room = &snapshot.rooms[&Some(group)];
    assert_eq!((room.players.len(), room.ready, room.oldest), (2, 1, 63));
    assert_eq!(room.players[0].rank, Some(1));
    assert_eq!(snapshot.rooms[&None].players.len(), 1);
    let html = dioxus::ssr::render_element(rsx! { RenderSnapshot { network,group,instance } });
    for label in [
        "Waiting for 42 seconds",
        "Waiting for 1 minute",
        "Place 1",
        "Place 2",
        "Joining the network",
        "27 seats in use",
        "6 reserved",
        "Harbor",
        "1 in the round",
        "No server has room for another round.",
        "Atoll hasn’t given a reason for the wait.",
        "Running",
        "copy generation 7",
        "arena slot 2",
        &Route::group(Some(network), group).to_string(),
        &Route::instance(Some(network), group, instance, None, None, None).to_string(),
    ] {
        assert!(html.contains(label), "{label}: {html}");
    }
    for private in [
        "secret-",
        "Place 3",
        "Place 4",
        "similar ratings",
        "rest of the party",
    ] {
        assert!(!html.contains(private), "{private}");
    }
}

#[test]
fn the_reason_uses_live_readiness_and_never_promises_a_round_while_paused() {
    let group = GroupId::generate();
    let mut snapshot = sample(group, InstanceId::generate());
    let mut room = snapshot.rooms.remove(&Some(group)).unwrap();
    let mut ticket = room.players[1].clone();
    ticket.deferred = None;
    room.locked = 0;
    room.deadline = None;
    assert_eq!(
        room.reason(&ticket, Some(2), false),
        "Waiting for 1 more player."
    );
    assert_eq!(
        room.reason(&ticket, Some(4), false),
        "Waiting for 3 more players."
    );
    assert!(room.reason(&ticket, Some(2), true).contains("paused"));
    room.deadline = Some(Timestamp::now());
    assert!(room.reason(&ticket, Some(2), false).contains("countdown"));
    room.locked = 2;
    assert!(
        room.reason(&ticket, Some(2), false)
            .contains("being prepared")
    );
}

#[test]
fn waiting_area_names_are_separate_from_private_game_positions() {
    let mut dom = VirtualDom::new(|| {
        let directory: Directory = serde_json::from_value(json!({
            "players":[{"name":"Dock_3","session":"secret-session","reference":"secret-reference"}],
            "total":2
        }))
        .unwrap();
        let line = |game: &str, players| Line {
            game: game.into(),
            href: None,
            players,
            longest: "2 minutes".into(),
            next: "One more player needed".into(),
        };
        rsx! {
            div { id: "one", {game_lines(&[line("Harbor", 2)], Some(&directory))} }
            div { id: "several", {game_lines(&[line("Harbor", 1), line("Pier", 1)], Some(&directory))} }
            div { id: "passing", {game_lines(&[line("Harbor", 1)], Some(&directory))} }
        }
    });
    dom.rebuild_in_place();
    let html = dioxus::ssr::render(&dom);
    assert!(!html.contains("Place 1") && !html.contains("secret-"));
    let (one, rest) = html.split_once("id=\"several\"").unwrap();
    let (several, passing) = rest.split_once("id=\"passing\"").unwrap();
    // With a single game the names belong to it. Otherwise nobody can tell.
    assert!(one.contains("Dock_3 and 1 more") && !one.contains("In the waiting area"));
    assert!(one.contains("One more player needed") && one.contains("2 minutes"));
    for apart in [several, passing] {
        assert!(apart.contains("In the waiting area: Dock_3 and 1 more"));
        assert!(apart.contains("1 player"));
    }
}

#[test]
fn a_waiting_player_has_a_game_only_when_there_is_one_answer() {
    let (harbor, pier) = (GroupId::generate(), GroupId::generate());
    let queues = |rooms: &[Option<GroupId>]| -> Queues {
        let tickets = rooms
            .iter()
            .map(|room| {
                json!({"room":room,"rank":1,"age_seconds":4,"ready":true,"detached":false,
                    "connecting":false,"deferred":null})
            })
            .collect::<Vec<_>>();
        serde_json::from_value(json!({"queued":rooms.len(),"connecting":0,"retained":0,
            "oldest_seconds":4,"rooms":{},"matches":[],"tickets":tickets}))
        .unwrap()
    };
    assert_eq!(queues(&[]).sole_game(1), None);
    assert_eq!(queues(&[None]).sole_game(1), None);
    assert_eq!(queues(&[Some(harbor)]).sole_game(1), Some(harbor));
    assert_eq!(queues(&[Some(harbor)]).sole_game(2), None);
    assert_eq!(
        queues(&[Some(harbor), Some(harbor)]).sole_game(2),
        Some(harbor)
    );
    assert_eq!(queues(&[Some(harbor), Some(pier)]).sole_game(2), None);
}

#[test]
fn stale_data_survives_temporary_errors_but_never_loss_of_access() {
    for loss in [ErrorCode::Unauthorized, ErrorCode::Forbidden] {
        let mut feed = live::Kept::default();
        let group = GroupId::generate();
        feed.update(Ok(sample(group, InstanceId::generate())));
        let at = feed.last_success;
        for error in [
            ErrorCode::RateLimited,
            ErrorCode::Unavailable,
            ErrorCode::NotFound,
        ] {
            feed.update(Err(ApiError::new(error, "Offline")));
            assert_eq!(feed.stale_since(), at);
            assert!(
                feed.value
                    .as_ref()
                    .unwrap()
                    .rooms
                    .contains_key(&Some(group))
            );
        }
        feed.update(Err(ApiError::new(loss, "Access ended")));
        assert!(feed.value.is_none() && feed.last_success.is_none());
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
        &["Select a network to see who is waiting."],
    )
    .await;
    open(&client, "/queues?network=invalid", &["Unknown network ID"]).await;
    let network = change(
        &client,
        "network.create",
        json!({"name":"pier", "budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let path = format!("/queues?network={network}");
    let other = NetworkId::generate();
    assert_eq!(
        path.parse::<Route>().unwrap().with_network(Some(other)),
        Route::queues(Some(other))
    );
    open(&client, &path, &["Nobody is waiting.", "servers-more"]).await;
    server.abort();
}

#[tokio::test]
async fn editing_an_empty_games_countdown_previews_the_new_rule_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server, _, _) = serve_raw(&store, Limits::default()).await;
    let budget = json!({"cpu_millis":1000,"memory_mib":1024});
    let network = change(
        &client,
        "network.create",
        json!({"name":"pier","budget":budget}),
    )
    .await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    change(
        &client,
        "environment.create",
        json!({"network_id":network,"name":"preview"}),
    )
    .await;
    let template = change(
        &client,
        "template.create",
        json!({"network_id":network,"name":"rounds"}),
    )
    .await;
    change(
        &client,
        "template.publish",
        json!({
            "network_id":network,"template_id":template["id"],
            "manifest":{"runtime_digest":store.blobs().put(b"runtime").unwrap(),
                "configuration":store.blobs().put(b"config").unwrap(),
                "protocol":779,"distro":"arena","capacity":{"players":16,"matches":1},
                "resources":{"steady":budget,"startup":budget}}
        }),
    )
    .await;
    let game = change(
        &client,
        "group.create",
        json!({
            "network_id":network,"name":"harbor","environment":"preview","kind":"arena",
            "template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":0}}
        }),
    )
    .await;
    change(&client, "queue.settings.set", json!({
        "network_id":network,"expected_revision":0,"policy":{"rooms":[{
            "group":game["id"],"host":"harbor.example","minimum":1,"capacity":8,
            "shorten_at":8,"countdown_seconds":2,"short_seconds":0,
            "matchmaking":{"revision":1,"teams":1,"team_size":8,"prepare_seconds":10,"round_seconds":120}
        }]}
    })).await;

    let path = Route::queues(Some(network)).to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the empty list", |html| {
        html.contains("Nobody is waiting.")
    })
    .await;
    interact(&mut dom, "servers-more-trigger", None);
    interact(&mut dom, "servers-more-menu-item-0", None);
    // A room without a game has no other place for its numbers.
    settle(&mut dom, "the form", |html| {
        html.contains("A round starts with 1 player after 2 seconds, or at once with 8.")
    })
    .await;
    interact(&mut dom, "queue-minimum", Some("9"));
    assert!(dioxus::ssr::render(&dom).contains("Choose at least as many places"));
    interact(&mut dom, "queue-minimum", Some("2"));
    interact(&mut dom, "queue-places", Some("16"));
    interact(&mut dom, "queue-countdown", Some("30"));
    let html = settle(&mut dom, "the enabled review button", |html| {
        html.split('<')
            .filter_map(|s| s.split_once('>'))
            .any(|(tag, _)| tag.contains("id=\"queue-review\"") && !tag.contains("disabled"))
    })
    .await;
    assert!(html.contains("A round starts with 2 players after 30 seconds, or at once with 16."));
    interact(&mut dom, "queue-review", None);
    settle(&mut dom, "the reviewed settings", |html| {
        html.contains("Save settings for harbor") && html.contains("Players joining harbor.example")
    })
    .await;
    let live = read::<Settings>(
        &client,
        "queue.settings.get",
        &json!({"network_id":network}),
    )
    .await
    .unwrap();
    assert_eq!(live.policy.rooms[0].minimum, 1);
    server.abort();
}
