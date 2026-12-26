use std::time::Duration;

use atoll_control::{Boundary, Change, FinishCanary, RUNTIME_LEASE, scaling::run_once};

use super::*;

const START: &str = "group.deploy.begin";
const PROMOTE: &str = "group.deploy.promote";
const CANCEL: &str = "group.deploy.cancel";

async fn setup(host: &Host) -> (Fixture, Value) {
    let f = Fixture::create(host).await;
    f.ready_replica(host).await;
    let mut next = f.template.clone();
    next["manifest"]["configuration"] = json!(host.store.blobs().put(b"revision2").unwrap());
    assert_eq!(
        host.operator().change("template.publish", next).await["revision"],
        2
    );
    let mut input = f.group.clone();
    input["expected_revision"] = json!(1);
    input["revision"] = json!(2);
    input["limits"] = json!({
        "max_startup_seconds":120, "max_tick_ns":50_000_000,
        "max_rss_bytes":1_048_576, "min_tps_milli":18_000
    });
    (f, input)
}

fn decision(f: &Fixture, group: &Value) -> Value {
    let mut input = f.group.clone();
    input["candidate"] = group["canary"]["candidate"].clone();
    input["generation"] = group["canary"]["generation"].clone();
    input
}

async fn ready(host: &Host, f: &Fixture, input: &Value) -> Value {
    let assignments = f.node.poll(host).await;
    let candidate = assignments["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == input["candidate"])
        .unwrap();
    for phase in ["preparing", "starting", "ready"] {
        f.node.report(host, candidate, phase).await;
    }
    let snapshot = f.node.poll(host).await;
    let mut sample = f.node.ready_heartbeat(&snapshot);
    let mut rows = Vec::new();
    for a in snapshot["assignments"].as_array().unwrap() {
        let single = json!({"generation":snapshot["generation"],"assignments":[a]});
        let mut row = f.node.ready_heartbeat(&single)["instances"][0].clone();
        row["runtime"]["metrics"]["tick_ns"] = json!(100_000);
        rows.push(row);
    }
    sample["instances"] = json!(rows);
    f.node
        .client(host)
        .change(control::NODE_HEARTBEAT, sample.clone())
        .await;
    sample
}

async fn serving(host: &Host, f: &Fixture, revision: u64) -> Replica {
    let list: Vec<Instance> =
        serde_json::from_value(host.operator().read("instance.list", f.group.clone()).await)
            .unwrap();
    let ready: Vec<_> = list
        .iter()
        .filter(|i| i.routing_replica(Timestamp::now()).ready)
        .collect();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].assignment.revision, revision);
    for i in list.iter().filter(|i| i.canary) {
        assert!(i.routing_replica(Timestamp::now()).blocked);
        assert!(i.serving_runtime(Timestamp::now()).is_none());
    }
    ready[0].routing_replica(Timestamp::now())
}

#[tokio::test]
async fn promotion_reviews_the_candidate_grants_again_but_cancellation_needs_none() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, mut begin) = setup(&host).await;
    let admin = super::secrets::manager(&host);
    let mut revision = f.template.clone();
    revision["manifest"]["secrets"] = json!(["database"]);
    begin["revision"] = admin.change("template.publish", revision).await["revision"].clone();
    let mut sample = f.node.ready_heartbeat(&f.node.poll(&host).await);
    sample["service_secrets"] = json!(true);
    f.node
        .client(&host)
        .change(control::NODE_HEARTBEAT, sample)
        .await;
    let group = admin.change(START, begin).await;
    let finish = decision(&f, &group);
    ready(&host, &f, &finish).await;
    host.operator().denied(PROMOTE, finish.clone()).await;
    let plan = admin.plan(PROMOTE, &finish).await;
    assert_eq!(plan.impact.changes["secrets"], json!(["database"]));
    let cancelled = host.operator().change(CANCEL, finish).await;
    assert_eq!(cancelled["revision"], 1);
    assert!(cancelled["canary"].is_null());
}

