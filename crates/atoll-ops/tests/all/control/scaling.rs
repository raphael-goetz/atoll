use std::{collections::BTreeMap, time::Duration};

use atoll_control::scaling::{DemandStage, DemandTicket, replace_demand, run_once};
use atoll_routing::seats::ReservationId;

use super::*;

fn later(now: Timestamp, seconds: u64) -> Timestamp {
    now.checked_add(Duration::from_secs(seconds)).unwrap()
}

fn tick(host: &Host, at: Timestamp) {
    let errors = run_once(&host.store, at).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
}

fn demand(host: &Host, f: &Fixture, tickets: BTreeMap<ReservationId, DemandTicket>) {
    let id = serde_json::from_value(f.group["group_id"].clone()).unwrap();
    host.store
        .write(|tx| Ok(replace_demand(tx, f.network, id, &tickets)?))
        .unwrap();
}

fn policy(f: &Fixture, ready: u32) -> Value {
    let mut input = f.group.clone();
    input["policy"] = json!({"ready_buffer":{"ready":ready,"max":2}});
    input["counter"] = json!({"unit":"players","idle_seconds":10});
    input
}

async fn plan(host: &Host, f: &Fixture) -> Value {
    host.operator()
        .read("group.scaling.plan", f.group.clone())
        .await
}

async fn cold(host: &Host, f: &Fixture) {
    host.operator().change("group.scale", f.scale(0)).await;
    let cancelled = &f.node.poll(host).await["assignments"][0];
    assert_eq!(cancelled["intent"], "stop");
    f.node.report(host, cancelled, "stopped").await;
    host.operator()
        .change("group.scaling.set", policy(f, 0))
        .await;
    assert_eq!(f.node.poll(host).await["assignments"], json!([]));
}

// Two steady replicas fit, as does one steady replica and one startup.
// Simultaneous cold starts would need 1,024 MiB.
async fn cold_pair(host: &Host, failed: bool) -> Fixture {
    let f = Fixture::with_replicas(host, json!({"players": 4}), "lobby", 2).await;
    let op = host.operator();
    let snapshot = f.node.poll(host).await;
    for (index, a) in snapshot["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        if failed && index == 0 {
            f.node.report(host, a, "failed").await;
        } else {
            let mut stop = f.group.clone();
            stop["instance_id"] = a["id"].clone();
            stop["generation"] = a["generation"].clone();
            op.change("instance.stop", stop).await;
            f.node.report(host, a, "stopped").await;
        }
    }
    op.change(
        "node.resources.set",
        json!({
            "network_id": f.network, "node_id": f.node.id,
            "capacity": {"cpu_millis": 1000, "memory_mib": 768},
            "headroom": {"cpu_millis": 0, "memory_mib": 0}
        }),
    )
    .await;
    f
}

#[tokio::test]
async fn only_automatic_recovery_starts_a_cold_group_in_batches() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = cold_pair(&host, false).await;
    let op = host.operator();
    for (name, input) in [
        ("group.scale", f.scale(2)),
        ("group.reconcile", f.group.clone()),
    ] {
        let review = op.plan(name, &input).await;
        let error = op.apply(name, input, &review).await.unwrap_err();
        assert!(atoll_control::is_placement_shortage(&error), "{error:?}");
        assert!(!atoll_ops::is_stale_plan(&error));
        assert_eq!(f.node.poll(&host).await["assignments"], json!([]));
    }

    // Both the pass that makes progress and the pass waiting for readiness
    // report the shortage, without requesting the first generation twice.
    let racing = op.plan("group.reconcile", &f.group).await;
    let id: atoll_types::GroupId = serde_json::from_value(f.group["group_id"].clone()).unwrap();
    for _ in 0..2 {
        let errors = run_once(&host.store, Timestamp::now()).unwrap();
        assert!(errors[&id].message.contains("256 MiB of memory left"));
        let snapshot = f.node.poll(&host).await;
        let batch = snapshot["assignments"].as_array().unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0]["generation"], 2);
    }
    // The local supervisor can lose this race to the controller. It must
    // inspect the new assignments instead of treating it as a failed boot.
    let stale = op
        .apply("group.reconcile", f.group.clone(), &racing)
        .await
        .unwrap_err();
    assert!(atoll_ops::is_stale_plan(&stale), "{stale:?}");
    f.ready_replica(&host).await;
    tick(&host, Timestamp::now());
    let snapshot = f.node.poll(&host).await;
    let batch = snapshot["assignments"].as_array().unwrap();
    assert_eq!(batch.len(), 2);
    assert!(batch.iter().all(|a| a["generation"] == 2));
    assert_eq!(batch.iter().filter(|a| a["phase"] == "ready").count(), 1);
}

