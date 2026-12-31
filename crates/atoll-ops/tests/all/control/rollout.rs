use std::collections::HashMap;

use super::*;

#[path = "rollout/disconnect.rs"]
mod disconnect;
#[path = "rollout/writer_reservations.rs"]
mod writer_reservations;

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
        if let Some(phase) = phase
            && a["manifest"]["distro"] != "lobby"
        {
            row["runtime"]["game_phase"] = json!(phase);
        }
        rows.push(row);
    }
    node.inventory(
        host,
        json!({"instances": rows, "world_recovery": true, "service_secrets":true}),
    )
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

/// Another program took the port of this server after the node had prepared
/// it or, if `started`, when it could already have opened its world.
async fn port_taken(host: &Host, node: &FakeNode, a: &Value, started: bool) {
    let steps: &[&str] = match started {
        true => &["preparing", "starting"],
        false => &["preparing"],
    };
    for step in steps {
        node.report(host, a, step).await;
    }
    let mut failed = node.observation(a, "failed");
    failed["reason"] = json!("port_busy");
    failed["restart"] = json!(true);
    node.client(host).change(control::NODE_REPORT, failed).await;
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
async fn minimum_local_budget_keeps_two_games_running_through_a_lobby_release() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let mut f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    let total = json!({"cpu_millis": 3000, "memory_mib": 2816});
    let headroom = json!({"cpu_millis": 500, "memory_mib": 256});
    op.change(
        "network.resources.set",
        json!({"network_id": f.network, "budget": total, "headroom": headroom}),
    )
    .await;
    op.change(
        "node.resources.set",
        json!({"network_id": f.network, "node_id": f.node.id,
            "capacity": total, "headroom": headroom}),
    )
    .await;
    op.change(
        "node.ports.set",
        json!({"network_id": f.network, "node_id": f.node.id,
            "ports": [{"first": 24580, "last": 24583}]}),
    )
    .await;

    // Install the local profile before starting the first lobby.
    f.template["manifest"]["resources"] = json!({
        "steady": {"cpu_millis": 500, "memory_mib": 512},
        "startup": {"cpu_millis": 1000, "memory_mib": 1024}
    });
    let from = publish(&host, &f.template, b"[server]\n# local lobby").await;
    op.change(BEGIN, begin(&f.group, 1, from, settings(1, 1)))
        .await;
    let mut follow = f.group.clone();
    follow["follow"] = json!("dev");
    op.change("group.content.set", follow).await;
    op.change("group.scale", f.scale(1)).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;

    let mut game = f.template.clone();
    game["manifest"]["distro"] = json!("game");
    let revision = publish(&host, &game, b"[server]\n# local game").await;
    let mut games = Vec::new();
    for name in ["race", "tag"] {
        let created = op.change("group.create", json!({
            "network_id": f.network, "name": name, "environment": "dev", "kind": "game",
            "template_id": game["template_id"], "revision": revision, "policy": {"fixed":{"replicas":1}}
        })).await;
        let group = json!({"network_id": f.network, "group_id": created["id"]});
        serve(&host, &f.node, &group, 100_000, Some("running")).await;
        let original = admitting(&host, &group).await.remove(0).assignment;
        games.push((group, original));
    }

    // Three steady reservations, one startup and headroom fill both ceilings.
    let release = super::content::next_release(&host.store, f.network);
    let controller = host.client(Principal::new("rollout-controller", ["network.write"]));
    let errors = atoll_ops::follow::follow_content(&host.registry, &controller.ctx)
        .await
        .unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let overlap = f.node.poll(&host).await;
    let assignments = overlap["assignments"].as_array().unwrap();
    assert_eq!(assignments.len(), 4);
    assert!(
        assignments
            .iter()
            .any(|a| a["group_id"] == f.group["group_id"]
                && a["phase"] == "assigned"
                && a["manifest"]["content_release"] == json!(release))
    );
    serve(&host, &f.node, &f.group, 100_000, Some("running")).await;
    op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(exit_drained(&host, &f.node).await, 1);
    let done = op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(done["rollout"]["status"], "completed");
    assert_eq!(
        admitting(&host, &f.group).await[0].content_release,
        Some(release)
    );
    for (group, original) in games {
        assert_eq!(admitting(&host, &group).await[0].assignment, original);
    }
}

