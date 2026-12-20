#![cfg(test)]

mod designer;

use atoll_api::Limits;
use atoll_client::Client;
use atoll_kraken::{
    Kraken as Domain,
    distribution::{Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase},
};
use atoll_store::Store;
use atoll_types::{ApiError, ErrorCode, Scope};
use serde_json::{Value, json};

use super::{Route, View, api::collect};
use crate::route_tests::{change, open, serve_raw};

#[test]
fn routes_round_trip_without_carrying_a_draft_across_networks() {
    let n = atoll_types::NetworkId::generate();
    for view in [
        View::Explorer,
        View::Designer {
            schema: "game.quest".into(),
            version: 3,
        },
        View::Entry {
            schema: "card".into(),
            version: 1,
            id: "entry".into(),
            draft: "draft".into(),
        },
        View::Review {
            draft: "draft".into(),
        },
        View::Release {
            draft: "draft".into(),
        },
    ] {
        let route = view.route(Some(n), "production");
        assert_eq!(route.to_string().parse::<Route>().unwrap(), route);
        assert_eq!(route.with_network(None), Route::kraken(None));
    }
}

async fn read(client: &Client, name: &str, input: Value) -> Value {
    client
        .read::<Value>(&format!("kraken.{name}"), &input)
        .await
        .unwrap()
        .output
}

