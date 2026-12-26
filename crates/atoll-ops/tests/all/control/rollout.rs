use std::collections::HashMap;

use super::*;

#[path = "rollout/disconnect.rs"]
mod disconnect;

const BEGIN: &str = "group.rollout.begin";
const ADVANCE: &str = "group.rollout.advance";
const ROLLBACK: &str = "group.rollout.rollback";

fn settings(canary: u32, batch: u32) -> Value {
    json!({
        "canary": canary, "batch": batch,
        "limits": {
            "max_startup_seconds": 120, "max_tick_ns": 50_000_000,
            "max_rss_bytes": 1_048_576, "min_tps_milli": 18_000
        }
    })
}

fn begin(group: &Value, from: u64, to: u64, settings: Value) -> Value {
    let mut input = group.clone();
    input["expected_revision"] = json!(from);
    input["revision"] = json!(to);
    input["settings"] = settings;
    input
}

async fn instances(host: &Host, group: &Value) -> Vec<Instance> {
    serde_json::from_value(host.operator().read("instance.list", group.clone()).await).unwrap()
}

/// Ready replicas that accept new players.
async fn admitting(host: &Host, group: &Value) -> Vec<Instance> {
    instances(host, group)
        .await
        .into_iter()
        .filter(|i| {
            let replica = i.routing_replica(Timestamp::now());
            replica.ready && !replica.draining
        })
        .collect()
}

async fn publish(host: &Host, template: &Value, salt: &[u8]) -> u64 {
    let mut next = template.clone();
    next["manifest"]["configuration"] = json!(host.store.blobs().put(salt).unwrap());
    let published = host.operator().change("template.publish", next).await;
    published["revision"].as_u64().unwrap()
}

/// Advance every running assignment of the node to Ready, then report
/// healthy samples for all of them, keeping the node's inventory fresh.
pub(super) async fn serve(
    host: &Host,
    node: &FakeNode,
    group: &Value,
    tick_ns: u64,
    phase: Option<&str>,
) {
    let phases: HashMap<String, String> = instances(host, group)
        .await
        .into_iter()
        .map(|i| {
            (
                i.assignment.id.to_string(),
                serde_json::to_value(i.phase)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned(),
            )
        })
        .collect();
    for a in node.poll(host).await["assignments"].as_array().unwrap() {
        let id = a["id"].as_str().unwrap();
        if a["intent"] != "run" || !phases.contains_key(id) {
            continue;
        }
        let steps: &[&str] = match phases[id].as_str() {
            "assigned" => &["preparing", "starting", "ready"],
            "preparing" => &["starting", "ready"],
            "starting" => &["ready"],
            _ => &[],
        };
        for step in steps {
            node.report(host, a, step).await;
        }
    }
    let snapshot = node.poll(host).await;
    let mut rows = Vec::new();
    for a in snapshot["assignments"].as_array().unwrap() {
        if a["intent"] != "run" {
            continue;
        }
        let single = json!({"generation":snapshot["generation"],"assignments":[a]});
        let mut row = node.ready_heartbeat(&single)["instances"][0].clone();
        row["runtime"]["metrics"]["tick_ns"] = json!(tick_ns);
        if let Some(phase) = phase {
            row["runtime"]["game_phase"] = json!(phase);
        }
        rows.push(row);
    }
    node.inventory(host, json!({"instances": rows, "service_secrets":true}))
        .await;
}

/// Confirm the exit of every draining lifetime on this node.
pub(super) async fn exit_drained(host: &Host, node: &FakeNode) -> usize {
    let mut exited = 0;
    for a in node.poll(host).await["assignments"].as_array().unwrap() {
        if a["intent"] == "drain" {
            for phase in ["draining", "stopped"] {
                node.report(host, a, phase).await;
            }
            exited += 1;
        }
    }
    exited
}

