//! Exercise whole polls without starting children. Control can reject a
//! proposed spare between plan and apply, or choose one itself on a retry.

use super::*;
use atoll_types::{
    CallRequest, GroupId, Impact, Mode, OperationId, Plan, PlanId, TemplateId, TokenId,
};
use axum::{
    Router,
    body::Bytes,
    http::{StatusCode, Uri},
    routing::post,
};
use serde_json::json;
use std::net::SocketAddr;

// Some sockets must be free while the agent probes them.
static PORTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Copy, Debug)]
enum First {
    Move,
    Refusal,
    Retry,
    Crash { restarts: u32 },
    Exit,
    NoSpare,
    Writers { restore_first: bool },
}

#[tokio::test]
async fn port_moves_and_conflicts_defer_only_busy_siblings_and_keep_the_heartbeat()
-> Result<(), Box<dyn std::error::Error>> {
    for first in [First::Move, First::Refusal, First::Retry] {
        poll(first).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_crashes_again_and_again_stays_down_at_the_limit()
-> Result<(), Box<dyn std::error::Error>> {
    for restarts in [0, 2, 3] {
        poll(First::Crash { restarts }).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_busy_assignment_uses_a_confirmed_exit_only_after_a_fresh_poll()
-> Result<(), Box<dyn std::error::Error>> {
    poll(First::Exit).await?;
    // Without an exit there is nothing to gain by waiting for another poll.
    poll(First::NoSpare).await
}

#[tokio::test]
async fn upgrades_and_restores_prefer_the_original_port_for_twenty_seconds()
-> Result<(), Box<dyn std::error::Error>> {
    poll(First::Writers {
        restore_first: false,
    })
    .await?;
    poll(First::Writers {
        restore_first: true,
    })
    .await
}

async fn poll(first: First) -> Result<(), Box<dyn std::error::Error>> {
    let _ports = PORTS.lock().await;
    let addresses: Vec<_> = (24580..=24599)
        .map(|p| SocketAddr::from((Ipv4Addr::LOCALHOST, p)))
        .collect();
    let listener = tokio::net::TcpListener::bind(addresses.as_slice()).await?;
    let root = tempfile::tempdir()?;
    installation(root.path())?;
    let mut agent = Agent::open_local(
        &format!("http://{}", listener.local_addr()?),
        root.path(),
        OperationId::generate().to_string(),
    )?;
    agent.last_sample = Some(Instant::now());
    let (total, busy) = match first {
        First::Exit | First::NoSpare => (2, 1),
        _ => (5, 2),
    };
    let mut sockets = (0..total)
        .map(|_| TcpListener::bind(addresses.as_slice()))
        .collect::<io::Result<Vec<_>>>()?;
    let ports = sockets
        .iter()
        .map(|s| s.local_addr().map(|a| a.port()))
        .collect::<io::Result<Vec<_>>>()?;
    sockets.truncate(busy);
    let node_id = agent.config.node_id;
    let digest = atoll_store::BlobId::digest(b"fixture");
    let resources = json!({"cpu_millis": 250, "memory_mib": 128});
    let work = |port| {
        serde_json::from_value::<Work>(json!({
            "id": InstanceId::generate(), "group_id": GroupId::generate(), "node_id": node_id,
            "generation": 1, "port": port, "intent": "run", "template_id": TemplateId::generate(),
            "revision": 1, "environment": "dev", "phase": "assigned", "observed_at": Timestamp::now(),
            "manifest": {
                "runtime_digest": digest, "configuration": digest, "protocol": 779,
                "distro": "lobby", "capacity": {"players": 10},
                "resources": {"steady": resources, "startup": resources}
            }
        }))
    };
    let mut a = work(ports[0])?;
    let mut b = work(ports[1])?;
    let first_id = a.assignment.id;
    if let First::Retry | First::Crash { .. } = first {
        let (restarts, reason) = match first {
            First::Crash { restarts } => (restarts, "process_exit"),
            // No restart is left. Another port does not need one.
            _ => (agent.config.supervision.restart_limit, "port_busy"),
        };
        a.assignment.restarts = restarts;
        a.phase = Phase::Preparing;
        let directory = agent.processes.directory(&a);
        fs::create_dir_all(&directory)?;
        let mut launch = monitor::tests::launch()?;
        launch.instance = first_id;
        launch.port = a.assignment.port;
        launch.requirements = None;
        launch.startup = a.manifest.resources.startup;
        launch.steady = a.manifest.resources.steady;
        let mut status = monitor::Status::new(&launch);
        status.exit = Some(reason.into());
        local::publish(&directory.join("launch.json"), &launch)?;
        local::publish(&directory.join("status.json"), &status)?;
    }
    let (assignments, expected) = match first {
        First::Move | First::Refusal | First::Retry => {
            let c = work(ports[2])?;
            let retry = matches!(first, First::Retry);
            let reason = if retry {
                "port_busy".into()
            } else {
                Report::busy_port(ports[3])
            };
            let events = json!([
                [first_id, reason, retry],
                [c.assignment.id, "verifying_artifacts", false],
                "heartbeat"
            ]);
            (vec![a, b, c], events)
        }
        First::Crash { restarts } => {
            let c = work(ports[2])?;
            let events = json!([
                [first_id, "process_exit", restarts < 3],
                [b.assignment.id, Report::busy_port(ports[3]), false],
                [c.assignment.id, "verifying_artifacts", false],
                "heartbeat"
            ]);
            (vec![a, b, c], events)
        }
        First::Exit => {
            b.assignment.intent = Intent::Stop;
            let events = json!([
                [b.assignment.id, "cancelled", false],
                "heartbeat",
                [first_id, Report::busy_port(ports[1]), false],
                "heartbeat"
            ]);
            (vec![a, b], events)
        }
        First::NoSpare => {
            let events = json!([
                [first_id, "verifying_artifacts", false],
                [b.assignment.id, "verifying_artifacts", false],
                "heartbeat"
            ]);
            (vec![a, b], events)
        }
        First::Writers { restore_first } => {
            use atoll_control::{Checkpoint, WorldChange, WorldPolicy};

            let mut c = work(ports[2])?;
            for w in [&mut a, &mut b, &mut c] {
                w.manifest.distro = "survival".into();
                w.manifest.world = WorldPolicy::Writable;
                w.assignment.generation = 2;
            }
            let upgrade = WorldChange::Verify(Checkpoint {
                generation: 1,
                digest: digest.to_string(),
            });
            let restore = WorldChange::RestoreLatest;
            c.world_change = Some(upgrade.clone());
            (a.world_change, b.world_change) = if restore_first {
                (Some(restore), Some(upgrade))
            } else {
                (Some(upgrade), Some(restore))
            };
            // Both a and b are busy, but only b has reached its deadline.
            // c can use its own port immediately.
            b.observed_at = Timestamp::now()
                .checked_sub(Duration::from_secs(20))
                .unwrap();
            let events = json!([
                [b.assignment.id, Report::busy_port(ports[3]), false],
                [c.assignment.id, "verifying_artifacts", false],
                "heartbeat"
            ]);
            (vec![a, b, c], events)
        }
    };
    let snapshot = json!({
        "generation": 1, "unchanged": false, "assignments": assignments,
        "node": {
            "id": node_id, "name": "local", "credential_id": TokenId::generate(),
            "capacity": {"cpu_millis": 1000, "memory_mib": 1024},
            "headroom": {"cpu_millis": 0, "memory_mib": 0}, "cordoned": false,
            "ports": ports.iter().map(|p| json!({"first": p, "last": p})).collect::<Vec<_>>()
        }
    });
    let (sent, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let handle = move |uri: Uri, body: Bytes| {
        let mut snapshot = snapshot.clone();
        let sent = sent.clone();
        async move {
            let call: CallRequest = serde_json::from_slice(&body).unwrap();
            let operation = uri.path().rsplit('/').next().unwrap();
            let output = match (operation, call.mode) {
                (NODE_ASSIGNMENTS, _) => {
                    if matches!(first, First::Exit) && call.input["after"] == 1 {
                        snapshot["generation"] = json!(2);
                        snapshot["assignments"] = json!([snapshot["assignments"][0]]);
                    }
                    snapshot
                }
                (NODE_REPORT | NODE_HEARTBEAT, Mode::Plan) => json!(Plan {
                    plan_id: PlanId::generate(),
                    digest: String::new(),
                    expires_at: Timestamp::now(),
                    impact: Impact::default(),
                }),
                (NODE_REPORT, Mode::Apply) => {
                    let report: Report = serde_json::from_value(call.input).unwrap();
                    sent.send(json!([report.instance_id, report.reason, report.restart]))
                        .unwrap();
                    if report.instance_id == first_id && matches!(first, First::Refusal) {
                        let error = ApiError::new(ErrorCode::Conflict, "Spare already claimed");
                        return (StatusCode::CONFLICT, json!(error).to_string());
                    }
                    json!(Transition {
                        generation: report.generation,
                        node_id,
                        phase: report.phase,
                        at: Timestamp::now(),
                        reason: report.reason,
                        outcome: None,
                    })
                }
                (NODE_HEARTBEAT, Mode::Apply) => {
                    sent.send(json!("heartbeat")).unwrap();
                    json!(Timestamp::now())
                }
                _ => return (StatusCode::NOT_FOUND, String::new()),
            };
            (
                StatusCode::OK,
                json!({"output": output, "trace_id": OperationId::generate(), "summary": ""})
                    .to_string(),
            )
        }
    };
    let router = Router::new().route("/v1/operations/{name}", post(handle));
    let service = tokio::spawn(async move { axum::serve(listener, router).await });
    let mut result = agent.tick().await;
    if result.is_ok() && matches!(first, First::Exit) {
        result = agent.tick().await;
    }
    service.abort();
    result?;
    let mut events = Vec::new();
    while let Ok(event) = seen.try_recv() {
        events.push(event);
    }
    assert_eq!(json!(events), expected, "{first:?}");
    Ok(())
}
