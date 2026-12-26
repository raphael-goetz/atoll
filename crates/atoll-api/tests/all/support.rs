//! Live support over real REST, MCP and WebSocket boundaries: staff hear
//! about changes, and no machine credential can answer a player.
#![cfg(test)]

use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use atoll_api::Api;
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_moderation::support::{self, Via};
use atoll_store::{Storage, Store};
use atoll_types::{
    ErrorCode, NetworkId, OperationId, Scope, TicketId, Timestamp, players::PlayerRef,
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, time::timeout};

const WAIT: Duration = Duration::from_secs(5);

async fn change(client: &Client, name: &str, input: Value) -> Value {
    let plan = client.plan(name, &input).await.unwrap();
    client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, &input, plan.plan_id, None)
        .await
        .unwrap()
        .output
}

fn ask(store: &Store, network: NetworkId, body: &str) -> TicketId {
    let (player, key) = (PlayerRef::generate(), OperationId::generate());
    let now = Timestamp::now();
    store
        .write(|tx| Ok(support::send(tx, network, player, key, body, Via::Game, now)?.ticket))
        .unwrap()
}

#[tokio::test]
async fn staff_hear_about_messages_and_no_token_answers_a_player() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "fixture").unwrap().token;
    let network = NetworkId::generate();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let url = format!("http://{address}");
    let router = Api::new(atoll_auth::registry().unwrap(), store.clone())
        .with_origin(url.clone())
        .with_mcp(address, false)
        .unwrap()
        .router();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let scope = Scope::Network(network);
    let owner = Client::new(&url).unwrap().cookie(&session);
    let staff = owner.clone().with_scope(scope.clone());

    // The event says that something changed, not whose conversation it was.
    let mut inbox = staff.events(atoll_ops::support::LIST, 0).await.unwrap();
    ask(&store, NetworkId::generate(), "Elsewhere");
    let quiet = timeout(Duration::from_millis(600), inbox.recv()).await;
    assert!(quiet.is_err());
    let id = ask(&store, network, "I lost my items");
    let event = timeout(WAIT, inbox.recv()).await.unwrap().unwrap();
    let event = serde_json::to_string(&event).unwrap();
    assert!(!event.contains(&id.to_string()) && !event.contains("items"));

    let claim = json!({"id": id, "expected_revision": 1});
    change(&staff, "support.claim", claim).await;
    let input = json!({"id": id, "key": OperationId::generate(), "body": "From a machine"});
    let note = json!({"id": id, "key": OperationId::generate(), "body": "Known problem"});
    change(&staff, "support.note.add", note.clone()).await;
    let grants = [
        "support.read",
        "support.respond",
        "support.assign",
        "support.notes",
    ];
    let token = async |kind: &str| {
        let request = json!({
            "kind": kind, "label": "test", "scope": scope, "capabilities": grants,
            "expires_at": Timestamp::now().checked_add(Duration::from_secs(300)).unwrap()
        });
        let issued = change(&owner, "token.create", request).await;
        issued["token"].as_str().unwrap().to_owned()
    };

    // REST and the CLI: a token of the owner of the conversation.
    let script = Client::new(&url)
        .unwrap()
        .bearer(token("api").await)
        .with_scope(scope.clone());
    let get = json!({"id": id, "limit": 10});
    let read = script.read::<Value>("support.get", &get).await.unwrap();
    let withheld = |read: &str| {
        assert!(read.contains("needs a staff session"), "{read}");
        assert!(!read.contains("I lost my items"), "{read}");
    };
    withheld(&read.output.to_string());
    assert_eq!(read.output["ticket"]["state"], "assigned");
    let refused = script.plan("support.note.add", &note).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    let notes = json!({"id": id});
    let refused = script.read::<Value>("support.note.list", &notes).await;
    assert_eq!(refused.err().unwrap().code, ErrorCode::Forbidden);
    let refused = script.plan("support.reply", &input).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    // A plan of the staff session does not help the token.
    let plan = staff.plan("support.reply", &input).await.unwrap();
    let borrowed = script
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("support.reply", &input, plan.plan_id, None)
        .await;
    assert!(borrowed.is_err());

    // MCP: reading is offered, writing to a player is not even listed.
    let agent = token("agent").await;
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap();
    let rpc = async |method: &str, params: Value| {
        http.post(format!("{url}/v1/mcp"))
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-11-25")
            .header("x-atoll-scope", json!(scope).to_string())
            .bearer_auth(&agent)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let listed = rpc("tools/list", json!({})).await;
    let tools: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(tools.contains(&"support_get"), "{tools:?}");
    for hidden in ["support_reply", "support_send", "support_note"] {
        let offered = tools.iter().any(|tool| tool.starts_with(hidden));
        assert!(!offered, "{tools:?}");
    }
    let call = json!({"name": "support_get", "arguments": get});
    let read = rpc("tools/call", call).await;
    assert!(read["result"]["isError"] != true, "{read}");
    withheld(&read.to_string());
    for (tool, arguments) in [
        ("support_reply_plan", &input),
        ("support_note_add_plan", &note),
        ("support_note_list", &notes),
    ] {
        let call = json!({"name": tool, "arguments": arguments});
        let answer = rpc("tools/call", call).await;
        assert!(
            answer.get("error").is_some() || answer["result"]["isError"] == true,
            "{tool}: {answer}"
        );
    }

    let thread = staff.read::<Value>("support.get", &get).await.unwrap();
    assert_eq!(thread.output["messages"].as_array().unwrap().len(), 1);
    assert_eq!(thread.output["messages"][0]["body"], "I lost my items");
    let kept = staff.read::<Value>("support.note.list", &notes).await;
    assert_eq!(kept.unwrap().output.as_array().unwrap().len(), 1);
    // The person whose conversation it is can still answer.
    change(&staff, "support.reply", input).await;
    let thread = staff.read::<Value>("support.get", &get).await.unwrap();
    assert_eq!(thread.output["messages"].as_array().unwrap().len(), 2);
    server.abort();
}
