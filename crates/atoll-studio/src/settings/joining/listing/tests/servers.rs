//! What a publication does to the servers that run, asked from a real host
//! whose stand-in node reports a lobby.
use atoll_auth::{Authenticator, players::Subject};
use atoll_types::{
    InstanceId,
    players::{Destination, Profile},
};
use serde_json::json;

use super::{
    super::{around, publish},
    Bench, rich,
};
use crate::{content::give::tests::Machine, route_tests::change};

#[tokio::test]
async fn a_lobby_that_updates_in_play_needs_no_warning() {
    let bench = Bench::room().await;
    let (machine, group) = Machine::new(&bench.owner, &bench.store, bench.network).await;
    let network = bench.network;
    bench
        .publish("hub:list", "atoll.server_list", &rich())
        .await;
    let input = json!({"network_id":network,"group_id":group,"follow":"dev"});
    change(&bench.owner, "group.content.set", input).await;
    assert_eq!(machine.follow().await, 0);
    machine.heartbeat(json!([])).await;
    let input = json!({"network_id":network,"group_id":group,"replicas":1});
    change(&bench.owner, "group.scale", input).await;
    let assignment = machine.start().await;

    // The names come from the catalog of the host, as on the page.
    let notice = async |client: atoll_client::Client, online: Option<u32>| {
        let catalog = client.discover().await.unwrap();
        let can = |name: &str| catalog.iter().any(|op| op.name == name);
        let now = publish::published(&client).await.unwrap();
        let around = around::load(&client, network, &now, can).await.unwrap();
        assert_eq!((around.seats, around.online), (20, online));
        around.notice()
    };
    machine.serve(&assignment, "items.first").await;
    let lines = notice(bench.client(), Some(0)).await;
    assert!(lines.len() == 1 && lines[0].contains("hub"), "{lines:?}");
    machine.serve(&assignment, "content.reload").await;
    assert!(notice(bench.client(), Some(0)).await.is_empty());

    // A developer may not read maps, so the page claims nothing. Home does
    // not tell a developer how many people play either.
    let developer = bench.role("developer").await;
    let developer = developer.with_scope(atoll_types::Scope::Network(network));
    let lines = notice(developer, None).await;
    assert!(
        lines.len() == 1 && lines[0].starts_with("Servers may start again"),
        "{lines:?}"
    );
}

#[tokio::test]
async fn the_preview_counts_somebody_who_waits_for_a_game() {
    let bench = Bench::room().await;
    let proxy = InstanceId::generate();
    Authenticator::new(bench.store.clone())
        .player_login(
            Subject {
                network: bench.network,
                player: "00000000-0000-4000-8000-000000000051".parse().unwrap(),
            },
            Profile {
                name: "Guest51".into(),
                skin: None,
            },
            Destination {
                proxy,
                backend: proxy,
                world: "atoll:holding".into(),
            },
        )
        .unwrap();
    let now = bench.now().await;
    for (known, online) in [
        (&["insights.activity"][..], Some(1)),
        (&["player.directory"], Some(1)),
        (&["instance.list", "group.list"], None),
    ] {
        let can = |name: &str| known.contains(&name);
        let around = around::load(&bench.client(), bench.network, &now, can).await;
        assert_eq!(around.unwrap().online, online, "{known:?}");
    }
}
