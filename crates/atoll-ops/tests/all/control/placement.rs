use atoll_control::{Boundary, Change, RUNTIME_LEASE, ScaleGroup};

use super::*;

impl FakeNode {
    pub(super) async fn inventory(&self, host: &Host, fields: Value) -> Timestamp {
        let mut sample = json!({
            "network_id": self.network, "node_id": self.id,
            "generation": self.poll(host).await["generation"], "architecture": "aarch64",
            "labels": ["ssd","rack=a"], "logical_cpus": 4,
            "total_memory_bytes": 4_000_000_000_u64, "available_memory_bytes": 2_000_000_000,
            "available_disk_bytes": 10000, "network_mbps": 1000, "cpu_millis": 200,
            "cached_digests": [], "instances": []
        });
        for (k, v) in fields.as_object().unwrap() {
            sample[k] = v.clone();
        }
        serde_json::from_value(
            self.client(host)
                .change(control::NODE_HEARTBEAT, sample)
                .await,
        )
        .unwrap()
    }
}

fn create(f: &Fixture, name: &str, replicas: u32) -> Value {
    json!({
        "network_id": f.network,"name":name,"environment":"dev","kind":"lobby",
        "template_id":f.template["template_id"],"revision":1,
        "policy":{"fixed":{"replicas":replicas}}
    })
}

