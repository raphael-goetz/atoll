//! Exercise the pure placement model with an explicit clock and observations.
#![cfg(test)]

use std::{collections::BTreeMap, time::Duration};

use atoll_control::{
    Action, Assignment, Desired, Group, GroupKind, Intent, JAVA_PROTOCOL, Manifest, Network, Node,
    Observed, Override, Phase, Policy, PortRange, Resources, Template, Transition, reconcile,
};
use atoll_store::BlobId;
use atoll_types::{GroupId, NetworkId, NodeId, TemplateId, Timestamp, TokenId};
use serde_json::json;

fn resources(cpu_millis: u32, memory_mib: u32) -> Resources {
    Resources {
        cpu_millis,
        memory_mib,
    }
}

fn scenario(policy: Policy) -> (Desired, GroupId, NodeId) {
    let mut desired = Desired::new(Network {
        id: NetworkId::generate(),
        name: "test".into(),
        budget: resources(3000, 4096),
        headroom: resources(100, 256),
    });
    let node = NodeId::generate();
    desired.nodes.insert(
        node,
        Node {
            id: node,
            name: "host".into(),
            credential_id: TokenId::generate(),
            enrollment_id: None,
            environment: None,
            capacity: resources(2000, 4096),
            headroom: resources(200, 256),
            ports: vec![PortRange {
                first: 30000,
                last: 30002,
            }],
            cordoned: false,
            monthly_cost_cents: None,
        },
    );
    let template_id = TemplateId::generate();
    let manifest: Manifest = serde_json::from_value(json!({
        "runtime_digest": BlobId::digest(b"runtime"),
        "configuration": BlobId::digest(b"config"),
        "distro": "arena", "protocol": JAVA_PROTOCOL,
        "capacity": {"players": 24, "matches": 2, "exclusive_rounds": 1, "custom": {"teams": 4}},
        "resources": {"startup": resources(700, 1024), "steady": resources(300, 512)}
    }))
    .unwrap();
    let group = GroupId::generate();
    desired.groups.insert(
        group,
        Group {
            id: group,
            name: "arena".into(),
            kind: GroupKind::Arena,
            environment: "dev".into(),
            template_id,
            revision: 1,
            capacity: manifest.capacity.clone(),
            policy,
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
        template_id,
        Template {
            id: template_id,
            name: "arena".into(),
            revisions: BTreeMap::from([(1, manifest)]),
        },
    );
    (desired, group, node)
}

fn report(a: &Assignment, phase: Phase, now: Timestamp) -> Transition {
    Transition {
        generation: a.generation,
        node_id: a.node_id,
        phase,
        at: now,
        reason: "test".into(),
        outcome: None,
    }
}

#[test]
fn ready_buffer_counts_starts_honors_manual_until_expiry_and_ignores_stale_status() {
    let (mut d, id, _) = scenario(Policy::ReadyBuffer { ready: 1, max: 2 });
    let mut o = Observed::new();
    let now = Timestamp::now();
    let first = reconcile(&d, &o, id, now).unwrap();
    assert_eq!(first, reconcile(&d, &o, id, now).unwrap());
    assert_eq!(first.incremental_monthly_cents, None);
    assert_eq!(first.after.ready_capacity["players"], 0);
    assert_eq!(first.after.capacity["teams"], 4);
    let a = first.actions[0].assignment().clone();
    d.assignments.insert(a.id, a.clone());
    assert!(reconcile(&d, &o, id, now).unwrap().actions.is_empty());
    let mut stale = report(&a, Phase::Stopped, now);
    stale.generation = 0;
    o.insert(a.id, stale);
    assert!(reconcile(&d, &o, id, now).unwrap().actions.is_empty());
    o.insert(a.id, report(&a, Phase::Allocated, now));
    let warm = reconcile(&d, &o, id, now).unwrap();
    assert_eq!(warm.target, 2);
    assert_eq!(warm.after.capacity["exclusive_rounds"], 2);
    assert_eq!(warm.after.capacity["matches"], 4);
    let b = warm.actions[0].assignment().clone();
    assert_ne!(a.port, b.port);
    d.assignments.insert(b.id, b.clone());
    o.insert(b.id, report(&b, Phase::Starting, now));
    assert!(reconcile(&d, &o, id, now).unwrap().actions.is_empty());
    o.insert(b.id, report(&b, Phase::Ready, now));
    let deadline = now.checked_add(Duration::from_secs(60)).unwrap();
    d.groups.get_mut(&id).unwrap().manual = Some(Override {
        replicas: 1,
        expires_at: deadline,
    });
    let reduced = reconcile(&d, &o, id, now).unwrap();
    assert!(matches!(&reduced.actions[..], [Action::Drain(next)] if next.id == b.id));
    assert_eq!(reduced.before.ready_capacity["players"], 24);
    assert_eq!(reduced.after.ready_capacity["players"], 0);
    assert!(reconcile(&d, &o, id, deadline).unwrap().actions.is_empty());
    d.groups
        .get_mut(&id)
        .unwrap()
        .manual
        .as_mut()
        .unwrap()
        .replicas = 3;
    assert!(reconcile(&d, &o, id, now).is_err());
}

#[test]
fn concurrent_peaks_headroom_and_drains_reserve_cpu_memory_and_ports() {
    let (mut d, id, node) = scenario(Policy::Fixed { replicas: 3 });
    let now = Timestamp::now();
    let mut o = Observed::new();
    let plan = reconcile(&d, &o, id, now).unwrap();
    assert_eq!(plan.actions.len(), 2);
    assert!(plan.blocked[0].contains("CPU"));
    let first = plan.actions[0].assignment();
    let second = plan.actions[1].assignment();
    for a in [first, second] {
        d.assignments.insert(a.id, a.clone());
    }
    o.insert(first.id, report(first, Phase::Ready, now));
    let fits = reconcile(&d, &o, id, now).unwrap();
    assert!(fits.blocked.is_empty());
    assert_eq!(fits.actions[0].assignment().port, 30002);
    d.network.budget.memory_mib = 2700;
    let blocked = reconcile(&d, &o, id, now).unwrap();
    assert!(blocked.blocked[0].contains("Network memory"));
    d.network.budget.memory_mib = 4096;
    d.nodes.get_mut(&node).unwrap().ports[0].last = 30001;
    d.assignments.get_mut(&first.id).unwrap().intent = Intent::Drain;
    o.insert(first.id, report(first, Phase::Saving, now));
    assert!(reconcile(&d, &o, id, now).unwrap().blocked[0].contains("ports"));
    o.insert(first.id, report(first, Phase::Stopped, now));
    d.groups.get_mut(&id).unwrap().policy = Policy::Fixed { replicas: 2 };
    let replacement = reconcile(&d, &o, id, now).unwrap();
    let next = replacement.actions[0].assignment();
    assert_eq!(
        (next.id, next.generation, next.port),
        (first.id, 2, first.port)
    );
    d.assignments.insert(next.id, next.clone());
    assert!(reconcile(&d, &o, id, now).unwrap().actions.is_empty());
    o.insert(next.id, report(next, Phase::Failed, now));
    let retry = reconcile(&d, &o, id, now).unwrap();
    assert_eq!(retry.actions[0].assignment().generation, 3);
}

#[test]
fn placement_explains_free_memory_and_cpu_after_reservations_and_headroom() {
    let (mut d, id, node) = scenario(Policy::Fixed { replicas: 2 });
    let now = Timestamp::now();
    let mut observed = Observed::new();
    let first = reconcile(&d, &observed, id, now).unwrap().actions[0]
        .assignment()
        .clone();
    observed.insert(first.id, report(&first, Phase::Ready, now));
    d.assignments.insert(first.id, first);
    let message = |d: &Desired| {
        reconcile(d, &observed, id, now)
            .unwrap()
            .placement_error()
            .unwrap()
            .message
    };

    // Both limits fail. The network is the first thing to fix.
    d.network.budget.memory_mib = 1536;
    d.nodes.get_mut(&node).unwrap().capacity.memory_mib = 1280;
    assert_eq!(
        message(&d),
        "Placement blocked: this network has 768 MiB of memory left and the server needs 1,024 MiB to start. Stop a server or raise the budget with network.resources.set."
    );
    d.network.budget.memory_mib = 4096;
    let memory = message(&d);
    assert!(
        memory.contains("node \"host\" has 512 MiB of memory left"),
        "{memory}"
    );
    assert!(memory.contains("node.resources.set"));

    d.nodes.get_mut(&node).unwrap().capacity = resources(900, 4096);
    let cpu = message(&d);
    assert!(
        cpu.contains("node \"host\" has 400 thousandths of a CPU left"),
        "{cpu}"
    );
    assert!(cpu.contains("needs 700 thousandths to start"));
    d.network.budget.cpu_millis = 650;
    let cpu = message(&d);
    assert!(
        cpu.contains("this network has 250 thousandths of a CPU left"),
        "{cpu}"
    );
    assert!(cpu.contains("network.resources.set"));
}

#[test]
fn placement_excludes_pending_enrollment_and_wrong_environment() {
    let (mut desired, group, id) = scenario(Policy::Fixed { replicas: 1 });
    for (environment, bootstrap) in [("dev", Some(TokenId::generate())), ("production", None)] {
        let node = desired.nodes.get_mut(&id).unwrap();
        node.environment = Some(environment.into());
        node.enrollment_id = bootstrap;
        let result = reconcile(&desired, &Observed::new(), group, Timestamp::now()).unwrap();
        assert!(result.actions.is_empty());
        assert_eq!(result.blocked.len(), 1);
    }
}