#[tokio::test]
async fn a_partial_batch_cannot_bypass_failure_quarantine() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = cold_pair(&host, true).await;
    let errors = run_once(&host.store, Timestamp::now()).unwrap();
    let error = errors.values().next().unwrap();
    assert!(error.message.contains("256 MiB of memory left"));
    assert!(error.message.contains("Failed generation"));
    assert!(!atoll_control::is_placement_shortage(error));
    assert_eq!(f.node.poll(&host).await["assignments"], json!([]));
}

#[tokio::test]
async fn an_old_development_group_cannot_restart_or_stall_a_production_node() {
    const DESIRED: Table<NetworkId, Value> = Table::new("control.desired", 1);
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_distro(&host, json!({"players": 4}), "dev").await;
    let op = host.operator();
    let id = f.group["group_id"].as_str().unwrap();
    // Older releases allowed a permanent ready buffer on a dev group.
    let restore = |production| {
        host.store
            .write(|tx| {
                let mut state = tx.get(DESIRED, &f.network)?.unwrap().value;
                let group = &mut state["groups"][id];
                group.as_object_mut().unwrap().remove("dev_idle_seconds");
                group["policy"] = json!({"ready_buffer":{"ready":2,"max":2}});
                state["environments"]["dev"]["production"] = json!(production);
                tx.put(DESIRED, &f.network, &state, None)?;
                Ok(())
            })
            .unwrap();
    };
    restore(false);
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["dev_idle_seconds"], 1800);
    assert_eq!(group["policy"]["fixed"]["replicas"], 1);
    assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");

    // A formerly legal session in an environment marked as production
    // can still report a clean exit and free its original reservation.
    restore(true);
    let snapshot = f.node.poll(&host).await;
    let retired = &snapshot["assignments"][0];
    assert_eq!(retired["intent"], "stop");
    f.node.report(&host, retired, "stopped").await;
    assert_eq!(f.node.poll(&host).await["assignments"], json!([]));
    assert!(op.preview("group.scale", f.scale(1)).await.is_err());
    assert_eq!(
        op.read("group.get", f.group.clone()).await["policy"]["fixed"]["replicas"],
        0
    );
}

#[tokio::test]
async fn dev_expiry_releases_capacity_and_survives_reconciliation_and_restart() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_distro(&host, json!({"players": 4}), "dev").await;
    let op = host.operator();
    assert_eq!(
        op.read("group.get", f.group.clone()).await["dev_idle_seconds"],
        1800
    );
    let mut settings = f.group.clone();
    settings["policy"] = json!({"fixed":{"replicas":1}});
    for bad in [0, 86401] {
        settings["dev_idle_seconds"] = json!(bad);
        assert_eq!(
            op.preview("group.scaling.set", settings.clone())
                .await
                .unwrap_err()
                .field_paths(),
            ["dev_idle_seconds"]
        );
    }
    settings["dev_idle_seconds"] = json!(10);
    op.change("group.scaling.set", settings).await;
    f.ready_replica(&host).await;
    let snapshot = f.node.poll(&host).await;
    let mut sample = f.node.ready_heartbeat(&snapshot);
    let node = f.node.client(&host);
    // A spectator keeps the session open. An empty test round on its own does not.
    sample["instances"][0]["runtime"]["connections"] = json!(1);
    sample["instances"][0]["runtime"]["metrics"]["players"] = json!(1);
    node.change(control::NODE_HEARTBEAT, sample.clone()).await;
    tick(&host, later(Timestamp::now(), 12));
    assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    let runtime = &mut sample["instances"][0]["runtime"];
    runtime["connections"] = json!(0);
    runtime["metrics"]["players"] = json!(0);
    runtime["game_phase"] = json!("playing");
    runtime["arena"] = json!({
        "capacity":1, "matches":[{"id":1,"map":"empty","revision":1,"state":"running","resets":0,"players":0}]
    });
    let now: Timestamp =
        serde_json::from_value(node.change(control::NODE_HEARTBEAT, sample).await).unwrap();
    tick(&host, later(now, 9));
    assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    tick(&host, later(now, 10));
    let drained = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(drained["intent"], "drain");
    assert_eq!(
        op.read("group.get", f.group.clone()).await["policy"]["fixed"]["replicas"],
        0
    );
    for phase in ["draining", "saving", "stopped"] {
        f.node.report(&host, drained, phase).await;
    }
    drop(node);
    drop(op);
    drop(host);
    let host = Host::open(&dir);
    tick(&host, later(now, 30));
    let op = host.operator();
    op.change("group.reconcile", f.group.clone()).await;
    assert_eq!(f.node.poll(&host).await["assignments"], json!([]));
    let status = plan(&host, &f).await;
    assert_eq!(status["forecast"]["dev_idle_seconds"], 10);
    assert_eq!(status["events"]["dev_expirations"], 1);
    assert_eq!(status["plan"]["target"], 0);
    // Both startup reservations fill the node. The original port and the
    // same instance ID are reusable with a fresh generation.
    op.change("group.scale", f.scale(2)).await;
    let reopened = f.node.poll(&host).await;
    let running = reopened["assignments"].as_array().unwrap();
    assert_eq!(running.len(), 2);
    assert!(
        running.iter().any(|a| a["id"] == drained["id"]
            && a["port"] == drained["port"]
            && a["generation"] == 2)
    );
}

