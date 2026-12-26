//! A live rollout uses the normal review, assignment, heartbeat and retention
//! paths, including when a second publication wins while one is in flight.

use super::*;
use atoll_kraken::builtin::{BindingCatalog, MESSAGE};

fn publish(host: &Host, f: &Fixture, name: &str) -> ReleaseId {
    let cms = Kraken::new(host.store.clone(), f.network);
    cms.register_builtins(&BindingCatalog::default()).unwrap();
    let row = cms
        .create(
            format!("hub:{name}").parse().unwrap(),
            MESSAGE,
            1,
            json!({
                "locales": {"network_default":"en","required":[]},
                "placeholders":{}, "text":{"translations":{},"packaged":name}
            }),
        )
        .unwrap();
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", name, author).unwrap();
    let draft = cms
        .save_draft(
            draft.id,
            draft.edit_version,
            &[DraftEdit::Pin(row.reference())],
        )
        .unwrap();
    let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
    cms.publish(draft.id, candidate.digest, author)
        .unwrap()
        .release
}

fn heartbeat(f: &Fixture, snapshot: &Value, active: ReleaseId) -> Value {
    let mut heartbeat = f.node.ready_heartbeat(snapshot);
    let runtime = &mut heartbeat["instances"][0]["runtime"];
    runtime["capabilities"]
        .as_array_mut()
        .unwrap()
        .push(json!(atoll_control::RELOAD_CAPABILITY));
    runtime["metrics"]["tick_ns"] = json!(100_000);
    runtime["release"] = json!(active);
    heartbeat
}

async fn ready(host: &Host) -> (Fixture, ReleaseId) {
    let f = Fixture::create(host).await;
    f.ready_replica(host).await;
    let initial =
        serde_json::from_value(f.template["manifest"]["content_release"].clone()).unwrap();
    let snapshot = f.node.poll(host).await;
    f.node
        .client(host)
        .change(control::NODE_HEARTBEAT, heartbeat(&f, &snapshot, initial))
        .await;
    host.operator()
        .change(FOLLOW, follow(&f, Some("dev")))
        .await;
    (f, initial)
}

async fn assert_pin(host: &Host, f: &Fixture, release: ReleaseId) {
    let rows = host.operator().read("instance.list", f.group.clone()).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    let row = &rows[0];
    assert_eq!(row["intent"], "run");
    assert_eq!(row["content_release"], json!(release));
    assert_eq!(row["runtime"]["release"], json!(release));
    assert_eq!(row["generation"], 1);
}

async fn consumers(host: &Host, f: &Fixture, environment: &str) -> Vec<Value> {
    let mut reviewer = Principal::new("editor", ["content.read", "cms.review"]).authenticated(
        PrincipalKind::Staff,
        TokenId::generate(),
        TestAuthority,
    );
    reviewer.scope = format!("network:{}", f.network);
    let page = host
        .client(reviewer)
        .read("kraken.consumer.list", json!({"environment": environment}))
        .await;
    page["items"].as_array().unwrap().clone()
}