#[tokio::test]
async fn a_busy_port_can_move_only_to_an_unused_port_of_the_same_node() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    let mut ports = f.node.reference();
    ports["ports"] = json!([{"first":24580,"last":24583}]);
    op.change("node.ports.set", ports).await;
    op.change("group.scale", f.scale(1)).await;
    let first = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(first["port"], 24580);
    let node = f.node.client(&host);
    let request = |port| {
        let mut input = f.node.observation(first, "preparing");
        input["reason"] = json!(atoll_control::Report::busy_port(port));
        input
    };
    let stale = node.plan(control::NODE_REPORT, &request(24581)).await;
    // A sibling reserves the proposed port before the report commits.
    op.change("group.scale", f.scale(2)).await;
    assert_eq!(
        node.apply(control::NODE_REPORT, request(24581), &stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    for port in [24581, 24584] {
        assert!(
            node.preview(control::NODE_REPORT, request(port))
                .await
                .is_err()
        );
    }
    node.change(control::NODE_REPORT, request(24582)).await;
    let snapshot = f.node.poll(&host).await;
    let assigned = |snapshot: &Value| {
        snapshot["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == first["id"])
            .unwrap()
            .clone()
    };
    let changed = assigned(&snapshot);
    assert_eq!(changed["port"], 24582);
    assert_eq!(changed["generation"], first["generation"]);
    assert_eq!(changed["phase"], "preparing");
    // After preparation begins a second proposal cannot redirect the launch.
    assert!(
        node.preview(control::NODE_REPORT, request(24583))
            .await
            .is_err()
    );
    // The final monitor probe can still lose a race after staging.
    let mut failure = f.node.observation(&changed, "failed");
    failure["restart"] = json!(true);
    failure["reason"] = json!("port_busy");
    node.change(control::NODE_REPORT, failure).await;
    let next = assigned(&f.node.poll(&host).await);
    assert_eq!(next["generation"], 2);
    let counts = |a: &Value| (a["restarts"].as_u64(), a["port_tries"].as_u64());
    assert_eq!(counts(&next), (Some(0), Some(1)));
    assert_eq!(next["port"], 24583);
    assert_eq!(next["node_id"], first["node_id"]);

    // With no spare, the tries stay limited and can never take the port of
    // the sibling that is still starting.
    let mut ports = f.node.reference();
    ports["ports"] = json!([{"first":24581,"last":24581}, {"first":24583,"last":24583}]);
    op.change("node.ports.set", ports).await;
    f.node.report(&host, &next, "preparing").await;
    let mut failure = f.node.observation(&next, "failed");
    failure["restart"] = json!(true);
    failure["reason"] = json!("port_busy");
    node.change(control::NODE_REPORT, failure).await;
    let last = assigned(&f.node.poll(&host).await);
    assert_eq!(last["port"], 24583);
    assert_eq!(counts(&last), (Some(0), Some(2)));
}

#[tokio::test]
async fn cached_replicas_pack_together_until_pressure_changes_the_plan() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let remote = FakeNode::register(&host, f.network, "remote").await;
    let op = host.operator();
    let input = f.scale(2);
    let pending = op.plan("group.scale", &input).await;
    assert_eq!(pending.impact.warnings.len(), 2);
    assert!(
        pending
            .impact
            .warnings
            .iter()
            .all(|w| w.contains("missing inventory"))
    );
    f.node.inventory(&host, json!({})).await;
    let mut cached = json!({"cached_digests":[f.template["manifest"]["configuration"]]});
    remote.inventory(&host, cached.clone()).await;
    let preview = op.plan("group.scale", &input).await;
    let plan = &preview.impact.changes;
    assert_eq!(plan, &op.plan("group.scale", &input).await.impact.changes);
    for action in plan["actions"].as_array().unwrap() {
        assert_eq!(action["node_id"], json!(remote.id));
    }
    assert!(
        plan["placement"][1]
            .as_str()
            .unwrap()
            .contains("fewer matching artifact pins")
    );
    assert_eq!(plan["actions"][0]["port"], 27000);
    assert_eq!(plan["actions"][1]["port"], 27001);
    cached["io_pressure_millis"] = json!(800);
    remote.inventory(&host, cached).await;
    // Heartbeats do not advance the assignment cursor. The registry must
    // still reject a plan whose winning host changed.
    assert_eq!(
        op.apply("group.scale", input.clone(), &preview)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(remote.poll(&host).await["assignments"], json!([]));
    op.change("group.scale", input).await;
    assert_eq!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn inventory_expires_at_the_lease_boundary_without_releasing_an_owner() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let sample = f.node.inventory(&host, json!({})).await;
    let before = f.node.poll(&host).await;
    let scale: ScaleGroup = serde_json::from_value(f.scale(2)).unwrap();
    let preview = |at| {
        host.store
            .read(|tx| {
                Ok(scale
                    .preview(tx, &host.store, Boundary::Installation, at)?
                    .impact)
            })
            .unwrap()
    };
    assert!(preview(sample).warnings.is_empty());
    let expired = preview(sample.checked_add(RUNTIME_LEASE).unwrap());
    assert!(expired.warnings[0].contains("expired inventory"));
    assert_eq!(expired.changes["actions"], json!([]));
    assert_eq!(expired.changes["before"]["replicas"], 1);
    assert_eq!(before, f.node.poll(&host).await);
}

#[tokio::test]
async fn hard_affinity_and_distinct_domains_apply_to_each_start_and_retry() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    let mut input = create(&f, "spread", 2);
    input["placement"] = json!({
        "architecture":"aarch64","required_labels":["ssd"],"min_disk_bytes":10000,
        "min_network_mbps":1000,"distinct_domain":"rack"
    });
    let missing = op.plan("group.create", &input).await;
    assert!(missing.impact.warnings[0].contains("missing inventory"));
    f.node.inventory(&host, json!({})).await;
    let remote = FakeNode::register(&host, f.network, "remote").await;
    for (fields, reason) in [
        (json!({"labels":["rack=b"]}), "required node labels"),
        (json!({"architecture":"x86_64"}), "architecture"),
        (json!({"available_disk_bytes":null}), "disk availability"),
        (json!({"network_mbps":999}), "link capacity"),
        (
            json!({"labels":["ssd","rack=a","rack=b"]}),
            "ambiguous failure domain",
        ),
        (json!({}), "occupied failure domain"),
    ] {
        remote.inventory(&host, fields).await;
        let blocked = op.plan("group.create", &input).await;
        assert!(
            blocked.impact.warnings.iter().any(|w| w.contains(reason)),
            "{:?}",
            blocked.impact.warnings
        );
        assert_eq!(
            op.apply("group.create", input.clone(), &blocked)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        assert_eq!(f.node.poll(&host).await["assignments"], json!([]));
    }
    remote
        .inventory(&host, json!({"labels":["ssd","rack=b"]}))
        .await;
    let created = op.change("group.create", input.clone()).await;
    assert_eq!(created["placement"], input["placement"]);
    let local = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(local["group_id"], created["id"]);
    assert_eq!(
        remote.poll(&host).await["assignments"][0]["group_id"],
        created["id"]
    );
    let client = f.node.client(&host);
    let mut failure = f.node.observation(local, "failed");
    failure["restart"] = json!(true);
    let retry = client.plan(control::NODE_REPORT, &failure).await;
    assert_eq!(retry.impact.changes["replacement"]["generation"], 2);
    f.node
        .inventory(&host, json!({"labels":["ssd","rack=b"]}))
        .await;
    assert_eq!(
        client
            .apply(control::NODE_REPORT, failure.clone(), &retry)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert!(
        client
            .plan(control::NODE_REPORT, &failure)
            .await
            .impact
            .changes["replacement"]
            .is_null()
    );
}

#[tokio::test]
async fn simulations_spread_and_reuse_only_the_exited_writers_host() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    let remote = FakeNode::register(&host, f.network, "remote").await;
    f.node.inventory(&host, json!({})).await;
    remote.inventory(&host, json!({})).await;
    let mut writable = f.template.clone();
    writable["manifest"]["distro"] = json!("survival");
    writable["manifest"]["world"] = json!("writable");
    writable["manifest"]["content_release"] = Value::Null;
    let revision = op.change("template.publish", writable).await;
    let mut input = create(&f, "survival", 2);
    input["kind"] = json!("survival");
    input["revision"] = revision["revision"].clone();
    let group = op.change("group.create", input).await;
    let reference = json!({"network_id":f.network,"group_id":group["id"]});
    let prior = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(prior["group_id"], group["id"]);
    assert_eq!(
        remote.poll(&host).await["assignments"][0]["group_id"],
        group["id"]
    );
    let mut cordon = f.node.reference();
    cordon["cordoned"] = json!(true);
    op.change("node.cordon", cordon.clone()).await;
    f.node.report(&host, prior, "failed").await;
    let blocked = op.plan("group.reconcile", &reference).await;
    assert!(
        blocked
            .impact
            .warnings
            .iter()
            .any(|w| w.contains("writable world ownership"))
    );
    assert_eq!(blocked.impact.changes["actions"], json!([]));
    cordon["cordoned"] = json!(false);
    op.change("node.cordon", cordon).await;
    op.change("group.reconcile", reference).await;
    let replacement = &f.node.poll(&host).await["assignments"][0];
    assert_eq!(prior["id"], replacement["id"]);
    assert_eq!(replacement["generation"], 2);
}

#[tokio::test]
async fn proxy_spread_precedes_pressure_and_unavailable_domains_fail_closed() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "proxy", 0).await;
    let remote = FakeNode::register(&host, f.network, "remote").await;
    f.node.inventory(&host, json!({})).await;
    remote.inventory(&host, json!({"cpu_millis": 3850})).await;
    let op = host.operator();
    let plan = op.plan("group.scale", &f.scale(2)).await;
    let actions = &plan.impact.changes["actions"];
    assert_eq!(actions[0]["node_id"], json!(f.node.id));
    assert_eq!(actions[1]["node_id"], json!(remote.id));
    let mut invalid = create(&f, "edge", 1);
    invalid["kind"] = json!("proxy");
    invalid["placement"] = json!({"distinct_domain":"rack=east"});
    assert_eq!(
        op.preview("group.create", invalid)
            .await
            .unwrap_err()
            .field_paths(),
        ["placement.distinct_domain"]
    );
}
