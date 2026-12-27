use super::*;

const NETWORK: &str = "network.resources.set";
const NODE: &str = "node.resources.set";

fn resources(cpu: u32, memory: u32) -> Value {
    json!({"cpu_millis": cpu, "memory_mib": memory})
}

fn limits(f: &Fixture, total: Value) -> [(&'static str, &'static str, Value); 2] {
    let headroom = resources(100, 64);
    [
        (
            NETWORK,
            "budget",
            json!({"network_id": f.network, "budget": total, "headroom": headroom}),
        ),
        (
            NODE,
            "capacity",
            json!({"network_id": f.network, "node_id": f.node.id,
                "capacity": total, "headroom": headroom}),
        ),
    ]
}

#[tokio::test]
async fn resource_changes_are_scoped_reviewed_and_idempotent() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    let reader = host.client(Principal::new("reader", ["network.read"]));
    let mut outside = Principal::new("operator", ["network.write"]);
    outside.scope = format!("network:{}", NetworkId::generate());
    let outside = host.client(outside);
    let mut group = Principal::new("operator", ["network.write"]);
    group.scope = format!("group:{}", f.group["group_id"].as_str().unwrap());
    let group = host.client(group);

    for (name, field, input) in limits(&f, resources(1500, 2048)) {
        reader.denied(name, input.clone()).await;
        outside.denied(name, input.clone()).await;
        group.denied(name, input.clone()).await;
        let mut invalid = input.clone();
        invalid[field] = input["headroom"].clone();
        let error = op.preview(name, invalid).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], "headroom");
        assert!(error.message.contains("400 thousandths"));
        assert!(error.message.contains("576 MiB"));

        let stale = op.plan(name, &input).await;
        let mut other = input.clone();
        other[field] = resources(1200, 1536);
        let previous = op.change(name, other).await;
        let error = op.apply(name, input.clone(), &stale).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);

        let before = f.node.poll(&host).await;
        let plan = op.plan(name, &input).await;
        for key in [field, "headroom"] {
            assert_eq!(plan.impact.changes["before"][key], previous[key]);
            assert_eq!(plan.impact.changes["after"][key], input[key]);
        }
        let ctx = op.ctx.fresh().with_approval(&plan, &op.ctx.principal);
        let apply = || {
            host.registry
                .dispatch(&ctx, name, apply_call(input.clone(), &plan))
        };
        let saved = apply().await.unwrap();
        assert_eq!(saved[field], input[field]);
        assert_eq!(saved["headroom"], input["headroom"]);
        let after = f.node.poll(&host).await;
        assert_ne!(before["generation"], after["generation"]);
        assert_eq!(before["assignments"], after["assignments"]);
        assert_eq!(apply().await.unwrap(), saved);
        assert_eq!(op.change(name, input.clone()).await, saved);
        assert_eq!(f.node.poll(&host).await, after);

        if name == NETWORK {
            assert_eq!(op.read("network.list", json!({})).await[0], saved);
        } else {
            assert_eq!(after["node"], saved);
            let nodes = op.read("node.list", json!({"network_id": f.network})).await;
            assert_eq!(nodes[0], saved);
        }
    }
}

#[tokio::test]
async fn resource_minimum_tracks_startup_steady_and_confirmed_exit() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    let assignment = &f.node.poll(&host).await["assignments"][0];
    for (cpu, memory) in [(400, 576), (300, 320)] {
        if cpu == 300 {
            for phase in ["preparing", "starting", "ready"] {
                f.node.report(&host, assignment, phase).await;
            }
        }
        for (name, field, input) in limits(&f, resources(cpu, memory)) {
            for below in [resources(cpu - 1, memory), resources(cpu, memory - 1)] {
                let mut invalid = input.clone();
                invalid[field] = below;
                let error = op.preview(name, invalid).await.unwrap_err();
                assert_eq!(error.code, ErrorCode::Conflict);
                assert!(error.message.contains(&format!("{cpu} thousandths")));
                assert!(error.message.contains(&format!("{memory} MiB")));
            }
            assert_eq!(op.change(name, input.clone()).await[field], input[field]);
        }
    }

    // A different node holds none of this server's reservation.
    let other = FakeNode::register(&host, f.network, "other").await;
    let mut small = other.reference();
    small["capacity"] = resources(1, 1);
    small["headroom"] = resources(0, 0);
    op.change(NODE, small).await;

    f.node.report(&host, assignment, "failed").await;
    for (name, field, input) in limits(&f, resources(101, 65)) {
        let mut too_small = input.clone();
        too_small[field] = resources(100, 64);
        let error = op.preview(name, too_small).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("101 thousandths"));
        assert!(error.message.contains("65 MiB"));
        op.change(name, input).await;
    }
}
