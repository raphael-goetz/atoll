use super::*;

async fn writers(host: &Host, replicas: u32) -> (Fixture, u64) {
    let (f, from) = writable_group(host, 0).await;
    let op = host.operator();
    let mut ports = f.node.reference();
    ports["ports"] = json!([{"first":24581,"last":24582}]);
    op.change("node.ports.set", ports).await;
    op.change("group.scale", f.scale(replicas)).await;
    serve(host, &f.node, &f.group, 100_000, None).await;
    (f, from)
}

fn upgrade(f: &Fixture, from: u64, to: u64, canary: u32) -> Value {
    let mut input = begin(&f.group, from, to, settings(canary, 1));
    input["settings"]["migration"] = json!("reversible");
    input
}

fn lobby(f: &Fixture) -> Value {
    // Revision one is the fixture's original read-only lobby.
    json!({
        "network_id":f.network, "name":"neighbour", "environment":"dev", "kind":"lobby",
        "template_id":f.template["template_id"], "revision":1, "policy":{"fixed":{"replicas":1}}
    })
}

fn capacity(f: &Fixture, cpu: u32, memory: u32) -> Value {
    json!({
        "network_id":f.network, "node_id":f.node.id,
        "capacity":{"cpu_millis":cpu,"memory_mib":memory},
        "headroom":{"cpu_millis":0,"memory_mib":0}
    })
}

#[tokio::test]
async fn a_stopped_writer_keeps_its_port_and_target_peak_until_rollback() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (mut f, from) = writers(&host, 1).await;
    let op = host.operator();
    f.template["manifest"]["resources"]["startup"] = json!({"cpu_millis":400,"memory_mib":640});
    let to = publish(&host, &f.template, b"larger").await;
    op.change(BEGIN, upgrade(&f, from, to, 1)).await;
    let small = capacity(&f, 399, 639);
    // Nothing may take the peak during the checkpoint either.
    let draining = op
        .preview("node.resources.set", small.clone())
        .await
        .unwrap_err();
    assert!(draining.message.contains("640 MiB"));
    checkpoint_drained(&host, &f.node).await;

    let network = json!({
        "network_id":f.network, "budget":small["capacity"], "headroom":small["headroom"]
    });
    for (name, input) in [
        ("network.resources.set", network),
        ("node.resources.set", small),
    ] {
        let error = op.preview(name, input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(error.message.contains("400 thousandths"));
        assert!(error.message.contains("640 MiB"));
    }
    let mut remove = f.node.reference();
    remove["ports"] = json!([{"first":24582,"last":24582}]);
    let error = op
        .preview("node.ports.set", remove.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);

    // The old peak (512 MiB) and another lobby would fit in 1024 MiB.
    // The new peak (640 MiB) needs another 128 MiB before they can coexist.
    let blocked = op.plan("group.create", &lobby(&f)).await;
    let error = op
        .apply("group.create", lobby(&f), &blocked)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("memory"));
    op.change("node.resources.set", capacity(&f, 700, 1152))
        .await;
    op.change("group.create", lobby(&f)).await;
    assert_eq!(f.node.poll(&host).await["assignments"][0]["port"], 24582);

    // Aborting after the save requires a reviewed restore. Nothing holds
    // the old endpoint or startup peak while waiting for that decision.
    let halted = op.change(ROLLBACK, f.group.clone()).await;
    assert_eq!(halted["rollout"]["status"], "halted");
    op.change("node.resources.set", capacity(&f, 300, 512))
        .await;
    op.change("node.ports.set", remove).await;
}