#[tokio::test]
async fn candidate_isolated_across_restart_and_scale_then_promoted_and_reversed() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, begin) = setup(&host).await;
    let original = serving(&host, &f, 1).await;
    let op = host.operator();
    let preview = op.plan(START, &begin).await;
    assert_eq!(preview.impact.changes["actions"][0]["revision"], 2);
    assert_eq!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let group = op.apply(START, begin.clone(), &preview).await.unwrap();
    assert_eq!(group["revision"], 1);
    let finish = decision(&f, &group);
    assert!(op.preview(PROMOTE, finish.clone()).await.is_err());
    ready(&host, &f, &finish).await;
    assert_eq!(serving(&host, &f, 1).await.replica, original.replica);
    drop(op);
    drop(host);

    let host = Host::open(&dir);
    let op = host.operator();
    assert_eq!(op.read("group.get", f.group.clone()).await, group);
    let status = op.read("group.scaling.plan", f.group.clone()).await;
    assert_eq!(status["plan"]["actions"], json!([]));
    assert!(
        status["plan"]["blocked"][0]
            .as_str()
            .unwrap()
            .contains("canary")
    );
    assert_eq!(serving(&host, &f, 1).await.replica, original.replica);
    for (name, input) in [
        ("group.scale", f.scale(0)),
        ("group.reconcile", f.group.clone()),
        (START, begin.clone()),
        (
            "instance.drain",
            json!({
                "network_id":f.network,"group_id":f.group["group_id"],
                "instance_id":original.replica,"generation":original.generation
            }),
        ),
    ] {
        assert_eq!(
            op.preview(name, input).await.unwrap_err().code,
            ErrorCode::Conflict
        );
    }
    let future = Timestamp::now()
        .checked_add(Duration::from_secs(360))
        .unwrap();
    assert!(run_once(&host.store, future).unwrap().is_empty());
    assert_eq!(serving(&host, &f, 1).await.replica, original.replica);
    let prior = op.plan(PROMOTE, &finish).await;
    assert_eq!(
        prior.impact.changes["before"]["ready_capacity"]["players"],
        20
    );
    assert_eq!(
        prior.impact.changes["after"]["ready_capacity"]["players"],
        20
    );
    let promoted = op.apply(PROMOTE, finish.clone(), &prior).await.unwrap();
    assert_eq!(promoted["revision"], 2);
    assert!(promoted["canary"].is_null());
    assert!(op.preview(CANCEL, finish).await.is_err());
    let live = serving(&host, &f, 2).await;
    assert_ne!(live.replica, original.replica);
    let poll = f.node.poll(&host).await;
    let old = poll["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == original.replica)
        .unwrap();
    assert_eq!(old["intent"], "drain");
    assert_eq!(old["revision"], 1);
    let mut reverse = begin.clone();
    reverse["expected_revision"] = json!(2);
    reverse["revision"] = json!(1);
    assert!(op.preview(START, reverse.clone()).await.is_err());
    for phase in ["draining", "stopped"] {
        f.node.report(&host, old, phase).await;
    }
    let trial = op.change(START, reverse).await;
    let back = decision(&f, &trial);
    assert_eq!(back["candidate"], original.replica);
    assert_eq!(back["generation"], original.generation + 1);
    ready(&host, &f, &back).await;
    op.change(PROMOTE, back).await;
    assert_eq!(serving(&host, &f, 1).await.replica, original.replica);
}