#[tokio::test]
async fn a_sleeping_group_can_follow_its_recovery_advice() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    let to = publish(&host, &f.template, b"revision2").await;
    let input = begin(&f.group, 1, to, settings(1, 1));
    let plan = op.plan(BEGIN, &input).await;
    assert!(
        plan.impact
            .recovery
            .iter()
            .any(|hint| hint.contains(BEGIN) && hint.contains("revision 1"))
    );
    assert!(
        !plan
            .impact
            .recovery
            .iter()
            .any(|hint| hint.contains(ROLLBACK))
    );
    let updated = op.apply(BEGIN, input, &plan).await.unwrap();
    assert_eq!(updated["rollout"]["status"], "completed");
    op.plan(BEGIN, &begin(&f.group, to, 1, settings(1, 1)))
        .await;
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
async fn a_replacement_tries_three_more_ports_before_its_rollout_ends() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 1).await;
    let op = host.operator();
    let controller = host.client(Principal::new("rollout-controller", ["network.write"]));
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let mut from = 1;
    for (salt, taken) in [("unlucky", 3), ("hopeless", 4)] {
        let to = publish(&host, &f.template, salt.as_bytes()).await;
        let input = begin(&f.group, from, to, settings(1, 1));
        let mut group = op.change(BEGIN, input).await;
        let mut ports = Vec::new();
        for tries in 0..taken {
            assert_eq!(group["rollout"]["status"], "running");
            let snapshot = f.node.poll(&host).await;
            let all = snapshot["assignments"].as_array().unwrap();
            let a = all.iter().find(|a| a["revision"] == to).unwrap();
            let new = json!({"instance":a["id"],"generation":a["generation"]});
            assert_eq!(group["rollout"]["slots"][0]["new"], new);
            assert_eq!(a["port_tries"], tries);
            assert!(!ports.contains(&a["port"]));
            ports.push(a["port"].clone());
            port_taken(&host, &f.node, a, false).await;
            group = op.read("group.get", f.group.clone()).await;
        }
        if taken == 4 {
            let failure = &group["rollout"]["failure"];
            assert_eq!(group["rollout"]["status"], "rolled_back");
            assert_eq!(failure["gate"], "not_started");
            assert_eq!(failure["lifetime"], group["rollout"]["slots"][0]["new"]);
            assert_eq!(group["revision"], from);
            assert_eq!(admitting(&host, &f.group).await.len(), 1);
            break;
        }
        // Its fourth port is free, and the rollout goes on as if nothing was.
        for _ in 0..4 {
            serve(&host, &f.node, &f.group, 100_000, None).await;
            control::advance_rollouts(&host.registry, &controller.ctx)
                .await
                .unwrap();
            exit_drained(&host, &f.node).await;
        }
        group = op.read("group.get", f.group.clone()).await;
        assert_eq!(group["rollout"]["status"], "completed");
        assert_eq!(group["revision"], to);
        from = to;
    }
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
async fn a_server_missing_from_an_interrupted_inventory_is_not_lost() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 2).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let before = f.node.poll(&host).await;
    assert_eq!(admitting(&host, &f.group).await.len(), 2);
    let node = f.node.client(&host);
    let page = |batch: OperationId, index: usize| {
        let mut snapshot = before.clone();
        snapshot["assignments"] = json!([before["assignments"][index]]);
        json!({"batch":batch, "offset":index, "more":index == 0,
            "sample":f.node.ready_heartbeat(&snapshot)})
    };
    // The node dies after the first page. The other server is only unknown.
    let interrupted = OperationId::generate();
    node.change(control::NODE_HEARTBEAT, page(interrupted, 0))
        .await;
    assert_eq!(
        f.node.poll(&host).await["assignments"],
        before["assignments"]
    );
    assert_eq!(admitting(&host, &f.group).await.len(), 2);
    // After its restart it begins again and cannot finish the old attempt.
    let batch = OperationId::generate();
    node.change(control::NODE_HEARTBEAT, page(batch, 0)).await;
    let error = node
        .preview(control::NODE_HEARTBEAT, page(interrupted, 1))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    node.change(control::NODE_HEARTBEAT, page(batch, 1)).await;
    assert_eq!(
        f.node.poll(&host).await["assignments"],
        before["assignments"]
    );
    assert_eq!(admitting(&host, &f.group).await.len(), 2);
}