#[tokio::test]
async fn a_stopped_writers_port_is_never_a_spare_even_between_polls() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, from) = writers(&host, 1).await;
    let op = host.operator();
    let mut ports = f.node.reference();
    ports["ports"] = json!([{"first":24580,"last":24582}]);
    op.change("node.ports.set", ports.clone()).await;
    let to = publish(&host, &f.template, b"upgrade").await;
    op.change(BEGIN, upgrade(&f, from, to, 1)).await;
    checkpoint_drained(&host, &f.node).await;
    op.change("group.create", lobby(&f)).await;
    let snapshot = f.node.poll(&host).await;
    let other = &snapshot["assignments"][0];
    assert_eq!(other["port"], 24580);
    assert_eq!(
        snapshot["node"]["ports"],
        json!([{"first":24580,"last":24580},{"first":24582,"last":24582}])
    );
    let nodes = op.read("node.list", json!({"network_id":f.network})).await;
    assert_eq!(nodes[0]["ports"], ports["ports"]);

    // A stale agent proposal must also be refused by control.
    let node = f.node.client(&host);
    let mut offer = f.node.observation(other, "preparing");
    offer["reason"] = json!(atoll_control::Report::busy_port(24581));
    let error = node.preview(control::NODE_REPORT, offer).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);

    // A late bind failure asks control to pick the next free port itself.
    f.node.report(&host, other, "preparing").await;
    let mut failed = f.node.observation(other, "failed");
    failed["reason"] = json!("port_busy");
    failed["restart"] = json!(true);
    node.change(control::NODE_REPORT, failed).await;
    assert_eq!(f.node.poll(&host).await["assignments"][0]["port"], 24582);

    // The two startup peaks fill the node exactly. The writer must not
    // charge itself twice or trip over its own port.
    let next = op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(next["rollout"]["slots"][0]["state"], "restarting");
    let writer = instances(&host, &f.group).await.remove(0).assignment;
    assert_eq!(writer.revision, to);
    assert_eq!(writer.port, 24581);
    assert_eq!(f.node.poll(&host).await["node"]["ports"], ports["ports"]);
}

#[tokio::test]
async fn a_writer_tries_another_port_only_while_nothing_opened_its_world() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, from) = writers(&host, 1).await;
    let op = host.operator();
    let to = publish(&host, &f.template, b"upgrade").await;
    op.change(BEGIN, upgrade(&f, from, to, 1)).await;
    checkpoint_drained(&host, &f.node).await;
    let group = op.change(ADVANCE, f.group.clone()).await;
    let save = &group["rollout"]["slots"][0]["checkpoint"];
    let writer = async || {
        let list = f.node.poll(&host).await["assignments"].clone();
        assert_eq!(list.as_array().unwrap().len(), 1, "one writer at a time");
        list[0].clone()
    };
    let first = writer().await;
    port_taken(&host, &f.node, &first, false).await;
    let next = writer().await;
    assert_eq!(next["id"], first["id"]);
    assert_eq!(next["node_id"], first["node_id"]);
    let try_of = |a: &Value| (a["generation"].as_u64(), a["port"].as_u64());
    assert_eq!(try_of(&first), (Some(2), Some(24581)));
    assert_eq!(try_of(&next), (Some(3), Some(24582)));
    // It has to find the same save as the first one.
    assert_eq!(&next["world_change"]["verify"], save);

    // This one has started. Now the rollback rules decide, whatever it says.
    port_taken(&host, &f.node, &next, true).await;
    let group = op.read("group.get", f.group.clone()).await;
    let lifetime = json!({"instance":next["id"],"generation":3});
    assert_eq!(group["rollout"]["status"], "rolled_back");
    assert_eq!(
        group["rollout"]["failure"],
        json!({"gate":"exited","lifetime":lifetime})
    );
}

#[tokio::test]
async fn an_in_place_batch_must_fit_before_any_writer_drains() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, from) = writers(&host, 2).await;
    let op = host.operator();
    let to = publish(&host, &f.template, b"upgrade").await;
    // One writer can restart beside a serving peer (512 + 256 MiB).
    // Two simultaneous reservations would leave both waiting forever.
    op.change("node.resources.set", capacity(&f, 1000, 768))
        .await;
    let error = op
        .preview(BEGIN, upgrade(&f, from, to, 2))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(admitting(&host, &f.group).await.len(), 2);
    op.change(BEGIN, upgrade(&f, from, to, 1)).await;
    assert_eq!(admitting(&host, &f.group).await.len(), 1);
}