#[tokio::test]
async fn a_regression_stays_halted_and_cancellation_preserves_the_original_lobby() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, begin) = setup(&host).await;
    let op = host.operator();
    let group = op.change(START, begin).await;
    let finish = decision(&f, &group);
    let good = ready(&host, &f, &finish).await;
    let stale = op.plan(PROMOTE, &finish).await;
    let mut bad = good.clone();
    let candidate = bad["instances"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["instance_id"] == finish["candidate"])
        .unwrap();
    candidate["runtime"]["metrics"]["tick_ns"] = json!(50_000_001);
    let node = f.node.client(&host);
    node.change(control::NODE_HEARTBEAT, bad).await;
    node.change(control::NODE_HEARTBEAT, good).await;
    assert_eq!(
        op.read("group.get", f.group.clone()).await["canary"]["halted"],
        "tick"
    );
    assert!(op.apply(PROMOTE, finish.clone(), &stale).await.is_err());
    assert!(op.preview(PROMOTE, finish.clone()).await.is_err());
    let cancelled = op.change(CANCEL, finish.clone()).await;
    assert_eq!(cancelled["revision"], 1);
    let poll = f.node.poll(&host).await;
    for a in poll["assignments"].as_array().unwrap() {
        assert_eq!(
            a["intent"],
            if a["id"] == finish["candidate"] {
                "stop"
            } else {
                "run"
            }
        );
    }
    serving(&host, &f, 1).await;
}