async fn lobbies(host: &Host, replicas: u32) -> (Fixture, FakeNode) {
    let f = Fixture::with_replicas(host, json!({"players":20}), "lobby", 0).await;
    let remote = FakeNode::register(host, f.network, "remote").await;
    f.node.inventory(host, json!({})).await;
    remote.inventory(host, json!({})).await;
    host.operator()
        .change("group.scale", f.scale(replicas))
        .await;
    for node in [&f.node, &remote] {
        serve(host, node, &f.group, 100_000, None).await;
    }
    assert_eq!(admitting(host, &f.group).await.len(), replicas as usize);
    (f, remote)
}

#[tokio::test]
async fn three_lobbies_upgrade_canary_first_without_losing_ready_capacity() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, remote) = lobbies(&host, 3).await;
    let op = host.operator();
    let to = publish(&host, &f.template, b"revision2").await;
    let input = begin(&f.group, 1, to, settings(1, 2));
    let plan = op.plan(BEGIN, &input).await;
    let rollout = &plan.impact.changes["rollout"];
    assert_eq!(rollout["batches"], json!([[0], [1, 2]]));
    assert_eq!(rollout["strategy"], "surge");
    assert_eq!(
        plan.impact.changes["plans"][0]["actions"][0]["revision"],
        to
    );
    assert!(
        plan.impact
            .migration
            .as_deref()
            .unwrap()
            .contains("active matches")
    );
    // Planning changed nothing.
    assert_eq!(instances(&host, &f.group).await.len(), 3);
    let group = op.apply(BEGIN, input, &plan).await.unwrap();
    assert_eq!(group["revision"], 1);
    assert_eq!(group["rollout"]["slots"][0]["state"], "replacing");
    let controller = host.client(Principal::new("rollout-controller", ["network.write"]));
    let tick = async || {
        let errors = control::advance_rollouts(&host.registry, &controller.ctx)
            .await
            .unwrap();
        assert!(errors.is_empty(), "{errors:?}");
    };
    // Nothing to do while the canary boots. No new plan or receipt.
    let tail = || host.store.read(|tx| tx.outbox_tail()).unwrap();
    let before = tail();
    tick().await;
    assert_eq!(tail(), before);
    for name in ["group.scale", "group.reconcile"] {
        let input = if name == "group.scale" {
            f.scale(5)
        } else {
            f.group.clone()
        };
        assert_eq!(
            op.preview(name, input).await.unwrap_err().code,
            ErrorCode::Conflict
        );
    }
    let mut drained = 0;
    for round in 0..6 {
        for node in [&f.node, &remote] {
            serve(&host, node, &f.group, 100_000, None).await;
        }
        // Old replicas drain only after their replacements accept players.
        assert!(admitting(&host, &f.group).await.len() >= 3, "round {round}");
        tick().await;
        let group = op.read("group.get", f.group.clone()).await;
        for i in instances(&host, &f.group).await {
            if i.assignment.intent != atoll_control::Intent::Run {
                // Zero admissions to a drained replica.
                assert!(i.routing_replica(Timestamp::now()).draining);
                assert_eq!(i.assignment.revision, 1);
            }
        }
        for node in [&f.node, &remote] {
            drained += exit_drained(&host, node).await;
        }
        if group["rollout"]["status"] == "completed" {
            break;
        }
    }
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "completed");
    assert_eq!(group["revision"], to);
    assert_eq!(drained, 3);
    let live: Vec<_> = instances(&host, &f.group)
        .await
        .into_iter()
        .filter(|i| !matches!(i.phase, atoll_control::Phase::Stopped))
        .collect();
    assert_eq!(live.len(), 3);
    assert!(live.iter().all(|i| i.assignment.revision == to));
    assert_eq!(admitting(&host, &f.group).await.len(), 3);
    // Scaling resumes on the new revision.
    op.change("group.reconcile", f.group.clone()).await;
    assert_eq!(
        op.preview(ROLLBACK, f.group.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
}

#[tokio::test]
async fn a_failed_canary_gate_rolls_back_without_operator_action() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, remote) = lobbies(&host, 2).await;
    let op = host.operator();
    let to = publish(&host, &f.template, b"regression").await;
    let group = op
        .change(BEGIN, begin(&f.group, 1, to, settings(1, 1)))
        .await;
    let candidate = group["rollout"]["slots"][0]["new"].clone();
    // The canary reports a tick above its budget once it is ready.
    for node in [&f.node, &remote] {
        serve(&host, node, &f.group, 50_000_001, None).await;
    }
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "rolled_back");
    assert_eq!(group["rollout"]["failure"]["gate"], "tick");
    assert_eq!(group["rollout"]["failure"]["lifetime"], candidate);
    assert_eq!(group["revision"], 1);
    for i in instances(&host, &f.group).await {
        if i.assignment.id.to_string() == candidate["instance"].as_str().unwrap() {
            assert_ne!(i.assignment.intent, atoll_control::Intent::Run);
        } else {
            assert_eq!(i.assignment.intent, atoll_control::Intent::Run);
            assert_eq!(i.assignment.revision, 1);
        }
    }
    assert_eq!(
        op.preview(ADVANCE, f.group.clone()).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    // Scaling is no longer paused after the rollback.
    op.change("group.reconcile", f.group.clone()).await;
    // The withdrawn canary exits before another rollout can begin.
    for node in [&f.node, &remote] {
        exit_drained(&host, node).await;
    }

    // An operator can also roll back on request.
    let group = op
        .change(BEGIN, begin(&f.group, 1, to, settings(1, 1)))
        .await;
    assert_eq!(group["rollout"]["status"], "running");
    let group = op.change(ROLLBACK, f.group.clone()).await;
    assert_eq!(group["rollout"]["failure"]["gate"], "requested");
}