#[tokio::test]
async fn placement_explains_three_nodes_and_checks_the_network_first() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    let cpu = FakeNode::register(&host, f.network, "compute").await;
    let memory = FakeNode::register(&host, f.network, "storage").await;
    for (node, cpu_millis, memory_mib) in [(&cpu, 200, 4096), (&memory, 1000, 384)] {
        op.change(
            "node.resources.set",
            json!({
                "network_id": f.network, "node_id": node.id,
                "capacity": {"cpu_millis": cpu_millis, "memory_mib": memory_mib},
                "headroom": {"cpu_millis": 0, "memory_mib": 0}
            }),
        )
        .await;
        node.inventory(&host, json!({})).await;
    }
    let mut cordon = f.node.reference();
    cordon["cordoned"] = json!(true);
    op.change("node.cordon", cordon).await;
    let input = f.scale(1);
    let blocked = async || {
        let plan = op.plan("group.scale", &input).await;
        op.apply("group.scale", input.clone(), &plan)
            .await
            .unwrap_err()
            .message
    };
    let message = blocked().await;
    assert!(message.starts_with("Placement blocked:"));
    for part in [
        "node \"compute\" has 200 thousandths of a CPU left",
        "node \"storage\" has 384 MiB of memory left",
        "node \"local\" is cordoned",
        "node.resources.set",
    ] {
        assert!(message.contains(part), "{message}");
    }
    op.change(
        "network.resources.set",
        json!({
            "network_id": f.network, "budget": {"cpu_millis": 1000, "memory_mib": 600},
            "headroom": {"cpu_millis": 0, "memory_mib": 128}
        }),
    )
    .await;
    let message = blocked().await;
    assert!(message.starts_with("Placement blocked: this network has 472 MiB of memory left"));
    assert!(message.contains("needs 512 MiB") && message.contains("network.resources.set"));
    assert!(!message.contains("node \""));
}

#[tokio::test]
async fn dev_placement_never_borrows_a_production_hosts_spare_budget() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":4}), "dev", 0).await;
    let op = host.operator();
    let mut input = json!({
        "network_id": f.network,"name":"session","environment":"dev","kind":"dev",
        "template_id": f.template["template_id"],"revision":1,"dev_idle_seconds":15
    });
    let session = op.change("group.create", input.clone()).await;
    assert_eq!(session["policy"], json!({"fixed":{"replicas":1}}));
    assert_eq!(session["dev_idle_seconds"], 15);
    input["name"] = json!("elsewhere");
    for name in ["staging", "production"] {
        op.change(
            "environment.create",
            json!({"network_id":f.network, "name":name}),
        )
        .await;
        input["environment"] = json!(name);
        assert_eq!(
            op.preview("group.create", input.clone())
                .await
                .unwrap_err()
                .field_paths(),
            ["environment"]
        );
    }
    let credential = TokenId::generate();
    let production = op
        .change(
            "node.register",
            json!({
                "network_id":f.network, "name":"main","credential_id":credential,
                "capacity":{"cpu_millis":4000,"memory_mib":4096},
                "ports":[{"first":23280,"last":23289}], "environment":"production"
            }),
        )
        .await;
    let prod = FakeNode {
        id: serde_json::from_value(production["id"].clone()).unwrap(),
        network: f.network,
        credential,
    };
    prod.inventory(&host, json!({})).await;
    f.node.inventory(&host, json!({})).await;
    let over = f.scale(2);
    let blocked = op.plan("group.scale", &over).await;
    for reason in ["memory", "environment"] {
        assert!(blocked.impact.warnings.iter().any(|w| w.contains(reason)));
    }
    assert_eq!(
        op.apply("group.scale", over, &blocked)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(prod.poll(&host).await["assignments"], json!([]));
    assert_eq!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let node = f.node.client(&host);
    node.denied("group.scale", f.scale(1)).await;
    node.denied(control::NODE_ASSIGNMENTS, prod.reference())
        .await;
}