// Use the same signed cookie, CSRF handshake, registry and generated routes
// as Studio. No direct writes to the CMS or exempt test principal.
#[tokio::test]
async fn author_review_publish_and_promote_a_pinned_message() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let limits = Limits {
        requests_per_minute: 2000,
        ..Limits::default()
    };
    let (base, server, _, _) = serve_raw(&store, limits).await;
    let network = change(
        &base,
        "network.create",
        json!({
            "name":"atoll-test","budget":{"cpu_millis":1000,"memory_mib":1024}
        }),
    )
    .await;
    let n = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    let route = |view: View, env: &str| view.route(Some(n), env).to_string();
    let explorer = route(View::Explorer, "dev");
    open(&base, "/operations/kraken", &["Choose a network"]).await;
    open(&base, &explorer, &["Content explorer", "No schemas yet"]).await;
    open(
        &base,
        &route(
            View::Designer {
                schema: String::new(),
                version: 0,
            },
            "dev",
        ),
        &[
            "Schema ID",
            "Check compatibility",
            "Add field",
            "Schema definition",
            "Copy",
            "class=\"ui-fieldset\"",
            "id=\"kr-definition-tab-inspect\"",
        ],
    )
    .await;

    let installed = change(&staff, "kraken.schema.install_builtins", json!({})).await;
    assert_eq!(installed["added"].as_array().unwrap().len(), 5);
    let schemas = collect(&staff, "kraken.schema.list", json!({"limit":1}))
        .await
        .unwrap();
    assert_eq!(schemas.len(), 5);
    open(
        &base,
        &explorer,
        &[
            "atoll.message",
            "Create entry",
            "role=\"tree\"",
            "aria-label=\"Content workflow\"",
            "aria-label=\"Explorer actions\"",
            "class=\"ui-game-face\"",
            "aria-label=\"Entries rows\"",
        ],
    )
    .await;
    let entry = |id: String, draft: String| View::Entry {
        schema: "atoll.message".into(),
        version: 1,
        id,
        draft,
    };
    open(
        &base,
        &route(entry(String::new(), String::new()), "dev"),
        &[
            "New entry",
            "Entry key",
            "Entry key · Use a lowercase namespace",
            "Save draft",
            "Release details",
            "aria-label=\"Entry fields\"",
            "aria-label=\"Release checks and actions\"",
        ],
    )
    .await;

    let created = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Arrival"}),
    )
    .await;
    let draft = created["draft_id"].as_str().unwrap().to_owned();
    let add = json!({"draft_id":draft,"expected":0,"key":"hub:arrival","schema":"atoll.message","version":1,
        "payload":{"locales":{"network_default":"en","required":["en","de"]},"placeholders":{},
            "text":{"translations":{"en":"Welcome aboard","de":"Willkommen"},"packaged":"Welcome"}}});
    let staged = change(&staff, "kraken.draft.add", add.clone()).await;
    assert_eq!(staged["edit_version"], 1);
    let id = staged["entry_id"].as_str().unwrap().to_owned();
    assert_eq!(
        staff.plan("kraken.draft.add", &add).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    open(
        &base,
        &route(entry(id.clone(), draft.clone()), "dev"),
        &["hub:arrival", "Welcome aboard", "Compare and review"],
    )
    .await;
    open(
        &base,
        &explorer,
        &[
            "Arrival",
            "hub:arrival",
            "Draft",
            "scope=\"row\"",
            "name=\"kr-entries-selection\"",
            "hub:arrival · Arrival",
        ],
    )
    .await;
    let queue = |draft: &str| View::Review {
        draft: draft.to_owned(),
    };
    open(
        &base,
        &route(queue(&draft), "staging"),
        &["different environment"],
    )
    .await;
    open(
        &base,
        &route(queue(&draft), "dev"),
        &[
            "Checks passed",
            "Welcome aboard",
            "Willkommen",
            "Request review",
            "Discussion",
        ],
    )
    .await;
    let requested = change(
        &staff,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":1}),
    )
    .await;
    let candidate = json!({"draft_id":draft,"candidate":requested["candidate"]});
    let mut comment = candidate.clone();
    comment["text"] = json!("Both locales checked.");
    change(&staff, "kraken.review.comment", comment.clone()).await;
    change(&staff, "kraken.review.request_changes", comment).await;
    open(
        &base,
        &route(queue(&draft), "dev"),
        &["Both locales checked.", "Changes requested", "Approve"],
    )
    .await;
    let approved = change(&staff, "kraken.review.approve", candidate.clone()).await;
    assert_eq!(approved["status"], "approved");
    let board = route(
        View::Release {
            draft: draft.clone(),
        },
        "dev",
    );
    open(
        &base,
        &board,
        &[
            "Review release",
            "Approved drafts",
            "Consumer delivery",
            "aria-label=\"Publication\"",
            "aria-current=\"step\"",
        ],
    )
    .await;
    let published = change(&staff, "kraken.release.publish", candidate).await;
    assert_eq!(published["generation"], 1);
    let definitions = collect(
        &staff,
        "kraken.schema.check",
        json!({"schema":{
            "id":"atoll.message","version":2,
            "json_schema":{"type":"object","required":["missing"]}
        }}),
    )
    .await
    .unwrap();
    assert_eq!(definitions[0]["issue"]["details"]["path"], "/missing");
    let revision = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Translation correction"}),
    )
    .await;
    let correction = revision["draft_id"].as_str().unwrap();
    let patch = json!({"draft_id":correction,"expected":0,"id":id,
        "edits":[{"path":"/text/translations/de","value":"Willkommen an Bord"}]});
    change(&staff, "kraken.draft.patch", patch.clone()).await;
    assert_eq!(
        staff
            .plan("kraken.draft.patch", &patch)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    open(
        &base,
        &route(queue(correction), "dev"),
        &[
            "/payload/text/translations/de",
            "Before",
            "After",
            "Willkommen an Bord",
            "class=\"ui-diff\"",
        ],
    )
    .await;

    // Exercise the real distribution hub and keep the last acknowledged phase.
    let hub = Hub::new(Domain::new(store.clone(), n), "dev", 4).unwrap();
    let grant = Grant::new("edge-test", ConsumerKind::Proxy, "dev").allow_schema("atoll.message");
    let mut subscription = hub.subscribe(grant.clone(), grant.hello()).await.unwrap();
    for phase in [
        Phase::Downloaded,
        Phase::Staged,
        Phase::Rejected(ApiError::new(ErrorCode::Conflict, "Unsupported binding")),
    ] {
        subscription
            .receive(ClientMessage::Ack(Acknowledgement::new(
                "edge-test",
                1,
                phase,
            )))
            .await
            .unwrap();
    }
    let consumers = collect(&staff, "kraken.consumer.list", json!({"environment":"dev"}))
        .await
        .unwrap();
    assert_eq!(consumers[0]["staged"], 1);
    assert_eq!(consumers[0]["active"], Value::Null);
    open(
        &base,
        &route(
            View::Release {
                draft: String::new(),
            },
            "dev",
        ),
        &[
            "Promote or restore",
            "Review promotion",
            "Unsupported binding",
            "edge-test",
            "aria-label=\"Promotion\"",
            "aria-label=\"Consumers at desired generation\"",
        ],
    )
    .await;
    let release = &published["release_id"];
    let transfer = change(
        &staff,
        "kraken.release.promote",
        json!({"environment":"staging","release_id":release}),
    )
    .await;
    let dest = transfer["draft_id"].as_str().unwrap();
    open(
        &base,
        &route(queue(dest), "staging"),
        &["Locked source", "Checks passed", "Welcome aboard"],
    )
    .await;
    let approved = change(
        &staff,
        "kraken.review.approve",
        json!({"draft_id":dest,"candidate":transfer["candidate"]}),
    )
    .await;
    let result = change(
        &staff,
        "kraken.release.publish",
        json!({"draft_id":dest,"candidate":approved["candidate"]}),
    )
    .await;
    assert_eq!(result["digest"], published["digest"]);
    assert_ne!(result["release_id"], *release);
    let compared = collect(
        &staff,
        "kraken.release.diff",
        json!({"from":release,"to":{"release":result["release_id"]}}),
    )
    .await
    .unwrap();
    assert!(compared.is_empty());
    open(
        &base,
        &route(queue(""), "dev"),
        &["Compare releases", "No changes between these snapshots."],
    )
    .await;
    assert_eq!(
        read(
            &staff,
            "environment.get",
            json!({"environment":"production"})
        )
        .await["generation"],
        0
    );
    open(
        &base,
        &route(View::Explorer, "staging"),
        &["hub:arrival", "Published"],
    )
    .await;
    server.abort();
}