#[tokio::test]
async fn rollback_pauses_on_missing_credentials_and_can_resume_after_repair() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let admin = super::secrets::manager(&host);
    let mut revision = f.template.clone();
    revision["manifest"]["secrets"] = json!(["database"]);
    admin.change("template.publish", revision).await;
    let key =
        json!({"network_id": f.network, "environment":"dev", "service":"scores","name":"database"});
    let mut set = key.clone();
    set["value"] = json!("synthetic-database");
    admin.change("secret.set", set.clone()).await;
    f.node
        .inventory(&host, json!({"service_secrets":true}))
        .await;
    let created = admin.change("group.create", json!({
        "network_id":f.network, "name":"scores", "environment":"dev", "kind":"lobby",
        "template_id":f.template["template_id"], "revision":2, "policy":{"fixed":{"replicas":1}}
    })).await;
    let group = json!({"network_id": f.network, "group_id":created["id"]});
    serve(&host, &f.node, &group, 100_000, None).await;
    admin
        .change(BEGIN, begin(&group, 2, 1, settings(1, 1)))
        .await;
    serve(&host, &f.node, &group, 100_000, None).await;
    admin.change(ADVANCE, group.clone()).await;
    admin.change("secret.delete", key).await;
    admin.change(ROLLBACK, group.clone()).await;
    assert_eq!(exit_drained(&host, &f.node).await, 1);
    let restoring = admin.change(ADVANCE, group.clone()).await;
    let attempt = &restoring["rollout"]["restoration"];
    let snapshot = f.node.poll(&host).await;
    let a = snapshot["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == attempt["lifetime"]["instance"])
        .unwrap();
    f.node.report(&host, a, "preparing").await;
    let node = f.node.client(&host);
    let request = json!({"network_id": f.network, "node_id":f.node.id, "instance_id":a["id"], "generation":a["generation"]});
    assert_eq!(
        node.preview(control::NODE_SECRETS, request)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let mut failed = f.node.observation(a, "failed");
    failed["reason"] = json!("missing_secret_0");
    node.change(control::NODE_REPORT, failed).await;
    let paused = admin.read("group.get", group.clone()).await;
    assert_eq!(paused["rollout"]["status"], "halted");
    assert_eq!(paused["rollout"]["restoration"]["attempts"], 1);
    assert!(
        paused["rollout"]["restoration"]["reason"]
            .as_str()
            .unwrap()
            .contains("database")
    );
    assert!(admin.preview(ADVANCE, group.clone()).await.is_err());
    assert_eq!(admitting(&host, &group).await.len(), 1);
    admin.change("secret.set", set).await;
    admin.change(ROLLBACK, group.clone()).await;
    let retry = admin.change(ADVANCE, group.clone()).await;
    assert_eq!(retry["rollout"]["status"], "rolling_back");
    assert_ne!(
        retry["rollout"]["restoration"]["lifetime"],
        attempt["lifetime"]
    );
    serve(&host, &f.node, &group, 100_000, None).await;
    assert_eq!(admitting(&host, &group).await.len(), 2);
}

#[tokio::test]
async fn rollback_after_drain_rebuilds_capacity_before_withdrawing_the_last_lobby() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, remote) = lobbies(&host, 1).await;
    let op = host.operator();
    let to = publish(&host, &f.template, b"upgrade").await;
    op.change(BEGIN, begin(&f.group, 1, to, settings(1, 1)))
        .await;
    for node in [&f.node, &remote] {
        serve(&host, node, &f.group, 100_000, None).await;
    }
    let state = op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(state["rollout"]["slots"][0]["state"], "draining");
    let state = op.change(ROLLBACK, f.group.clone()).await;
    assert_eq!(state["rollout"]["status"], "rolling_back");
    for _ in 0..6 {
        assert!(!admitting(&host, &f.group).await.is_empty());
        for node in [&f.node, &remote] {
            exit_drained(&host, node).await;
            serve(&host, node, &f.group, 100_000, None).await;
        }
        let next = op.change(ADVANCE, f.group.clone()).await;
        if next["rollout"]["status"] == "rolled_back" {
            break;
        }
    }
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "rolled_back");
    let live = admitting(&host, &f.group).await;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].assignment.revision, 1);
}