#[tokio::test]
async fn calling_a_production_environment_dev_does_not_enable_development() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":4}), "dev", 0).await;
    let op = host.operator();
    let network = op
        .change(
            "network.create",
            json!({
                "name":"locked","budget":{"cpu_millis":1000,"memory_mib":1024}
            }),
        )
        .await["id"]
        .clone();
    op.change(
        "environment.create",
        json!({"network_id": network, "name": "dev", "production":true}),
    )
    .await;
    let template = op
        .change(
            "template.create",
            json!({"network_id":network,"name":"test"}),
        )
        .await;
    let mut revision = f.template;
    revision["network_id"] = network.clone();
    revision["template_id"] = template["id"].clone();
    revision["manifest"]["content_release"] = Value::Null;
    op.change("template.publish", revision).await;
    let bad = json!({
        "network_id": network,"name":"test","environment":"dev","kind":"dev",
        "template_id": template["id"],"revision":1,"policy":{"fixed":{"replicas":0}}
    });
    assert_eq!(
        op.preview("group.create", bad)
            .await
            .unwrap_err()
            .field_paths(),
        ["environment"]
    );
}

#[tokio::test]
async fn a_full_roster_must_fit_the_participant_limit() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let capacity = json!({"players":4,"matches":1,"custom":{"participants":1}});
    let f = Fixture::with_distro(&host, capacity, "arena").await;
    let op = host.operator();
    let mut input = json!({
        "network_id":f.network, "expected_revision":0,
        "policy":{"rooms":[{
            "group":f.group["group_id"], "host":"play.example",
            "minimum":2, "capacity":2, "shorten_at":2,
            "countdown_seconds":0, "short_seconds":0,
            "matchmaking":{"revision":1, "teams":2, "team_size":1,
                           "prepare_seconds":10, "round_seconds":120}
        }]}
    });
    let err = op
        .preview("queue.settings.set", input.clone())
        .await
        .unwrap_err();
    assert_eq!(err.field_paths(), ["policy"]);
    input["policy"]["rooms"][0]["matchmaking"]["teams"] = json!(1);
    input["policy"]["rooms"][0]["minimum"] = json!(1);
    op.preview("queue.settings.set", input).await.unwrap();
}

#[tokio::test]
async fn an_admission_queue_keeps_its_player_counter() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_capacity(&host, json!({"players":20,"custom":{"teams":4}})).await;
    cold(&host, &f).await;
    let op = host.operator();
    let mut replacement = policy(&f, 0);
    replacement["counter"]["unit"] = json!("teams");
    op.preview("group.scaling.set", replacement.clone())
        .await
        .unwrap();
    op.change(
        "queue.settings.set",
        json!({
            "network_id": f.network, "expected_revision":0,
            "policy":{"lobby":f.group["group_id"],"capacity":8}
        }),
    )
    .await;
    assert_eq!(
        op.preview("group.scaling.set", replacement)
            .await
            .unwrap_err()
            .field_paths(),
        ["counter.unit"]
    );
    assert_eq!(plan(&host, &f).await["forecast"]["unit"], "players");
}

#[tokio::test]
async fn queued_matches_get_another_arena_when_the_runtime_has_fewer_slots() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_distro(&host, json!({"players":20,"matches":8}), "arena").await;
    f.ready_replica(&host).await;
    let snapshot = f.node.poll(&host).await;
    let mut heartbeat = f.node.ready_heartbeat(&snapshot);
    let runtime = &mut heartbeat["instances"][0]["runtime"];
    runtime["capabilities"] = json!(["java", "velocity", atoll_control::ARENA_CAPABILITY]);
    let matches: Vec<_> = (1..=4)
        .map(|id| json!({"id":id,"map":"empty","revision":1,"state":"running","resets":0,"players":0}))
        .collect();
    runtime["arena"] = json!({"capacity":4, "matches":matches});
    f.node
        .client(&host)
        .change(control::NODE_HEARTBEAT, heartbeat)
        .await;
    let mut scaling = policy(&f, 0);
    scaling["counter"]["unit"] = json!("matches");
    host.operator().change("group.scaling.set", scaling).await;
    assert_eq!(plan(&host, &f).await["plan"]["target"], 1);
    demand(
        &host,
        &f,
        BTreeMap::from([(
            ReservationId::generate(),
            DemandTicket {
                unit: "matches".into(),
                units: 1,
                stage: DemandStage::Queued,
                expires_at: later(Timestamp::now(), 60),
            },
        )]),
    );
    let view = plan(&host, &f).await;
    assert_eq!(view["forecast"]["occupied"], 4);
    assert_eq!(view["forecast"]["queued"], 1);
    assert_eq!(view["plan"]["target"], 2);
    tick(&host, Timestamp::now());
    assert_eq!(plan(&host, &f).await["forecast"]["starting"], 1);
}