#[tokio::test]
async fn dev_rollout_retires_an_empty_running_round_at_the_idle_limit() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20,"matches":1}), "dev", 1).await;
    let op = host.operator();
    let mut policy = f.group.clone();
    policy["policy"] = json!({"fixed":{"replicas":1}});
    policy["dev_idle_seconds"] = json!(10);
    op.change("group.scaling.set", policy).await;
    serve(&host, &f.node, &f.group, 100_000, Some("running")).await;
    let to = publish(&host, &f.template, b"dev2").await;
    op.change(BEGIN, begin(&f.group, 1, to, settings(1, 1)))
        .await;
    serve(&host, &f.node, &f.group, 100_000, Some("running")).await;
    op.change(ADVANCE, f.group.clone()).await;
    let pending = |at| {
        host.store
            .read(|tx| {
                let steps = atoll_control::pending_rollouts(tx, &host.store, at).unwrap();
                let count = steps.len();
                for step in steps.into_values() {
                    step.unwrap();
                }
                Ok(count)
            })
            .unwrap()
    };
    let now = Timestamp::now();
    assert_eq!(pending(now), 0);
    assert_eq!(
        pending(now.checked_add(std::time::Duration::from_secs(10)).unwrap()),
        1
    );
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

#[tokio::test]
async fn a_writable_world_never_has_two_writers_during_an_upgrade() {
    upgrade_writer("reversible").await;
}

#[tokio::test]
async fn a_completed_irreversible_upgrade_can_go_back_only_through_the_saved_checkpoint() {
    upgrade_writer("restore_required").await;
}

