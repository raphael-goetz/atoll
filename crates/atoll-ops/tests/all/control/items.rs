//! A grant must target the exact registry acknowledged by the running generation.

use super::*;
use atoll_ops::{
    instances::{CONSOLE, CONSOLE_GRANT, NODE_ACCESS},
    item_delivery::{DeliveryCommand, RECEIPTS},
};
use atoll_pack::{
    compiler::{CompileOptions, Target, compile},
    host::PackHost,
};
use atoll_store::BlobId;
use atoll_types::ContentId;

const LIST: &str = "item.engine.list";
const GET: &str = "item.engine.get";
const DELIVER: &str = "item.deliver";

fn publish(host: &Host, scope: &str, release: ReleaseId) -> (ContentId, BlobId) {
    let id = ContentId::generate();
    let blobs = host.store.blobs();
    let hash = blobs.put(br#"{"parent":"minecraft:item/paper"}"#).unwrap();
    let content = serde_json::from_value(json!({
        "assets": {"demo:coin.json":hash},
        "entries": [{
            "id":id, "key":"demo:coin", "schema_version":1,
            "definition":{"kind":"item","data":{
                "material":"minecraft:paper",
                "model":{"path":"demo:coin.json","hash":hash},
                "display_name":[{"text":"Coin"}],
                "components":{"max_stack_size":8}
            }}
        }]
    }))
    .unwrap();
    let target = Target::Java26_4_1;
    let pack = compile(&content, blobs, CompileOptions::new(target)).unwrap();
    let packs = PackHost::new(host.store.clone());
    let manifest = packs.stage(scope, release, &pack).unwrap();
    packs.publish(scope, release, target).unwrap();
    (id, manifest)
}

async fn report_items(host: &Host, f: &Fixture, manifest: BlobId) {
    let snapshot = f.node.poll(host).await;
    let mut heartbeat = f.node.ready_heartbeat(&snapshot);
    let runtime = &mut heartbeat["instances"][0]["runtime"];
    runtime["capabilities"]
        .as_array_mut()
        .unwrap()
        .extend([json!("items"), json!(manifest)]);
    runtime["connections"] = json!(1);
    runtime["metrics"]["players"] = json!(1);
    f.node
        .client(host)
        .change(control::NODE_HEARTBEAT, heartbeat)
        .await;
}

#[tokio::test]
async fn delivery_is_fenced_by_the_running_registry_and_replays_one_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    f.ready_replica(&host).await;
    let assignment = &f.node.poll(&host).await["assignments"][0];
    let release =
        serde_json::from_value(assignment["manifest"]["content_release"].clone()).unwrap();
    let mut staff = Principal::new("editor", ["content.read", "content.write"]).authenticated(
        PrincipalKind::Staff,
        TokenId::generate(),
        TestAuthority,
    );
    staff.scope = format!("network:{}", f.network);
    let (id, manifest) = publish(&host, &staff.scope, release);
    let editor = host.client(staff);
    let mut target = f.group.clone();
    target["instance_id"] = assignment["id"].clone();
    target["generation"] = assignment["generation"].clone();
    target["release"] = json!(release);

    report_items(&host, &f, BlobId::digest(b"other manifest")).await;
    assert_eq!(
        editor.preview(LIST, target.clone()).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    report_items(&host, &f, manifest).await;
    let items = editor.read(LIST, target.clone()).await;
    assert_eq!(
        items,
        json!([{"id":id,"key":"demo:coin","material":"minecraft:paper","item_model":"demo:coin"}])
    );
    target["id"] = json!(id);
    let item = editor.read(GET, target.clone()).await;
    assert_eq!(item["id"], json!(id));
    assert_eq!(item["item_model"], items[0]["item_model"]);
    assert_eq!(item["patch"]["max_stack_size"], 8);

    let player = host.login(f.network, "Recipient").player;
    target["player"] = json!(player);
    target["count"] = json!(8);
    host.operator().denied(DELIVER, target.clone()).await;
    for (field, value, code) in [
        ("release", json!(ReleaseId::generate()), ErrorCode::Conflict),
        (
            "generation",
            json!(assignment["generation"].as_u64().unwrap() + 1),
            ErrorCode::Conflict,
        ),
        ("count", json!(9), ErrorCode::InvalidInput),
    ] {
        let mut invalid = target.clone();
        invalid[field] = value;
        assert_eq!(
            editor.preview(DELIVER, invalid).await.unwrap_err().code,
            code
        );
    }

    let node = f.node.client(&host);
    let mut exchange = f.node.reference();
    exchange["console"] = json!([{
        "instance_id":assignment["id"], "generation":assignment["generation"], "after":0
    }]);
    let stale = editor.plan(DELIVER, &target).await;
    report_items(&host, &f, BlobId::digest(b"replacement manifest")).await;
    assert_eq!(
        editor
            .apply(DELIVER, target.clone(), &stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    report_items(&host, &f, manifest).await;
    let dry_run = editor.read(DELIVER, target.clone()).await;
    let plan = editor.plan(DELIVER, &target).await;
    assert_eq!(dry_run, json!(plan.impact));
    assert!(!dry_run.to_string().contains(&player.to_string()));
    assert_eq!(
        node.read(NODE_ACCESS, exchange.clone()).await["console"],
        json!([])
    );

    let ctx = editor
        .ctx
        .fresh()
        .with_approval(&plan, &editor.ctx.principal);
    let apply = || {
        host.registry
            .dispatch(&ctx, DELIVER, apply_call(target.clone(), &plan))
    };
    let receipt = apply().await.unwrap();
    assert_eq!(apply().await.unwrap(), receipt);
    let work = node.read(NODE_ACCESS, exchange.clone()).await;
    let commands = work["console"].as_array().unwrap();
    assert_eq!(commands.len(), 1);
    let command = &commands[0];
    assert_eq!(command["instance_id"], assignment["id"]);
    assert_eq!(command["generation"], assignment["generation"]);
    assert_eq!(command["sequence"], receipt["queued"]["sequence"]);
    let grant = DeliveryCommand::parse(command["command"].as_str().unwrap()).unwrap();
    assert_eq!(json!(grant.request), receipt["request"]);
    assert_eq!(grant.release, release);
    assert_eq!(grant.manifest, manifest);
    assert_eq!(grant.player, player);
    assert_eq!((grant.id, grant.count), (id, 8));

    // Console operators may submit normal commands, but cannot replay a
    // typed delivery even through the console's optional slash syntax.
    let operator = host.client(Principal::new("console", [CONSOLE_GRANT]));
    let mut raw = f.group.clone();
    raw["instance_id"] = assignment["id"].clone();
    raw["generation"] = assignment["generation"].clone();
    raw["command"] = json!("/list");
    operator.read(CONSOLE, raw.clone()).await;
    for line in [grant.line(), format!("  /  {}  ", grant.line())] {
        raw["command"] = json!(line);
        operator.denied(CONSOLE, raw.clone()).await;
    }

    exchange["console"][0]["after"] = command["sequence"].clone();
    assert_eq!(node.read(NODE_ACCESS, exchange).await["console"], json!([]));
}

#[tokio::test]
async fn delivery_status_reads_only_the_requested_result_from_the_right_generation() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    f.ready_replica(&host).await;
    let assignment = &f.node.poll(&host).await["assignments"][0];
    let generation = assignment["generation"].as_u64().unwrap();
    let request = OperationId::generate();
    let mut input = f.group.clone();
    input["instance_id"] = assignment["id"].clone();
    input["generation"] = json!(generation);
    input["request"] = json!(request);
    let mut staff = Principal::new("editor", ["content.write"]).authenticated(
        PrincipalKind::Staff,
        TokenId::generate(),
        TestAuthority,
    );
    staff.scope = format!("network:{}", f.network);
    let editor = host.client(staff);
    let node = f.node.client(&host);

    for (reported, expected) in [(generation, "offline"), (generation + 1, "unknown")] {
        let lookup = editor.read("item.delivery.get", input.clone());
        tokio::pin!(lookup);
        let task = loop {
            tokio::select! {
                _ = &mut lookup => panic!("lookup completed before the node answered"),
                work = node.read(NODE_ACCESS, f.node.reference()) => {
                    if let Some(task) = work["requests"].as_array().unwrap().first() {
                        break task.clone();
                    }
                }
            }
        };
        assert_eq!(task["instance_id"], assignment["id"]);
        assert_eq!(task["generation"], generation);
        assert_eq!(task["task"], json!({"kind":"read_file","path":RECEIPTS}));
        let text = json!({
            "instance_id":assignment["id"], "generation":reported,
            "results":[[OperationId::generate(),"delivered"],[request,"offline"]]
        })
        .to_string();
        let mut response = f.node.reference();
        response["responses"] = json!([{
            "id":task["id"], "outcome":{"kind":"content","content":{
                "path":RECEIPTS, "size":text.len(), "text":text,
                "binary":false, "truncated":false, "redacted":false
            }}
        }]);
        node.read(NODE_ACCESS, response).await;
        assert_eq!(lookup.await, expected);
    }
}