#[tokio::test]
async fn placement_drops_demand_that_expired_between_selection_and_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    cold(&host, &f).await;
    let expires_at = Timestamp::now();
    let selected_at = expires_at.checked_sub(Duration::from_millis(1)).unwrap();
    demand(
        &host,
        &f,
        BTreeMap::from([(
            ReservationId::generate(),
            DemandTicket {
                unit: "players".into(),
                units: 20,
                stage: DemandStage::Reserved,
                expires_at,
            },
        )]),
    );
    // The pass began with enough demand for one replica. By the time the
    // writer runs, the ticket is no longer a reason to start one.
    tick(&host, selected_at);
    assert_eq!(f.node.poll(&host).await["assignments"], json!([]));
}

#[tokio::test]
async fn reserved_party_wakes_an_empty_group_then_drains_after_continuous_idle() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    cold(&host, &f).await;
    demand(
        &host,
        &f,
        BTreeMap::from([(
            ReservationId::generate(),
            DemandTicket {
                unit: "players".into(),
                units: 20,
                stage: DemandStage::Reserved,
                expires_at: later(Timestamp::now(), 60),
            },
        )]),
    );
    let before = f.node.poll(&host).await;
    let status = plan(&host, &f).await;
    assert_eq!(status["forecast"]["reserved"], 20);
    assert_eq!(status["plan"]["target"], 1);
    assert_eq!(status["plan"]["actions"][0]["action"], "start");
    assert_eq!(status["plan"]["after"]["ready"], 0);
    assert_eq!(status["plan"]["incremental_monthly_cents"], 0);
    assert_eq!(status, plan(&host, &f).await);
    assert_eq!(before, f.node.poll(&host).await);
    tick(&host, Timestamp::now());
    assert_eq!(plan(&host, &f).await["forecast"]["starting"], 1);
    f.ready_replica(&host).await;
    demand(&host, &f, BTreeMap::new());
    let now = Timestamp::now();
    tick(&host, later(now, 5));
    assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    tick(&host, later(now, 11));
    let drained = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(drained["intent"], "drain");
    for phase in ["draining", "saving", "stopped"] {
        f.node.report(&host, drained, phase).await;
    }
    tick(&host, later(now, 12));
    assert_eq!(f.node.poll(&host).await["assignments"], json!([]));
    let final_plan = plan(&host, &f).await;
    assert_eq!(final_plan["events"]["drains"], 1);
    assert_eq!(final_plan["plan"]["target"], 0);
}

#[tokio::test]
async fn a_real_hold_replaces_its_ticket_and_refills_the_warm_pool_once() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    host.operator()
        .change("group.scaling.set", policy(&f, 1))
        .await;
    let member = host.login(f.network, "Visitor");
    let seats = admission::Authority::managed(host.store.clone(), f.network);
    let held = seats
        .reserve(
            OperationId::generate(),
            member,
            &RouteRequest::default(),
            &replica,
            true,
        )
        .unwrap();
    let now = Timestamp::now();
    demand(
        &host,
        &f,
        BTreeMap::from([(
            held.reservation,
            DemandTicket {
                unit: "players".into(),
                units: 1,
                stage: DemandStage::Queued,
                expires_at: later(now, 60),
            },
        )]),
    );
    let view = plan(&host, &f).await;
    assert_eq!(view["forecast"]["queued"], 0);
    assert_eq!(view["forecast"]["reserved"], 1);
    assert_eq!(view["forecast"]["warm_ready"], 0);
    assert_eq!(view["plan"]["target"], 2);
    let groups = host
        .operator()
        .read("group.list", json!({"network_id": f.network}))
        .await;
    assert_eq!(groups[0]["target"], 2);
    assert_eq!(groups[0]["policy"], policy(&f, 1)["policy"]);
    tick(&host, later(now, 12));
    tick(&host, later(now, 13));
    let snapshot = f.node.poll(&host).await;
    assert_eq!(snapshot["assignments"].as_array().unwrap().len(), 2);
    assert!(
        snapshot["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["intent"] == "run")
    );
    let mut down = f.scale(0);
    down["expires_at"] = json!(later(now, 20));
    host.operator().change("group.scale", down).await;
    assert_eq!(plan(&host, &f).await["plan"]["target"], 0);
    tick(&host, later(now, 15));
    assert!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["intent"] == "run")
    );
    tick(&host, later(now, 20));
    assert!(plan(&host, &f).await["manual"].is_null());
    seats.redeem(&held).unwrap();
    seats.confirm(&held, member.epoch).unwrap();
    let view = plan(&host, &f).await;
    assert_eq!(view["forecast"]["occupied"], 1);
    assert_eq!(view["forecast"]["reserved"], 0);
    assert_eq!(view["forecast"]["queued"], 0);
}