#[tokio::test]
async fn the_node_gets_the_candidate_but_routing_keeps_the_acknowledged_pin() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, initial) = ready(&host).await;
    let original = f.node.poll(&host).await;
    let first = publish(&host, &f, "first");
    pass(&host).await;
    let rollout = group(&host, &f).await;
    assert_eq!(rollout["rollout"]["strategy"], "live");
    let assigned = f.node.poll(&host).await;
    let a = &assigned["assignments"][0];
    assert_eq!(a["id"], original["assignments"][0]["id"]);
    assert_eq!(a["generation"], original["assignments"][0]["generation"]);
    assert_eq!(a["manifest"]["content_release"], json!(first));
    let mut input = f.node.reference();
    input["instance_id"] = a["id"].clone();
    input["generation"] = a["generation"].clone();
    let node = f.node.client(&host);
    let bundle = node.read(atoll_ops::follow::NODE_CONTENT, input).await;
    assert_eq!(bundle["release"], json!(first));
    assert_pin(&host, &f, initial).await;
    let waiting = consumers(&host, &f, "dev").await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0]["consumer"], a["id"]);
    assert_eq!(waiting[0]["desired"], 2);
    assert_eq!(waiting[0]["active"], 1);
    assert_eq!(waiting[0]["server"]["live"], true);
    assert!(consumers(&host, &f, "staging").await.is_empty());
    for (snapshot, release) in [(&original, first), (&assigned, ReleaseId::generate())] {
        let wrong = heartbeat(&f, snapshot, release);
        let error = node
            .preview(control::NODE_HEARTBEAT, wrong)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
    let old = heartbeat(&f, &assigned, initial);
    node.change(control::NODE_HEARTBEAT, old.clone()).await;
    let second = publish(&host, &f, "second");
    pass(&host).await;
    assert_pin(&host, &f, initial).await;
    let advance = async || {
        host.operator()
            .change("group.rollout.advance", f.group.clone())
            .await
    };
    assert_eq!(advance().await["rollout"]["status"], "running");
    node.change(control::NODE_HEARTBEAT, heartbeat(&f, &assigned, first))
        .await;
    assert_pin(&host, &f, first).await;
    assert!(node.preview(control::NODE_HEARTBEAT, old).await.is_err());
    assert_eq!(advance().await["rollout"]["status"], "completed");
    pass(&host).await;
    let next = f.node.poll(&host).await;
    assert_eq!(
        next["assignments"][0]["manifest"]["content_release"],
        json!(second)
    );
    node.change(control::NODE_HEARTBEAT, heartbeat(&f, &next, second))
        .await;
    assert_pin(&host, &f, second).await;
    assert_eq!(advance().await["content"]["follow"], "dev");
    let active = consumers(&host, &f, "dev").await;
    assert_eq!(active[0]["active_release"], json!(second));
    for phase in ["desired", "downloaded", "staged", "active"] {
        assert_eq!(active[0][phase], 3);
    }
    let retained = host
        .store
        .read(|tx| Ok(atoll_control::used_releases(tx, f.network)?))
        .unwrap();
    assert!(retained.contains_key(&first) && retained.contains_key(&second));
}

#[tokio::test]
async fn rejection_reverses_the_instruction_without_draining_and_keeps_the_reason() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, initial) = ready(&host).await;
    let candidate = publish(&host, &f, "broken");
    pass(&host).await;
    let snapshot = f.node.poll(&host).await;
    let mut refused = heartbeat(&f, &snapshot, initial);
    refused["instances"][0]["runtime"]["reload_failure"] = json!({
        "release": candidate, "message": "Menu validation failed."
    });
    let node = f.node.client(&host);
    node.change(control::NODE_HEARTBEAT, refused).await;
    assert_pin(&host, &f, initial).await;
    let pending = group(&host, &f).await;
    assert_eq!(pending["rollout"]["status"], "rolling_back");
    assert_eq!(pending["rollout"]["failure"]["gate"], "reload");
    let reverting = f.node.poll(&host).await;
    assert_eq!(
        reverting["assignments"][0]["manifest"]["content_release"],
        json!(initial)
    );
    node.change(control::NODE_HEARTBEAT, heartbeat(&f, &reverting, initial))
        .await;
    let result = host
        .operator()
        .change("group.rollout.advance", f.group.clone())
        .await;
    assert_eq!(result["rollout"]["status"], "rolled_back");
    assert_eq!(result["rollout"]["reason"], "Menu validation failed.");
    let delivery = consumers(&host, &f, "dev").await;
    assert_eq!(delivery[0]["active_release"], json!(initial));
    assert_eq!(delivery[0]["rejected"], 2);
    assert_eq!(delivery[0]["reason"], "Menu validation failed.");
    assert_eq!(problems(&host).await.len(), 1);
    let blocked = group(&host, &f).await;
    assert!(
        blocked["content"]["blocked"]["message"]
            .as_str()
            .unwrap()
            .contains("Menu validation failed.")
    );
    assert_pin(&host, &f, initial).await;
}

#[tokio::test]
async fn an_unrecognized_change_uses_replacement_even_on_a_capable_server() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, _) = ready(&host).await;
    next_release(&host.store, f.network);
    pass(&host).await;
    let group = group(&host, &f).await;
    assert_eq!(group["rollout"]["strategy"], "surge");
    let servers = consumers(&host, &f, "dev").await;
    assert!(!servers.is_empty());
    for server in servers {
        assert_eq!(
            server["server"]["replacement_reason"],
            group["rollout"]["reason"]
        );
    }
    let status = host
        .store
        .read(|tx| {
            let scope = atoll_control::Boundary::Node(f.network, f.node.credential);
            Ok(atoll_control::live_instances(tx, scope, f.network, f.node.id)?.0)
        })
        .unwrap();
    assert_eq!(
        json!(status[0].reload.as_ref().unwrap().reason),
        group["rollout"]["reason"]
    );
    assert!(
        group["rollout"]["reason"]
            .as_str()
            .unwrap()
            .contains("hub:rules")
    );
}