#[tokio::test]
async fn a_retiring_lobby_waits_for_confirmed_seats_before_starting_the_drain_clock() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, remote) = lobbies(&host, 1).await;
    let op = host.operator();
    let old = admitting(&host, &f.group).await.remove(0);
    let replica = old.routing_replica(Timestamp::now());
    let seats = admission::Authority::managed(host.store.clone(), f.network);
    let member = host.login(f.network, "Visitor");
    let claim = seats
        .reserve(
            OperationId::generate(),
            member,
            &RouteRequest::default(),
            &replica,
            true,
        )
        .unwrap();
    seats.redeem(&claim).unwrap();
    seats.confirm(&claim, member.epoch).unwrap();
    let to = publish(&host, &f.template, b"next").await;
    op.change(BEGIN, begin(&f.group, 1, to, settings(1, 1)))
        .await;
    for node in [&f.node, &remote] {
        serve(&host, node, &f.group, 100_000, None).await;
    }
    let group = op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(group["rollout"]["slots"][0]["state"], "retiring");
    assert_eq!(admitting(&host, &f.group).await.len(), 1);
    assert_eq!(exit_drained(&host, &f.node).await, 0);
    assert_eq!(exit_drained(&host, &remote).await, 0);
    seats.release(&claim).unwrap();
    let group = op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(group["rollout"]["slots"][0]["state"], "draining");
}

