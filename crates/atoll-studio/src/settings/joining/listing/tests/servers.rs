//! What a publication does to the servers that run, asked from a real host
//! whose stand-in node reports a lobby.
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
    let notice = async |client: atoll_client::Client| {
        let catalog = client.discover().await.unwrap();
        let can = |name: &str| catalog.iter().any(|op| op.name == name);
        let now = publish::published(&client).await.unwrap();
        let around = around::load(&client, network, &now, can).await.unwrap();
        assert_eq!((around.seats, around.online), (20, Some(0)));
        around.notice()
    };
    machine.serve(&assignment, "items.first").await;
    let lines = notice(bench.client()).await;
    assert!(lines.len() == 1 && lines[0].contains("hub"), "{lines:?}");
    machine.serve(&assignment, "content.reload").await;
    assert!(notice(bench.client()).await.is_empty());

    // A developer may not read maps, so the page claims nothing.
    let developer = bench.role("developer").await;
    let lines = notice(developer.with_scope(atoll_types::Scope::Network(network))).await;
    assert!(
        lines.len() == 1 && lines[0].starts_with("Servers may start again"),
        "{lines:?}"
    );
}
