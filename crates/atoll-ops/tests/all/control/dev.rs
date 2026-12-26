use super::*;

fn developer(host: &Host) -> Client<'_> {
    host.client(Principal::new("tester", ["dev.debug"]).authenticated(
        PrincipalKind::Staff,
        TokenId::generate(),
        TestAuthority,
    ))
}

fn target(f: &Fixture, snapshot: &Value) -> Value {
    let a = &snapshot["assignments"][0];
    let mut input = f.group.clone();
    input["instance_id"] = a["id"].clone();
    input["generation"] = a["generation"].clone();
    input
}

#[tokio::test]
async fn debug_grant_does_not_expose_an_ordinary_server() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    f.ready_replica(&host).await;
    let snapshot = f.node.poll(&host).await;
    let developer = developer(&host);
    let target = target(&f, &snapshot);
    developer.denied("dev.profile.get", target.clone()).await;
    developer.denied("dev.profile.stop", target.clone()).await;
    let mut input = target.clone();
    input["seconds"] = json!(5);
    developer.denied("dev.profile.start", input).await;
    let mut input = target;
    input["connection"] = json!(17);
    input["enabled"] = json!(true);
    developer.denied("dev.overlay.set", input).await;
    let mut sample = f.node.ready_heartbeat(&snapshot);
    sample["instances"][0]["runtime"]["dev"] = json!({"sequence":0, "accepted":false});
    let refusal = f
        .node
        .client(&host)
        .preview(control::NODE_HEARTBEAT, sample)
        .await
        .unwrap_err();
    assert_eq!(refusal.code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn dev_overlay_forgets_the_acknowledged_connection_and_rejects_an_old_login() {
    const DESIRED: Table<NetworkId, Value> = Table::new("control.desired", 1);
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_distro(&host, json!({"players": 4}), "dev").await;
    f.ready_replica(&host).await;
    let snapshot = f.node.poll(&host).await;
    let target = target(&f, &snapshot);
    let sample = |snapshot: &Value, seq: u64, viewer: i32| {
        let mut sample = f.node.ready_heartbeat(snapshot);
        let runtime = &mut sample["instances"][0]["runtime"];
        runtime["capabilities"] = json!(["java", "velocity", "dev_debug"]);
        runtime["connections"] = json!(1);
        runtime["metrics"]["players"] = json!(1);
        runtime["dev"] = json!({"sequence":seq, "accepted":false, "viewers":[viewer]});
        sample
    };
    let node = f.node.client(&host);
    let staff = developer(&host);
    node.change(control::NODE_HEARTBEAT, sample(&snapshot, 0, 71))
        .await;
    assert_eq!(
        staff.read("dev.profile.get", target.clone()).await["viewers"],
        json!([71])
    );
    let mut input = target.clone();
    input["connection"] = json!(71);
    input["enabled"] = json!(true);
    let sent = staff.change("dev.overlay.set", input.clone()).await;
    let pending = f.node.poll(&host).await;
    assert_eq!(pending["assignments"][0]["dev_command"], sent);
    // Delivery lost the race to a reconnect. A refusal also clears the command.
    node.change(control::NODE_HEARTBEAT, sample(&pending, 1, 72))
        .await;
    assert!(f.node.poll(&host).await["assignments"][0]["dev_command"].is_null());
    let desired = host
        .store
        .read(|tx| tx.get(DESIRED, &f.network))
        .unwrap()
        .unwrap()
        .value;
    assert_eq!(
        desired["dev_commands"][target["instance_id"].as_str().unwrap()],
        json!({"generation":target["generation"],"sequence":1})
    );
    assert_eq!(
        staff
            .preview("dev.overlay.set", input.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    input["connection"] = json!(72);
    assert_eq!(staff.change("dev.overlay.set", input).await["sequence"], 2);
}

#[tokio::test]
async fn dev_commands_wait_for_the_right_receipt_and_only_debug_can_fetch_profiles() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_distro(&host, json!({"players": 4}), "dev").await;
    f.ready_replica(&host).await;
    let snapshot = f.node.poll(&host).await;
    let target = target(&f, &snapshot);
    let report = |snapshot: &Value, seq: u64| {
        let mut sample = f.node.ready_heartbeat(snapshot);
        let runtime = &mut sample["instances"][0]["runtime"];
        runtime["capabilities"] = json!(["java", "velocity", "dev_debug"]);
        runtime["dev"] = json!({"sequence": seq, "accepted": seq > 0});
        sample
    };
    let node = f.node.client(&host);
    node.change(control::NODE_HEARTBEAT, report(&snapshot, 0))
        .await;
    let developer = developer(&host);
    let operator = host.operator();
    operator.denied("dev.profile.get", target.clone()).await;
    let mut start = target.clone();
    for seconds in [0, 61] {
        start["seconds"] = json!(seconds);
        assert_eq!(
            developer
                .preview("dev.profile.start", start.clone())
                .await
                .unwrap_err()
                .field_paths(),
            ["seconds"]
        );
    }
    start["seconds"] = json!(4);
    operator.denied("dev.profile.start", start.clone()).await;
    let mut stale = start.clone();
    stale["generation"] = json!(2);
    assert_eq!(
        developer
            .preview("dev.profile.start", stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let plan = developer.plan("dev.profile.start", &start).await;
    assert!(f.node.poll(&host).await["assignments"][0]["dev_command"].is_null());
    let receipt = developer
        .apply("dev.profile.start", start, &plan)
        .await
        .unwrap();
    let snapshot = f.node.poll(&host).await;
    assert_eq!(receipt, snapshot["assignments"][0]["dev_command"]);
    assert_eq!(receipt["sequence"], 1);
    assert_eq!(
        developer
            .preview("dev.profile.stop", target.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let mut active = report(&snapshot, 1);
    let profile = json!({"active":true, "ticks":3, "missed":0, "mean_ns":20, "max_ns":25,
        "systems":[{"name":"players", "mean_ns":5, "max_ns":7}]});
    active["instances"][0]["runtime"]["dev"]["profile"] = profile.clone();
    node.change(control::NODE_HEARTBEAT, active).await;
    assert_eq!(
        developer.read("dev.profile.get", target.clone()).await["profile"],
        profile
    );
    let instances = operator.read("instance.list", f.group.clone()).await;
    assert!(instances[0]["runtime"]["dev"]["profile"].is_null());
    let health = operator.read("node.health", f.node.reference()).await;
    assert!(
        health
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["heartbeat"]["instances"][0]["runtime"]["dev"]["profile"].is_null())
    );
    assert_eq!(
        developer.change("dev.profile.stop", target).await["sequence"],
        2
    );
}