#[tokio::test]
async fn an_active_round_and_a_stale_sample_both_prevent_retirement() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    f.ready_replica(&host).await;
    host.operator()
        .change("group.scaling.set", policy(&f, 0))
        .await;
    let snapshot = f.node.poll(&host).await;
    let mut heartbeat = f.node.ready_heartbeat(&snapshot);
    heartbeat["instances"][0]["runtime"]["game_phase"] = json!("playing");
    f.node
        .client(&host)
        .change(control::NODE_HEARTBEAT, heartbeat)
        .await;
    let now = Timestamp::now();
    assert_eq!(plan(&host, &f).await["forecast"]["busy"], 1);
    for seconds in [15, 31, 300] {
        tick(&host, later(now, seconds));
        assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    }
}

#[tokio::test]
async fn a_stuck_boot_is_fenced_before_exactly_one_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    host.operator()
        .change("group.scaling.set", policy(&f, 1))
        .await;
    let now = Timestamp::now();
    let snapshot = f.node.poll(&host).await;
    let tail = host.store.read(|tx| tx.outbox_tail()).unwrap();
    for seconds in [30, 60, 90, 120, 150] {
        tick(&host, later(now, seconds));
        assert_eq!(tail, host.store.read(|tx| tx.outbox_tail()).unwrap());
    }
    assert_eq!(snapshot, f.node.poll(&host).await);
    tick(&host, later(now, 180));
    tick(&host, later(now, 181));
    let cancelled = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(cancelled["intent"], "stop");
    f.node.report(&host, cancelled, "stopped").await;
    tick(&host, later(now, 182));
    tick(&host, later(now, 183));
    let current = f.node.poll(&host).await;
    assert_eq!(current["assignments"].as_array().unwrap().len(), 1);
    assert_eq!(current["assignments"][0]["generation"], 2);
    assert_eq!(current["assignments"][0]["intent"], "run");
}

#[tokio::test]
async fn schedule_burst_bounds_and_counter_rounding_have_one_authority() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_capacity(
        &host,
        json!({"players":20,"matches":2,"exclusive_rounds":1}),
    )
    .await;
    let op = host.operator();
    let mut input = policy(&f, 0);
    let now = Timestamp::now();
    let start = later(now, 30);
    let end = later(now, 90);
    let window = json!({"start":start,"end":end,"minimum":2});
    input["counter"] = json!({"unit":"matches","schedule":[window,window]});
    assert_eq!(
        op.preview("group.scaling.set", input.clone())
            .await
            .unwrap_err()
            .field_paths(),
        ["counter.schedule"]
    );
    input["counter"]["schedule"] = json!([window]);
    input["counter"]["burst"] = json!(1);
    op.change("group.scaling.set", input.clone()).await;
    let ticket = DemandTicket {
        unit: "matches".into(),
        units: 1,
        stage: DemandStage::Queued,
        expires_at: start,
    };
    demand(
        &host,
        &f,
        BTreeMap::from([(ReservationId::generate(), ticket.clone())]),
    );
    assert_eq!(plan(&host, &f).await["plan"]["target"], 1);
    demand(
        &host,
        &f,
        (0..7)
            .map(|_| (ReservationId::generate(), ticket.clone()))
            .collect(),
    );
    assert_eq!(plan(&host, &f).await["plan"]["target"], 2);
    tick(&host, start);
    assert_eq!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    input["policy"] = json!({"fixed":{"replicas":1}});
    assert_eq!(
        op.preview("group.scaling.set", input)
            .await
            .unwrap_err()
            .field_paths(),
        ["counter"]
    );
    let mut over = f.scale(3);
    over["expires_at"] = json!(end);
    assert_eq!(
        op.preview("group.scale", over)
            .await
            .unwrap_err()
            .field_paths(),
        ["replicas"]
    );
    let viewer = host.client(Principal::new("viewer", ["network.read"]));
    viewer.denied("group.scaling.set", policy(&f, 0)).await;
}

#[tokio::test]
async fn writable_drains_wait_for_a_checkpoint_and_failed_saves_block_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let mut f = Fixture::create(&host).await;
    cold(&host, &f).await;
    let op = host.operator();
    let mut writable = f.template.clone();
    writable["manifest"]["distro"] = json!("build");
    writable["manifest"]["world"] = json!("writable");
    writable["manifest"]["content_release"] = Value::Null;
    let revision = op.change("template.publish", writable).await;
    let created = op
        .change(
            "group.create",
            json!({
                "network_id": f.network,"name":"builder","environment":"dev","kind":"build",
                "template_id":f.template["template_id"],"revision":revision["revision"]
            }),
        )
        .await;
    assert_eq!(
        created["policy"],
        json!({"ready_buffer":{"ready":0,"max":1}})
    );
    f.group["group_id"] = created["id"].clone();
    let mut start = policy(&f, 1);
    start["policy"]["ready_buffer"]["max"] = json!(1);
    op.change("group.scaling.set", start.clone()).await;
    f.ready_replica(&host).await;
    let mut down = start.clone();
    down["policy"]["ready_buffer"]["ready"] = json!(0);
    op.change("group.scaling.set", down).await;
    tick(&host, later(Timestamp::now(), 12));
    let assignment = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(assignment["intent"], "drain");
    for phase in ["draining", "saving"] {
        f.node.report(&host, assignment, phase).await;
    }
    op.change("group.scaling.set", start).await;
    tick(&host, Timestamp::now());
    assert_eq!(
        f.node.poll(&host).await["assignments"][0]["phase"],
        "saving"
    );
    let mut failed = f.node.observation(assignment, "failed");
    failed["outcome"] = json!("save_failed");
    f.node
        .client(&host)
        .change(control::NODE_REPORT, failed)
        .await;
    let status = plan(&host, &f).await;
    assert!(status["plan"]["blocked"].to_string().contains("checkpoint"));
    assert_eq!(run_once(&host.store, Timestamp::now()).unwrap().len(), 1);
    assert_eq!(f.node.poll(&host).await["assignments"], json!([]));
}