#[tokio::test]
async fn an_active_match_finishes_on_the_previous_revision() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "game", 1).await;
    let op = host.operator();
    serve(&host, &f.node, &f.group, 100_000, Some("running")).await;
    let old = instances(&host, &f.group).await.remove(0).assignment;
    let to = publish(&host, &f.template, b"game2").await;
    op.change(BEGIN, begin(&f.group, 1, to, settings(1, 1)))
        .await;
    for _ in 0..3 {
        // The old server keeps reporting its running match. The new one waits.
        let snapshot = f.node.poll(&host).await;
        let mut started = false;
        for a in snapshot["assignments"].as_array().unwrap() {
            if a["revision"] == to && a["intent"] == "run" {
                started = true;
            }
        }
        assert!(started);
        serve(&host, &f.node, &f.group, 100_000, Some("running")).await;
        op.change(ADVANCE, f.group.clone()).await;
        let list = instances(&host, &f.group).await;
        let current = list.iter().find(|i| i.assignment.id == old.id).unwrap();
        // No mid-match revision change and no forced drain.
        assert_eq!(current.assignment.intent, atoll_control::Intent::Run);
        assert_eq!(current.assignment.revision, 1);
        assert_eq!(current.assignment.generation, old.generation);
    }
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["slots"][0]["state"], "retiring");
    let retiring = instances(&host, &f.group).await;
    let current = retiring.iter().find(|i| i.assignment.id == old.id).unwrap();
    assert!(current.retiring);
    assert!(current.routing_replica(Timestamp::now()).draining);
    // The match ends. Only now does the old server drain.
    serve(&host, &f.node, &f.group, 100_000, Some("waiting")).await;
    op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(exit_drained(&host, &f.node).await, 1);
    let group = op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "completed");
    assert_eq!(group["revision"], to);
}