#[tokio::test]
async fn promotion_rechecks_seats_live_occupancy_and_freshness_inside_the_writer() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, begin) = setup(&host).await;
    let op = host.operator();
    let group = op.change(START, begin).await;
    let finish = decision(&f, &group);
    let good = ready(&host, &f, &finish).await;
    let original = serving(&host, &f, 1).await;
    let plan = op.plan(PROMOTE, &finish).await;
    let seats = admission::Authority::managed(host.store.clone(), f.network);
    let member = host.login(f.network, "Visitor");
    let held = seats
        .reserve(
            OperationId::generate(),
            member,
            &RouteRequest::default(),
            &original,
            true,
        )
        .unwrap();
    assert_eq!(
        op.apply(PROMOTE, finish.clone(), &plan)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    seats.release(&held).unwrap();

    let node = f.node.client(&host);
    for connections in [json!(1), Value::Null] {
        let mut sample = good.clone();
        let row = sample["instances"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["instance_id"] == original.replica)
            .unwrap();
        row["runtime"]["connections"] = connections.clone();
        row["runtime"]["metrics"]["players"] = json!(connections.as_u64().unwrap_or_default());
        node.change(control::NODE_HEARTBEAT, sample).await;
        assert!(op.preview(PROMOTE, finish.clone()).await.is_err());
    }
    let mut occupied = good.clone();
    let row = occupied["instances"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["instance_id"] == finish["candidate"])
        .unwrap();
    row["runtime"]["connections"] = json!(1);
    row["runtime"]["metrics"]["players"] = json!(1);
    node.change(control::NODE_HEARTBEAT, occupied).await;
    assert!(op.preview(CANCEL, finish.clone()).await.is_err());
    node.change(control::NODE_HEARTBEAT, good).await;
    let promotion: FinishCanary<true> = serde_json::from_value(finish).unwrap();
    let expired = Timestamp::now().checked_add(RUNTIME_LEASE).unwrap();
    host.store
        .read(|tx| {
            assert!(
                promotion
                    .preview(tx, &host.store, Boundary::Installation, expired)
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
    serving(&host, &f, 1).await;
}

#[tokio::test]
async fn canary_needs_authority_compatible_capacity_and_surge_resources() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, mut begin) = setup(&host).await;
    let op = host.operator();
    host.client(Principal::new("reader", ["network.read", "network.scale"]))
        .denied(START, begin.clone())
        .await;
    let mut outside = Principal::new("operator", ["network.write"]);
    outside.scope = format!("group:{}", f.group["group_id"].as_str().unwrap());
    host.client(outside).denied(START, begin.clone()).await;
    let mut larger = f.template.clone();
    larger["manifest"]["capacity"]["players"] = json!(21);
    op.change("template.publish", larger).await;
    begin["revision"] = json!(3);
    assert_eq!(
        op.preview(START, begin.clone()).await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let mut costly = f.template.clone();
    costly["manifest"]["resources"]["startup"]["memory_mib"] = json!(900);
    op.change("template.publish", costly).await;
    begin["revision"] = json!(4);
    let plan = op.plan(START, &begin).await;
    assert!(plan.impact.warnings[0].contains("memory"));
    assert!(op.apply(START, begin, &plan).await.is_err());
    assert_eq!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    serving(&host, &f, 1).await;
}

#[tokio::test]
async fn a_failed_canary_cannot_restart_or_poison_the_next_trial() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, begin) = setup(&host).await;
    let op = host.operator();
    let trial = op.change(START, begin.clone()).await;
    let original = decision(&f, &trial);
    let snapshot = f.node.poll(&host).await;
    let candidate = snapshot["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == original["candidate"])
        .unwrap();
    let mut failed = f.node.observation(candidate, "failed");
    failed["restart"] = json!(true);
    let node = f.node.client(&host);
    let plan = node.plan(control::NODE_REPORT, &failed).await;
    assert!(plan.impact.changes["replacement"].is_null());
    node.apply(control::NODE_REPORT, failed, &plan)
        .await
        .unwrap();
    assert!(op.read("group.get", f.group.clone()).await["canary"].is_null());
    serving(&host, &f, 1).await;
    let again = op.change(START, begin).await;
    assert_eq!(again["canary"]["generation"], 2);
    assert!(op.preview(CANCEL, original).await.is_err());
}

#[tokio::test]
async fn incumbent_failure_withdraws_candidate_and_restarts_only_the_original_pin() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, begin) = setup(&host).await;
    let op = host.operator();
    let group = op.change(START, begin.clone()).await;
    let decision = decision(&f, &group);
    ready(&host, &f, &decision).await;
    let snapshot = f.node.poll(&host).await;
    let old = snapshot["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["revision"] == 1)
        .unwrap();
    let mut failed = f.node.observation(old, "failed");
    failed["restart"] = json!(true);
    f.node
        .client(&host)
        .change(control::NODE_REPORT, failed)
        .await;

    let after = op.read("group.get", f.group.clone()).await;
    assert!(after["canary"].is_null());
    assert_eq!(after["revision"], 1);
    assert!(op.preview(PROMOTE, decision).await.is_err());
    let snapshot = f.node.poll(&host).await;
    let mut withdrawn = None;
    for a in snapshot["assignments"].as_array().unwrap() {
        if a["id"] == old["id"] {
            assert_eq!(a["generation"], 2);
            assert_eq!(a["intent"], "run");
            assert_eq!(a["revision"], 1);
        } else {
            assert_eq!(a["revision"], 2);
            assert_eq!(a["intent"], "stop");
            withdrawn = Some(a);
        }
    }
    let list: Vec<Instance> =
        serde_json::from_value(op.read("instance.list", f.group.clone()).await).unwrap();
    assert!(
        list.iter()
            .all(|i| !i.routing_replica(Timestamp::now()).ready)
    );
    f.node.report(&host, withdrawn.unwrap(), "stopped").await;
    op.change("group.reconcile", f.group.clone()).await;
    assert_eq!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn local_shutdown_drains_the_isolated_lifetime_first_and_reopens_only_the_old_revision() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, begin) = setup(&host).await;
    let op = host.operator();
    let group = op.change(START, begin).await;
    ready(&host, &f, &decision(&f, &group)).await;
    let poll = f.node.poll(&host).await;
    let mut active = poll["assignments"].as_array().unwrap().clone();
    active.sort_by_key(|a| a["revision"].as_u64().unwrap());
    for a in active.iter().rev() {
        let mut drain = f.group.clone();
        drain["instance_id"] = a["id"].clone();
        drain["generation"] = a["generation"].clone();
        op.change("instance.drain", drain).await;
        for phase in ["draining", "stopped"] {
            f.node.report(&host, a, phase).await;
        }
    }
    assert!(op.read("group.get", f.group.clone()).await["canary"].is_null());
    op.change("group.reconcile", f.group.clone()).await;
    let after = f.node.poll(&host).await;
    assert_eq!(after["assignments"].as_array().unwrap().len(), 1);
    assert_eq!(after["assignments"][0]["revision"], 1);
    assert_eq!(after["assignments"][0]["intent"], "run");
}