async fn writable_group(host: &Host, replicas: u32) -> (Fixture, u64) {
    let mut f = Fixture::with_replicas(host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    f.template["manifest"]["distro"] = json!("survival");
    f.template["manifest"]["world"] = json!("writable");
    f.template["manifest"]["content_release"] = Value::Null;
    let from = op.change("template.publish", f.template.clone()).await["revision"]
        .as_u64()
        .unwrap();
    let created = op
        .change(
            "group.create",
            json!({
                "network_id":f.network,"name":"world","environment":"dev","kind":"survival",
                "template_id":f.template["template_id"],"revision":from,
                "policy":{"fixed":{"replicas":replicas}}
            }),
        )
        .await;
    f.group = json!({"network_id":f.network,"group_id":created["id"]});
    (f, from)
}

async fn checkpoint_drained(host: &Host, node: &FakeNode) {
    let snapshot = node.poll(host).await;
    for writer in snapshot["assignments"].as_array().unwrap() {
        if writer["intent"] != "drain" {
            continue;
        }
        for phase in ["draining", "saving"] {
            node.report(host, writer, phase).await;
        }
        let digest = host
            .store
            .blobs()
            .put(writer["id"].as_str().unwrap().as_bytes())
            .unwrap();
        let mut stopped = node.observation(writer, "stopped");
        stopped["outcome"] = json!({"saved":{"generation":writer["generation"],"digest":digest}});
        node.client(host)
            .change(control::NODE_REPORT, stopped)
            .await;
    }
}

const UPGRADE: &[atoll_store::StoreMigration] = &[
    atoll_ops::migrations::UNVERIFIED_DISCORD,
    atoll_ops::migrations::WORLD_RECOVERY,
];

fn previous_controller_refuses_store(host: &Host) {
    assert!(matches!(
        host.store.run_migrations(&UPGRADE[..1]),
        Err(atoll_store::Error::UnknownMigration(id)) if id == "control.world-recovery-v1"
    ));
}

#[tokio::test]
async fn a_later_compatible_rollout_does_not_reopen_an_incompatible_world_format() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let op = host.operator();
    host.store.run_migrations(UPGRADE).unwrap();
    let (f, initial) = writable_group(&host, 1).await;
    let mut current = initial;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    for (migration, config) in [("restore_required", b"v2"), ("reversible", b"v3")] {
        let mut template = f.template.clone();
        template["manifest"]["runtime_digest"] =
            json!(host.store.blobs().put(b"new writer").unwrap());
        let to = publish(&host, &template, config).await;
        let mut request = begin(&f.group, current, to, settings(1, 1));
        request["settings"]["migration"] = json!(migration);
        let plan = op.plan(BEGIN, &request).await;
        let notice = if migration == "restore_required" {
            "including an automatic content rollout"
        } else {
            "ends the previous checkpoint rollback"
        };
        assert!(plan.impact.warnings.iter().any(|w| w.contains(notice)));
        op.apply(BEGIN, request, &plan).await.unwrap();
        checkpoint_drained(&host, &f.node).await;
        op.change(ADVANCE, f.group.clone()).await;
        serve(&host, &f.node, &f.group, 100_000, None).await;
        let done = op.change(ADVANCE, f.group.clone()).await;
        assert_eq!(done["rollout"]["status"], "completed");
        current = to;
    }
    let alias = op.change("template.publish", f.template.clone()).await["revision"]
        .as_u64()
        .unwrap();
    let mut resized = f.template.clone();
    resized["manifest"]["resources"]["startup"]["memory_mib"] = json!(640);
    let resized = op.change("template.publish", resized).await["revision"]
        .as_u64()
        .unwrap();
    let mut requirements = f.template.clone();
    requirements["manifest"]["required_capabilities"] = json!(["saving"]);
    let checked = op.change("template.publish", requirements).await["revision"]
        .as_u64()
        .unwrap();
    let port = publish(&host, &f.template, b"[server]\nport = 23640\n").await;
    let mut repacked = f.template.clone();
    repacked["manifest"]["pack"] = json!(host.store.blobs().put(b"pack").unwrap());
    let pack = op.change("template.publish", repacked).await["revision"]
        .as_u64()
        .unwrap();
    for target in [initial, alias, resized, checked, port, pack] {
        let mut back = begin(&f.group, current, target, settings(1, 1));
        back["settings"]["migration"] = json!("reversible");
        let error = op.preview(BEGIN, back).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(error.message.contains("backup"));
    }
    let writer = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(writer["intent"], "run");
    assert_eq!(writer["revision"], current);
    previous_controller_refuses_store(&host);
}

