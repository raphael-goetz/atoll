use atoll_store::{BlobId, Storage, Store};
use atoll_types::{GroupId, NetworkId, TemplateId, TokenId};
use serde_json::json;

use super::*;
use crate::{Intent, JAVA_PROTOCOL, Manifest, Network, Policy, PortRange, Template, Transition};

#[test]
fn writer_restart_reacquires_the_port_and_the_target_startup_peak() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = Timestamp::now();
    let old = Assignment {
        id: InstanceId::generate(),
        group_id: GroupId::generate(),
        node_id: NodeId::generate(),
        generation: 1,
        restarts: 0,
        port_tries: 0,
        port: 30000,
        intent: Intent::Drain,
        template_id: TemplateId::generate(),
        revision: 1,
    };
    let next = Assignment {
        generation: 2,
        revision: 2,
        intent: Intent::Run,
        ..old.clone()
    };
    let budget = Resources {
        cpu_millis: 1000,
        memory_mib: 1024,
    };
    let mut desired = Desired::new(Network {
        id: NetworkId::generate(),
        name: "test".into(),
        budget,
        headroom: Resources::default(),
    });
    desired.nodes.insert(
        old.node_id,
        Node {
            id: old.node_id,
            name: "host".into(),
            credential_id: TokenId::generate(),
            enrollment_id: None,
            environment: None,
            capacity: budget,
            headroom: Resources::default(),
            ports: vec![PortRange {
                first: old.port,
                last: old.port + 1,
            }],
            monthly_cost_cents: None,
            cordoned: false,
        },
    );
    let manifest = |memory_mib: u32| -> Manifest {
        serde_json::from_value(json!({
            "runtime_digest": BlobId::digest(b"runtime"),
            "configuration": BlobId::digest(b"config"),
            "distro": "survival", "world": "writable", "protocol": JAVA_PROTOCOL,
            "capacity": {"players": 10},
            "resources": {
                "startup": {"cpu_millis": 500, "memory_mib": memory_mib},
                "steady": {"cpu_millis": 250, "memory_mib": 256}
            }
        }))
        .unwrap()
    };
    let before = manifest(512);
    desired.groups.insert(
        old.group_id,
        Group {
            id: old.group_id,
            name: "survival".into(),
            kind: GroupKind::Survival,
            environment: "dev".into(),
            template_id: old.template_id,
            revision: 1,
            capacity: before.capacity.clone(),
            policy: Policy::Fixed { replicas: 1 },
            dev_idle_seconds: None,
            counter: None,
            placement: None,
            canary: None,
            content: None,
            rollout: None,
            manual: None,
        },
    );
    desired.templates.insert(
        old.template_id,
        Template {
            id: old.template_id,
            name: "world".into(),
            revisions: [(1, before), (2, manifest(768))].into(),
        },
    );
    desired.assignments.insert(old.id, old.clone());
    let observed = Observed::from([(
        old.id,
        Transition {
            generation: old.generation,
            node_id: old.node_id,
            phase: Phase::Stopped,
            at: now,
            reason: "graceful_stop".into(),
            outcome: None,
        },
    )]);
    let fits = |desired: &Desired| {
        store
            .read(|tx| Ok(can_restart(tx, now, desired, &observed, &next)?))
            .unwrap()
    };
    assert!(fits(&desired));
    desired
        .templates
        .get_mut(&old.template_id)
        .unwrap()
        .revisions
        .get_mut(&2)
        .unwrap()
        .secrets
        .push("database".into());
    assert!(!fits(&desired), "unbound host cannot receive a credential");
    desired.nodes.get_mut(&old.node_id).unwrap().environment = Some("dev".into());
    assert!(
        !fits(&desired),
        "support must be advertised even on a single host"
    );
    desired
        .templates
        .get_mut(&old.template_id)
        .unwrap()
        .revisions
        .get_mut(&2)
        .unwrap()
        .secrets
        .clear();
    assert!(fits(&desired));
    desired.network.budget.memory_mib = 767;
    assert!(!fits(&desired), "network peak");
    desired.network.budget = budget;
    desired
        .nodes
        .get_mut(&old.node_id)
        .unwrap()
        .capacity
        .memory_mib = 767;
    assert!(!fits(&desired), "node peak");
    desired.nodes.get_mut(&old.node_id).unwrap().capacity = budget;
    let peer = Assignment {
        id: InstanceId::generate(),
        intent: Intent::Run,
        ..old
    };
    desired.assignments.insert(peer.id, peer.clone());
    // Both peaks fit exactly, but the peer took the old writer's port.
    desired.network.budget.memory_mib = 1280;
    desired
        .nodes
        .get_mut(&peer.node_id)
        .unwrap()
        .capacity
        .memory_mib = 1280;
    assert!(!fits(&desired), "port already in use");
    desired.assignments.get_mut(&peer.id).unwrap().port += 1;
    assert!(fits(&desired));
}
