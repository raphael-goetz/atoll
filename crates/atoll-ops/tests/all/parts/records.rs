//! What a part has saved outlives its updates and its removal.

use atoll_control::settlement::{clock, failures, ledger::Ledger, records::State};
use atoll_types::{Timestamp, players::PlayerRef};

use super::*;

const COUNT: &str = "test.count";

// One record per name, without an entry or a player.
fn tally() -> Files {
    let header = r#"
format = 1
id = "test.tally"
version = "1.0.0"
host = "^1"
provide = [{id="test.count",kind="state",file="count.json",key=[{name="name",kind="text"}],retention_days=30}]
"#;
    BTreeMap::from([
        ("part.toml".into(), header.as_bytes().to_vec()),
        ("count.json".into(), schema(1)),
    ])
}

fn schema(version: u32) -> Vec<u8> {
    let schema = json!({"version":version,"json_schema":{"type":"object"}});
    serde_json::to_vec(&schema).unwrap()
}

/// Save or delete one record as the host does after a delivery.
fn save(n: &Network, name: &str, value: Option<Value>) {
    let set = active(&n.store, n.network).unwrap();
    let (part, item) = set.contribution(COUNT).unwrap();
    let definition = &part.documents.definitions[COUNT];
    let state = State::new(n.network, &part.manifest.id, item, definition).unwrap();
    n.store
        .write(|tx| {
            let row = state.get(tx, &json!({"name":name}))?;
            state.change(tx, &row, value, None, Timestamp::now())
        })
        .unwrap();
}

#[tokio::test]
async fn the_plan_names_what_an_earlier_part_with_this_id_left() {
    const ID: &str = "test.tally";
    let n = Network::new();
    let left = async || {
        let plan = n.plan("part.install", &n.upload(&tally())).await;
        plan.impact.changes["affected"].clone()
    };
    assert_eq!(left().await, json!([]));
    n.change("part.install", n.upload(&tally())).await.unwrap();
    save(&n, "visits", Some(json!({"count":1})));
    save(&n, "votes", Some(json!({"count":2})));
    let player = PlayerRef::generate().to_string();
    let reward = serde_json::from_value(json!({
        "grants":[{"kind":"currency","currency":"test:coins","amount":3}]
    }))
    .unwrap();
    n.store
        .write(|tx| {
            clock::set(tx, n.network, ID, "close", Some(1), "")?;
            failures::record(tx, n.network, ID, 1, Some(1))?;
            Ledger::new(n.network, ID, 3, 1).pay(tx, "visit", "prize", &player, &reward)
        })
        .unwrap();
    n.change("part.remove", json!({"id":ID,"data":"keep"}))
        .await
        .unwrap();
    let line = left().await[0].to_string();
    assert!(
        line.contains("2 records, 1 alarm, 1 failed event, 1 payment"),
        "{line}"
    );
    n.change("part.install", n.upload(&tally())).await.unwrap();
}

#[tokio::test]
async fn a_new_record_version_waits_until_the_last_old_record_is_gone() {
    let n = Network::new();
    let mut files = tally();
    n.change("part.install", n.upload(&files)).await.unwrap();
    version(&mut files, "2.0.0");
    files.insert("count.json".into(), schema(2));
    let input = json!({"id":"test.tally","upload":n.upload(&files)["upload"]});
    let op = "part.update";
    let early = n.plan(op, &input).await;
    assert!(early.impact.warnings.is_empty(), "{:?}", early.impact);

    // The first click after the review already counts. It outdates the plan,
    // and the next one gives the reason.
    save(&n, "visits", Some(json!({"count":1})));
    let (ctx, call) = n.approve(&early, input.clone());
    let error = n.registry.dispatch(&ctx, op, call).await.unwrap_err();
    assert!(error.message.contains("Create a new plan"), "{error:?}");
    let refused = |message: &str| {
        assert!(message.contains("test.count in version 1"), "{message}");
        assert!(message.contains("not available yet"), "{message}");
    };
    refused(&n.plan(op, &input).await.impact.warnings[0]);

    // A removal keeps the records, so a new installation has to wait too.
    let remove = json!({"id":"test.tally","data":"keep"});
    n.change("part.remove", remove).await.unwrap();
    let again = n.upload(&files);
    refused(&n.plan("part.install", &again).await.impact.warnings[0]);
    n.change("part.install", n.upload(&tally())).await.unwrap();
    save(&n, "visits", None);
    let input = json!({"id":"test.tally","upload":n.upload(&files)["upload"]});
    n.change(op, input).await.unwrap();
    save(&n, "visits", Some(json!({"count":2})));
}
