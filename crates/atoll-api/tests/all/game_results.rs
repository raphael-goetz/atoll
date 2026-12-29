//! `node.results` over HTTP: a record submitted twice is stored once, a node
//! that does not own the instance is refused, and `game.results.best` reads
//! each player's best value of a statistic.
#![cfg(test)]

use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use atoll_api::Api;
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_store::{Storage, Store};
use atoll_types::{ErrorCode, NetworkId, OperationId, Scope, Timestamp};
use serde_json::{Value, json};

async fn apply(client: &Client, name: &str, input: &Value) -> Result<Value, atoll_types::ApiError> {
    let plan = client.plan(name, input).await?;
    Ok(client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, input, plan.plan_id, None)
        .await?
        .output)
}

const PLAYER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

/// Round `round` of match 1 as the arena of `assignment` seals it.
fn record(assignment: &Value, digest: &str, round: u32, ticks: i64) -> Value {
    json!({
        "key": key(assignment, digest, round),
        "match_id": 1, "game": "parkour", "version": "1",
        "digest": digest, "round": round, "outcome": "finished",
        "winner": null, "summary": "course run",
        "placements": [{"player": PLAYER, "rank": 1, "score": 0}],
        "stats": [
            {"player": PLAYER, "stat": "best_ticks", "delta": ticks},
            {"player": PLAYER, "stat": "falls", "delta": 2},
        ],
    })
}

fn key(assignment: &Value, digest: &str, round: u32) -> String {
    format!(
        "{}/{}/parkour/{digest}/1/{round}",
        assignment["id"].as_str().unwrap(),
        assignment["generation"]
    )
}

struct Node {
    id: Value,
    client: Client,
}