#[tokio::test]
async fn rolling_back_a_completed_upgrade_respects_scale_down_and_manual_overrides() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let op = host.operator();
    let (f, from) = writable_group(&host, 1).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let to = publish(&host, &f.template, b"upgrade").await;
    let mut request = begin(&f.group, from, to, settings(1, 1));
    request["settings"]["migration"] = json!("restore_required");
    op.change(BEGIN, request).await;
    checkpoint_drained(&host, &f.node).await;
    op.change(ADVANCE, f.group.clone()).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let done = op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(done["rollout"]["status"], "completed");

    let mut temporary = f.scale(1);
    temporary["expires_at"] = json!(
        Timestamp::now()
            .checked_add(std::time::Duration::from_secs(600))
            .unwrap()
    );
    op.change("group.scale", temporary).await;
    let error = op.preview(ROLLBACK, f.group.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("manual override"));
    assert_eq!(admitting(&host, &f.group).await.len(), 1);

    op.change("group.scale", f.scale(0)).await;
    checkpoint_drained(&host, &f.node).await;
    let error = op.preview(ROLLBACK, f.group.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let current = op.read("group.get", f.group.clone()).await;
    assert_eq!(current["rollout"]["status"], "completed");
    assert_eq!(current["revision"], to);
    assert!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // A later generation on the same host is still eligible. Scaling down
    // after a crash must also be respected, even with no writer to drain.
    op.change("group.scale", f.scale(1)).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    op.plan(ROLLBACK, &f.group).await;
    let writer = &f.node.poll(&host).await["assignments"][0];
    f.node.report(&host, writer, "failed").await;
    op.plan(ROLLBACK, &f.group).await;
    op.change("group.scale", f.scale(0)).await;
    let error = op.preview(ROLLBACK, f.group.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
}

#[tokio::test]
async fn a_failed_final_save_halts_until_the_original_writer_recovers() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let op = host.operator();
    let (f, from) = writable_group(&host, 2).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let to = publish(&host, &f.template, b"upgrade").await;
    let mut request = begin(&f.group, from, to, settings(1, 1));
    request["settings"]["migration"] = json!("restore_required");
    op.change(BEGIN, request).await;
    checkpoint_drained(&host, &f.node).await;
    op.change(ADVANCE, f.group.clone()).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    op.change(ADVANCE, f.group.clone()).await;
    let snapshot = f.node.poll(&host).await;
    let failed = snapshot["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["intent"] == "drain")
        .unwrap();
    for phase in ["draining", "saving", "failed"] {
        f.node.report(&host, failed, phase).await;
    }
    let halt = op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(halt["rollout"]["status"], "halted");
    checkpoint_drained(&host, &f.node).await;
    let plan = op.plan(ROLLBACK, &f.group).await;
    assert_eq!(plan.impact.approvals, ["ops.production"]);
    assert!(
        plan.impact
            .warnings
            .iter()
            .any(|w| w.contains("last verified"))
    );
    op.apply(ROLLBACK, f.group.clone(), &plan).await.unwrap();
    let snapshot = f.node.poll(&host).await;
    let restoring = snapshot["assignments"].as_array().unwrap();
    assert_eq!(restoring.len(), 2);
    let original = restoring.iter().find(|a| a["id"] == failed["id"]).unwrap();
    assert_eq!(original["world_change"], "restore_latest");
    assert_eq!(original["revision"], from);
    f.node.report(&host, original, "failed").await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let halt = op.read("group.get", f.group.clone()).await;
    assert_eq!(halt["rollout"]["status"], "halted");
    op.change(ROLLBACK, f.group.clone()).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let done = op.read("group.get", f.group.clone()).await;
    assert_eq!(done["rollout"]["status"], "rolled_back");
    assert_eq!(admitting(&host, &f.group).await.len(), 2);
}

#[tokio::test]
async fn a_restore_retries_only_the_worlds_that_failed_or_did_not_fit() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let op = host.operator();
    // The host has 1024 MiB. A startup reserves 512 MiB and a serving
    // writer reserves 256 MiB, so all three can serve but cannot boot at once.
    let (f, from) = writable_group(&host, 2).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    op.change("group.scale", f.scale(3)).await;
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let to = publish(&host, &f.template, b"upgrade").await;
    let mut request = begin(&f.group, from, to, settings(1, 1));
    request["settings"]["migration"] = json!("restore_required");
    let mut state = op.change(BEGIN, request).await;
    for batch in 0..3 {
        assert_eq!(state["rollout"]["batch"], batch);
        checkpoint_drained(&host, &f.node).await;
        op.change(ADVANCE, f.group.clone()).await;
        if batch == 0 {
            let legacy = f
                .node
                .client(&host)
                .read(control::NODE_ASSIGNMENTS, f.node.reference())
                .await;
            let neighbours = legacy["assignments"].as_array().unwrap();
            assert_eq!(neighbours.len(), 2);
            assert!(
                neighbours
                    .iter()
                    .all(|a| a["revision"] == from && a["intent"] == "run")
            );
        }
        serve(&host, &f.node, &f.group, 100_000, None).await;
        state = op.change(ADVANCE, f.group.clone()).await;
    }
    assert_eq!(state["rollout"]["status"], "completed");
    op.change(ROLLBACK, f.group.clone()).await;
    checkpoint_drained(&host, &f.node).await;

    let restore = async || {
        let plan = op.plan(ROLLBACK, &f.group).await;
        assert!(
            plan.impact
                .approvals
                .iter()
                .any(|grant| grant == "ops.production")
        );
        let result = op.apply(ROLLBACK, f.group.clone(), &plan).await.unwrap();
        assert_eq!(result["rollout"]["status"], "restoring");
        result["rollout"]["slots"].clone()
    };
    let first = restore().await;
    assert_eq!(first[0]["state"], "restoring");
    assert_eq!(first[1]["state"], "restoring");
    assert_eq!(first[2]["state"], "waiting_for_capacity");
    assert!(first[2].get("restore").is_none());
    let snapshot = f.node.poll(&host).await;
    let writers = snapshot["assignments"].as_array().unwrap();
    assert_eq!(writers.len(), 2);
    let failed = writers
        .iter()
        .find(|a| a["id"] == first[0]["restore"]["instance"])
        .unwrap();
    f.node.report(&host, failed, "failed").await;
    // The peer still has a live restore assignment. An early retry must
    // neither replace it nor release the group's scaling fence.
    assert_eq!(
        op.preview(ROLLBACK, f.group.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let halted = op.read("group.get", f.group.clone()).await;
    assert_eq!(halted["rollout"]["status"], "halted");
    assert_eq!(halted["rollout"]["slots"][0]["state"], "restore_failed");
    assert_eq!(halted["rollout"]["slots"][1]["state"], "restored");

    let retry = restore().await;
    assert_eq!(retry[0]["state"], "restoring");
    assert_ne!(retry[0]["restore"], first[0]["restore"]);
    assert_eq!(retry[1]["restore"], first[1]["restore"]);
    assert_eq!(retry[1]["state"], "restored");
    assert_eq!(retry[2]["state"], "waiting_for_capacity");
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let waiting = op.read("group.get", f.group.clone()).await;
    assert_eq!(waiting["rollout"]["status"], "halted");
    assert!(
        waiting["rollout"]["recovery"]
            .as_str()
            .unwrap()
            .contains(ROLLBACK)
    );
    assert_eq!(
        op.preview("group.reconcile", f.group.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );

    let last = restore().await;
    assert_eq!(last[0]["restore"], retry[0]["restore"]);
    assert_eq!(last[1]["restore"], first[1]["restore"]);
    assert_eq!(last[2]["state"], "restoring");
    let snapshot = f.node.poll(&host).await;
    let restores: Vec<_> = snapshot["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a.get("world_change").is_some())
        .collect();
    assert_eq!(restores.len(), 1);
    assert_eq!(restores[0]["id"], last[2]["restore"]["instance"]);
    serve(&host, &f.node, &f.group, 100_000, None).await;
    let done = op.read("group.get", f.group.clone()).await;
    assert_eq!(done["rollout"]["status"], "rolled_back");
    assert_eq!(done["revision"], from);
    assert_eq!(admitting(&host, &f.group).await.len(), 3);
}

#[tokio::test]
async fn a_writer_stays_online_until_its_node_and_secrets_are_ready() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, from) = writable_group(&host, 1).await;
    let group = f.group.clone();
    let mut writable = f.template.clone();
    serve(&host, &f.node, &group, 100_000, None).await;
    let admin = super::secrets::manager(&host);
    writable["manifest"]["secrets"] = json!(["database"]);
    let to = admin.change("template.publish", writable).await["revision"]
        .as_u64()
        .unwrap();
    let mut input = begin(&group, from, to, settings(1, 1));
    input["settings"]["migration"] = json!("restore_required");
    let original = f.node.poll(&host).await;
    let mut legacy = f.node.ready_heartbeat(&original);
    legacy["world_recovery"] = json!(true);
    legacy["service_secrets"] = json!(false);
    f.node
        .client(&host)
        .change(control::NODE_HEARTBEAT, legacy)
        .await;
    let error = admin.preview(BEGIN, input.clone()).await.unwrap_err();
    assert!(error.message.contains("service secret support"));
    let mut sample = f.node.ready_heartbeat(&original);
    sample["world_recovery"] = json!(true);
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

async fn upgrade_writer(migration: &str) {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    host.store.run_migrations(UPGRADE).unwrap();
    let (f, from) = writable_group(&host, 1).await;
    let op = host.operator();
    let group = f.group.clone();
    serve(&host, &f.node, &group, 100_000, None).await;
    let writer = instances(&host, &group).await.remove(0).assignment;
    let to = publish(&host, &f.template, b"world2").await;
    let mut input = begin(&group, from, to, settings(1, 1));
    assert_eq!(
        op.preview(BEGIN, input.clone()).await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
    input["settings"]["migration"] = json!(migration);
    let legacy = f.node.ready_heartbeat(&f.node.poll(&host).await);
    f.node.inventory(&host, legacy).await;
    let refused = op.preview(BEGIN, input.clone()).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("world recovery"));
    assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    serve(&host, &f.node, &group, 100_000, None).await;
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
    let action = if migration == "reversible" {
        "verify"
    } else {
        "preserve"
    };
    assert_eq!(next["world_change"][action], slot["checkpoint"]);
    // An older node would silently ignore an unknown launch instruction.
    let old = f
        .node
        .client(&host)
        .preview(control::NODE_ASSIGNMENTS, f.node.reference())
        .await;
    assert!(old.unwrap()["assignments"].as_array().unwrap().is_empty());
    assert_eq!(writers(&instances(&host, &group).await), 1);
    serve(&host, &f.node, &group, 100_000, None).await;
    let done = op.change(ADVANCE, group.clone()).await;
    assert_eq!(done["rollout"]["status"], "completed");
    assert_eq!(done["revision"], to);
    if migration == "reversible" {
        return;
    }

    // A caller cannot bypass a declared incompatible format by labelling
    // the reverse rollout reversible, or by scaling the halted group.
    let mut back = begin(&group, to, from, settings(1, 1));
    back["settings"]["migration"] = json!("reversible");
    assert_eq!(
        op.preview(BEGIN, back).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    let stop = op.plan(ROLLBACK, &group).await;
    assert_eq!(stop.impact.approvals, ["ops.production"]);
    let denied = host
        .registry
        .dispatch(&op.ctx.fresh(), ROLLBACK, apply_call(group.clone(), &stop))
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    let halted = op.apply(ROLLBACK, group.clone(), &stop).await.unwrap();
    assert_eq!(halted["rollout"]["status"], "halted");
    assert_eq!(
        op.preview(ROLLBACK, group.clone()).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    for phase in ["draining", "saving", "stopped"] {
        f.node.report(&host, next, phase).await;
    }
    let plan = op.plan(ROLLBACK, &group).await;
    assert!(
        plan.impact
            .approvals
            .iter()
            .any(|grant| grant == "ops.production")
    );
    let error = host
        .registry
        .dispatch(&op.ctx.fresh(), ROLLBACK, apply_call(group.clone(), &plan))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let started = op.apply(ROLLBACK, group.clone(), &plan).await.unwrap();
    assert_eq!(started["rollout"]["status"], "restoring");
    assert_eq!(
        op.preview("group.reconcile", group.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let old = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(old["world_change"]["restore"], slot["checkpoint"]);
    assert_eq!(old["revision"], from);
    assert_eq!(old["generation"], writer.generation + 2);
    assert_eq!(old["node_id"], json!(writer.node_id));
    assert_eq!(old["port"], writer.port);
    serve(&host, &f.node, &group, 100_000, None).await;
    let finished = op.read("group.get", group.clone()).await;
    assert_eq!(finished["rollout"]["status"], "rolled_back");
    previous_controller_refuses_store(&host);
    assert!(
        f.node.poll(&host).await["assignments"][0]
            .get("world_change")
            .is_none()
    );
}