#[tokio::test]
async fn empty_and_pending_matches_keep_their_arena_until_close() {
    protect_round("arena").await;
}

#[tokio::test]
async fn an_explicit_scale_down_closes_an_empty_dev_session_at_once() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_distro(&host, json!({"players": 4}), "dev").await;
    let op = host.operator();
    // A session that still starts has nobody to wait for either.
    op.change("group.scale", f.scale(0)).await;
    let cancelled = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(cancelled["intent"], "stop");
    f.node.report(&host, cancelled, "stopped").await;

    op.change("group.scale", f.scale(1)).await;
    f.ready_replica(&host).await;
    // A temporary target follows the idle window, like automatic scaling.
    let mut temporary = f.scale(0);
    temporary["expires_at"] = json!(later(Timestamp::now(), 600));
    op.change("group.scale", temporary).await;
    assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    op.change("group.scale", f.scale(0)).await;
    let drained = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(drained["intent"], "drain");
}

#[tokio::test]
async fn dev_scale_down_preserves_pending_and_occupied_matches() {
    protect_round("dev").await;
}

async fn protect_round(distro: &str) {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_distro(&host, json!({"players":20,"matches":1}), distro).await;
    f.ready_replica(&host).await;
    let op = host.operator();
    let mut scaling = policy(&f, 0);
    scaling["counter"]["unit"] = json!("matches");
    let snapshot = f.node.poll(&host).await;
    let a = &snapshot["assignments"][0];
    let mut input = f.group.clone();
    input["instance_id"] = a["id"].clone();
    input["generation"] = a["generation"].clone();
    let create = "arena.match.create";
    let close = "arena.match.close";
    for operation in [create, close, "arena.match.reset"] {
        assert!(host.registry.mcp_allowed(operation));
    }
    let reader = host.client(Principal::new("reader", ["network.read"]));
    reader.denied(create, input.clone()).await;
    let mut outside = Principal::new("operator", ["network.scale"]);
    outside.scope = format!("network:{}", NetworkId::generate());
    host.client(outside).denied(create, input.clone()).await;
    let report = |snapshot: &Value, matches: Value, ack: Option<u64>| {
        let mut heartbeat = f.node.ready_heartbeat(snapshot);
        let runtime = &mut heartbeat["instances"][0]["runtime"];
        runtime["capabilities"] = json!(["java", "velocity", atoll_control::ARENA_CAPABILITY]);
        runtime["arena"] = json!({
            "capacity":2, "matches":matches,
            "last_command":ack.map(|sequence| json!({"sequence":sequence, "match_id":7}))
        });
        heartbeat
    };
    let node = f.node.client(&host);
    node.change(control::NODE_HEARTBEAT, report(&snapshot, json!([]), None))
        .await;
    let command = op.change(create, input.clone()).await;
    let pending = f.node.poll(&host).await;
    assert_eq!(pending["assignments"][0]["arena_command"], command);
    assert_eq!(command["sequence"], 1);
    // Even an explicit count reduction cannot evict this pending round.
    op.change("group.scale", f.scale(0)).await;
    assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    if distro == "dev" {
        op.change("group.scale", f.scale(1)).await;
        let current = f.node.poll(&host).await;
        let mut occupied = report(
            &current,
            json!([{
                "id":7,"map":"empty","revision":1,"state":"running","resets":0,"players":1
            }]),
            Some(1),
        );
        let runtime = &mut occupied["instances"][0]["runtime"];
        runtime["connections"] = json!(1);
        runtime["participants"] = json!(1);
        runtime["metrics"]["players"] = json!(1);
        runtime["metrics"]["participants"] = json!(1);
        node.change(control::NODE_HEARTBEAT, occupied).await;
        op.change("group.scale", f.scale(0)).await;
        assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
        return;
    }
    op.change("group.scaling.set", scaling).await;
    // One in-flight operation and an old, empty runtime report.
    assert_eq!(
        op.preview(create, input.clone()).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    let now = Timestamp::now();
    for state in [None, Some(1)] {
        if let Some(seq) = state {
            node.change(
                control::NODE_HEARTBEAT,
                report(
                    &pending,
                    json!([{
                        "id":7,"map":"empty","revision":1,"state":"ready","resets":0,"players":0
                    }]),
                    Some(seq),
                ),
            )
            .await;
        }
        let status = plan(&host, &f).await;
        assert_eq!(status["forecast"]["busy"], 1);
        assert_eq!(status["forecast"]["occupied"], 1);
        tick(&host, later(now, 15));
        assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    }
    // Runtime has an extra slot but published capacity is already full.
    assert_eq!(
        op.preview(create, input.clone()).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    input["match_id"] = json!(8);
    assert_eq!(
        op.preview(close, input.clone()).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    input["match_id"] = json!(7);
    let command = op.change(close, input.clone()).await;
    assert_eq!(command["sequence"], 2);
    let closing = f.node.poll(&host).await;
    node.change(
        control::NODE_HEARTBEAT,
        report(&closing, json!([]), Some(2)),
    )
    .await;
    let now = Timestamp::now();
    tick(&host, later(now, 5));
    assert_eq!(f.node.poll(&host).await["assignments"][0]["intent"], "run");
    tick(&host, later(now, 11));
    let drained = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(drained["intent"], "drain");
    assert!(drained.get("arena_command").is_none());
}

#[tokio::test]
async fn managed_limbo_wakes_an_empty_lobby_and_never_duplicates_a_real_hold() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    cold(&host, &f).await;
    let op = host.operator();
    let scope = json!({"network_id": f.network});
    let settings = op.read("queue.settings.get", scope.clone()).await;
    let policy = json!({
        "network_id": f.network, "expected_revision":settings["revision"],
        "policy":{"lobby":f.group["group_id"],"capacity":8}
    });
    let updated = op.change("queue.settings.set", policy.clone()).await;
    assert_eq!(updated["revision"], 1);
    assert_eq!(op.read("queue.settings.get", scope.clone()).await, updated);
    assert!(op.preview("queue.settings.set", policy).await.is_err());
    f.node
        .client(&host)
        .denied("queue.inspect", scope.clone())
        .await;

    let member = host.login(f.network, "Visitor");
    let seats = admission::Authority::managed(host.store.clone(), f.network);
    let stale = Member {
        epoch: atoll_types::players::SessionEpoch::generate(),
        ..member
    };
    assert!(matches!(
        seats.enqueue(stale, "", &[]),
        Err(SeatError::Ineligible)
    ));
    let key = seats.enqueue(member, "", &[]).unwrap();
    assert_eq!(plan(&host, &f).await["plan"]["target"], 0);
    assert!(seats.queue_position(key, true).unwrap().may_try);
    let view = op.read("queue.inspect", scope.clone()).await;
    assert_eq!(view["queued"], 1);
    assert!(!view.to_string().contains(&member.player.to_string()));
    assert!(!view.to_string().contains(&member.epoch.to_string()));
    let before = plan(&host, &f).await;
    assert_eq!(before["forecast"]["queued"], 1);
    assert_eq!(before["plan"]["target"], 1);
    tick(&host, Timestamp::now());
    let replica = f.ready_replica(&host).await;
    let hold = seats
        .reserve(
            OperationId::generate(),
            member,
            &RouteRequest::default(),
            &replica,
            true,
        )
        .unwrap();
    let connecting = plan(&host, &f).await;
    assert_eq!(connecting["forecast"]["queued"], 0);
    assert_eq!(connecting["forecast"]["reserved"], 1);
    assert_eq!(
        op.read("queue.inspect", scope.clone()).await["connecting"],
        1
    );
    seats.release(&hold).unwrap();
    assert_eq!(plan(&host, &f).await["forecast"]["queued"], 1);

    let restarted = admission::Authority::managed(host.store.clone(), f.network);
    restarted.recover_local_edge().unwrap();
    assert_eq!(op.read("queue.inspect", scope.clone()).await["retained"], 1);
    assert_eq!(plan(&host, &f).await["forecast"]["queued"], 0);
    let restored = restarted.enqueue(member, "", &[]).unwrap();
    seats.leave_queue(key, false).unwrap();
    let after = op.read("queue.inspect", scope.clone()).await;
    assert_eq!(view["tickets"][0]["ticket"], after["tickets"][0]["ticket"]);
    restarted.leave_queue(restored, false).unwrap();
    assert_eq!(op.read("queue.inspect", scope).await["tickets"], json!([]));
}