async fn survival(host: &Host) -> (Fixture, Value, Value, u64) {
    let f = Fixture::with_replicas(host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    let mut writable = f.template.clone();
    writable["manifest"]["distro"] = json!("survival");
    writable["manifest"]["world"] = json!("writable");
    writable["manifest"]["content_release"] = Value::Null;
    let from = op.change("template.publish", writable.clone()).await["revision"]
        .as_u64()
        .unwrap();
    let created = op
        .change(
            "group.create",
            json!({
                "network_id":f.network,"name":"world","environment":"dev","kind":"survival",
                "template_id":f.template["template_id"],"revision":from,
                "policy":{"fixed":{"replicas":1}}
            }),
        )
        .await;
    let group = json!({"network_id":f.network,"group_id":created["id"]});
    serve(host, &f.node, &group, 100_000, None).await;
    (f, group, writable, from)
}

#[tokio::test]
async fn a_writer_stays_online_until_its_node_and_secrets_are_ready() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, group, mut writable, from) = survival(&host).await;
    let admin = super::secrets::manager(&host);
    writable["manifest"]["secrets"] = json!(["database"]);
    let to = admin.change("template.publish", writable).await["revision"]
        .as_u64()
        .unwrap();
    let mut input = begin(&group, from, to, settings(1, 1));
    input["settings"]["migration"] = json!("restore_required");
    let original = f.node.poll(&host).await;
    let mut legacy = f.node.ready_heartbeat(&original);
    legacy["service_secrets"] = json!(false);
    f.node
        .client(&host)
        .change(control::NODE_HEARTBEAT, legacy)
        .await;
    let error = admin.preview(BEGIN, input.clone()).await.unwrap_err();
    assert!(error.message.contains("service secret support"));
    let mut sample = f.node.ready_heartbeat(&original);
    sample["service_secrets"] = json!(true);
    f.node
        .client(&host)
        .change(control::NODE_HEARTBEAT, sample)
        .await;
    let set = |service: &str| {
        json!({"network_id": f.network, "environment":"dev",
        "service":service, "name":"database", "value":"synthetic-database"})
    };
    admin.change("secret.set", set("other")).await;
    let error = admin.preview(BEGIN, input.clone()).await.unwrap_err();
    assert!(error.message.contains("database") && error.message.contains("hub"));
    let delete =
        json!({"network_id": f.network, "environment":"dev", "service":"world", "name":"database"});
    admin.change("secret.set", set("world")).await;
    let stale = admin.plan(BEGIN, &input).await;
    admin.change("secret.delete", delete.clone()).await;
    assert_eq!(
        admin
            .apply(BEGIN, input.clone(), &stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    assert_eq!(
        f.node.poll(&host).await["assignments"],
        original["assignments"]
    );
    assert_eq!(admitting(&host, &group).await.len(), 1);

    // Loss after the preflight still fails at delivery. No new writer opened the checkpoint.
    admin.change("secret.set", set("world")).await;
    admin.change(BEGIN, input).await;
    admin.change("secret.delete", delete).await;
    let a = &original["assignments"][0];
    for phase in ["draining", "saving"] {
        f.node.report(&host, a, phase).await;
    }
    let mut stopped = f.node.observation(a, "stopped");
    stopped["outcome"] =
        json!({"saved":{"generation":1,"digest":host.store.blobs().put(b"checkpoint").unwrap()}});
    let node = f.node.client(&host);
    node.change(control::NODE_REPORT, stopped).await;
    admin.change(ADVANCE, group.clone()).await;
    let next = &f.node.poll(&host).await["assignments"][0];
    f.node.report(&host, next, "preparing").await;
    let mut failed = f.node.observation(next, "failed");
    failed["reason"] = json!("missing_secret_0");
    node.change(control::NODE_REPORT, failed).await;
    let restored = admin.read("group.get", group).await;
    assert_eq!(restored["revision"], from);
    assert_eq!(restored["rollout"]["status"], "rolled_back");
    assert_eq!(restored["rollout"]["failure"]["gate"], "not_started");
}

#[tokio::test]
async fn a_writable_world_never_has_two_writers_during_an_upgrade() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, group, writable, from) = survival(&host).await;
    let op = host.operator();
    let writer = instances(&host, &group).await.remove(0).assignment;
    let to = publish(&host, &writable, b"world2").await;
    let mut input = begin(&group, from, to, settings(1, 1));
    assert_eq!(
        op.preview(BEGIN, input.clone()).await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
    input["settings"]["migration"] = json!("reversible");
    let plan = op.plan(BEGIN, &input).await;
    assert_eq!(plan.impact.changes["rollout"]["strategy"], "in_place");
    op.apply(BEGIN, input, &plan).await.unwrap();
    let writers = |list: &[Instance]| {
        list.iter()
            .filter(|i| {
                !matches!(
                    i.phase,
                    atoll_control::Phase::Stopped | atoll_control::Phase::Failed
                )
            })
            .count()
    };
    // The old writer drains and checkpoints. Nothing else starts meanwhile.
    for phase in ["draining", "saving"] {
        let a = &f.node.poll(&host).await["assignments"][0];
        assert_eq!(a["intent"], "drain");
        f.node.report(&host, a, phase).await;
        op.change(ADVANCE, group.clone()).await;
        assert_eq!(writers(&instances(&host, &group).await), 1);
        assert_eq!(
            f.node.poll(&host).await["assignments"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let a = f.node.poll(&host).await["assignments"][0].clone();
    let digest = host.store.blobs().put(b"checkpoint").unwrap();
    let mut stopped = f.node.observation(&a, "stopped");
    stopped["outcome"] = json!({"saved":{"generation":1,"digest":digest}});
    f.node
        .client(&host)
        .change(control::NODE_REPORT, stopped)
        .await;
    let group_state = op.change(ADVANCE, group.clone()).await;
    let slot = &group_state["rollout"]["slots"][0];
    assert_eq!(slot["state"], "restarting");
    assert_eq!(slot["checkpoint"]["digest"], json!(digest));
    let next = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(next["id"], json!(writer.id));
    assert_eq!(next["generation"], writer.generation + 1);
    assert_eq!(next["node_id"], json!(writer.node_id));
    assert_eq!(next["revision"], to);
    assert_eq!(writers(&instances(&host, &group).await), 1);
    serve(&host, &f.node, &group, 100_000, None).await;
    let done = op.change(ADVANCE, group.clone()).await;
    assert_eq!(done["rollout"]["status"], "completed");
    assert_eq!(done["revision"], to);
}