async fn node(owner: &Client, origin: &str, network: NetworkId, name: &str) -> Node {
    let identity = apply(
        owner,
        "token.create",
        &json!({
            "kind":"node", "scope":Scope::Network(network), "label":name,
            "capabilities":["node.assignments", "node.report"],
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(600))
        }),
    )
    .await
    .unwrap();
    let port = if name == "first" { 31000 } else { 31100 };
    let node = apply(
        owner,
        "node.register",
        &json!({
            "network_id":network, "environment":"dev", "name":name,
            "capacity":{"cpu_millis":1000, "memory_mib":1024},
            "ports":[{"first":port, "last":port}], "credential_id":identity["id"]
        }),
    )
    .await
    .unwrap();
    Node {
        id: node["id"].clone(),
        client: Client::new(origin)
            .unwrap()
            .with_scope(Scope::Network(network))
            .bearer(identity["token"].as_str().unwrap()),
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn results_are_stored_once_refused_for_foreign_nodes_and_ranked_by_best() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let credential = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &credential).unwrap();
    let session = auth.login("owner", &credential, "fixture").unwrap();
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let router = Api::new(atoll_auth::registry().unwrap(), store.clone())
        .with_origin(origin.clone())
        .router();
    let service = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let owner = Client::new(&origin).unwrap().cookie(session.token);
    let budget = json!({"cpu_millis":1000, "memory_mib":1024});
    let network = apply(
        &owner,
        "network.create",
        &json!({"name":"games", "budget":budget}),
    )
    .await
    .unwrap();
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    apply(
        &owner,
        "environment.create",
        &json!({"network_id":network, "name":"dev"}),
    )
    .await
    .unwrap();
    let first = node(&owner, &origin, network, "first").await;
    let runtime = store.blobs().put(b"runtime").unwrap();
    let game = store.blobs().put(b"game").unwrap().to_string();
    let named = store
        .blobs()
        .put(br#"{"game":"parkour","version":"1"}"#)
        .unwrap();
    let config = store
        .blobs()
        .put(b"[server]\ndistro = \"arena\"\n")
        .unwrap();
    let template = apply(
        &owner,
        "template.create",
        &json!({"network_id":network, "name":"parkour"}),
    )
    .await
    .unwrap();
    apply(
        &owner,
        "template.publish",
        &json!({
            "network_id":network, "template_id":template["id"],
            "manifest":{"runtime_digest":runtime, "configuration":config, "protocol":779,
                "distro":"arena", "game":game, "game_manifest":named, "capacity":{"players":8,"matches":1},
                "resources":{"steady":budget, "startup":budget}}
        }),
    )
    .await
    .unwrap();
    let group = apply(
        &owner,
        "group.create",
        &json!({
            "network_id":network, "name":"parkour", "environment":"dev", "kind":"arena",
            "template_id":template["id"], "revision":1, "policy":{"fixed":{"replicas":1}}
        }),
    )
    .await
    .unwrap();
    // Register the second node only after placement, so the instance is on the first.
    let instances: Vec<Value> = owner
        .read(
            "instance.list",
            &json!({"network_id":network, "group_id":group["id"]}),
        )
        .await
        .unwrap()
        .output;
    assert_eq!(instances.len(), 1);
    let assignment = &instances[0];
    assert_eq!(assignment["node_id"], first.id);
    for phase in ["preparing", "starting", "ready"] {
        // Only staff can confirm a plan. A node applies its own.
        let input = json!({
            "network_id":network, "node_id":first.id, "instance_id":assignment["id"],
            "generation":assignment["generation"], "phase":phase, "reason":"node_acknowledged"
        });
        let plan = first.client.plan("node.report", &input).await.unwrap();
        first
            .client
            .apply::<Value>("node.report", &input, plan.plan_id, None)
            .await
            .unwrap();
    }
    for command in [format!("game place 1 {PLAYER}"), "game start 1".into()] {
        apply(
            &owner,
            "instance.console.send",
            &json!({
                "network_id":network, "group_id":group["id"], "instance_id":assignment["id"],
                "generation":assignment["generation"], "command":command
            }),
        )
        .await
        .unwrap();
    }
    let second = node(&owner, &origin, network, "second").await;
    let record = |round, ticks| record(assignment, &game, round, ticks);

    let submit = |node: &Node, records: Vec<Value>| {
        let input = json!({
            "network_id":network, "node_id":node.id, "instance_id":assignment["id"],
            "generation":assignment["generation"], "records":records
        });
        let client = node.client.clone();
        async move {
            let plan = client.plan("node.results", &input).await?;
            client
                .apply::<Value>("node.results", &input, plan.plan_id, None)
                .await
                .map(|receipt| receipt.output)
        }
    };
    // Results name players, so even an owner reads them only in the network's
    // own scope.
    let reader = owner.clone().with_scope(Scope::Network(network));
    let input = json!({"network_id":network, "game":"parkour"});
    let refused = owner
        .read::<Vec<Value>>("game.results.list", &input)
        .await
        .map(|response| response.output)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden, "{refused:?}");

    let receipt = submit(&first, vec![record(1, 90)]).await.unwrap();
    assert_eq!(receipt, json!({"stored":1, "duplicates":0}));
    // A changed total invalidates the batch. An exact replay is safe.
    assert!(
        submit(&first, vec![record(1, 10), record(2, 70)])
            .await
            .is_err()
    );
    let receipt = submit(&first, vec![record(1, 90), record(2, 70)])
        .await
        .unwrap();
    assert_eq!(receipt, json!({"stored":1, "duplicates":1}));
    let listed: Vec<Value> = reader
        .read(
            "game.results.list",
            &json!({"network_id":network, "game":"parkour"}),
        )
        .await
        .unwrap()
        .output;
    assert_eq!(listed.len(), 2);
    let kept = listed
        .iter()
        .find(|row| row["record"]["key"] == key(assignment, &game, 1))
        .unwrap();
    assert_eq!(kept["record"]["stats"][0]["delta"], 90);

    // Neither another node's assignment nor an arena absent from a restore
    // can ever be reported by this node. Both go to its refused directory.
    let refused = submit(&second, vec![record(3, 5)]).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
    let absent = atoll_types::InstanceId::generate();
    let mut round = record(3, 5);
    round["key"] = json!(key(&json!({"id":absent, "generation":1}), &game, 3));
    let restored = json!({
        "network_id":network, "node_id":first.id, "instance_id":absent,
        "generation":1, "records":[round]
    });
    let missing = first
        .client
        .plan("node.results", &restored)
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::InvalidInput);
    assert_eq!(missing.details["path"], "instance_id");
    // Nor may it claim to be the owner.
    let input = json!({
        "network_id":network, "node_id":first.id, "instance_id":assignment["id"],
        "generation":assignment["generation"], "records":[record(4, 5)]
    });
    let impersonation = second
        .client
        .plan("node.results", &input)
        .await
        .unwrap_err();
    assert_eq!(impersonation.code, ErrorCode::Forbidden);
    let listed: Vec<Value> = reader
        .read(
            "game.results.list",
            &json!({"network_id":network, "game":"parkour"}),
        )
        .await
        .unwrap()
        .output;
    assert_eq!(listed.len(), 2);

    // Best values per player: the lowest round total of the statistic.
    let best: Vec<Value> = reader
        .read(
            "game.results.best",
            &json!({"network_id":network, "game":"parkour", "stat":"best_ticks"}),
        )
        .await
        .unwrap()
        .output;
    assert_eq!(best.len(), 1, "{best:?}");
    assert_eq!(best[0]["player"], PLAYER);
    assert_eq!(best[0]["value"], 70);
    assert_eq!(best[0]["key"], key(assignment, &game, 2));
    let most: Vec<Value> = reader
        .read(
            "game.results.best",
            &json!({"network_id":network, "game":"parkour", "stat":"best_ticks", "order":"highest"}),
        )
        .await
        .unwrap()
        .output;
    assert_eq!(most[0]["value"], 90);
    service.abort();
}
