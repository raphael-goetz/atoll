//! Exercise one whole poll without starting children. Control can reject a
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

#[derive(Clone, Copy, Debug)]
enum First {
    Move,
    Refusal,
    Retry,
}

#[tokio::test]
async fn port_moves_and_conflicts_defer_only_busy_siblings_and_keep_the_heartbeat()
-> Result<(), Box<dyn std::error::Error>> {
    for first in [First::Move, First::Refusal, First::Retry] {
        poll(first).await?;
    }
    Ok(())
}

async fn poll(first: First) -> Result<(), Box<dyn std::error::Error>> {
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
    // Two busy assignments, one free assignment and two free spares.
    let mut sockets = (0..5)
        .map(|_| TcpListener::bind(addresses.as_slice()))
        .collect::<io::Result<Vec<_>>>()?;
    let ports = sockets
        .iter()
        .map(|s| s.local_addr().map(|a| a.port()))
        .collect::<io::Result<Vec<_>>>()?;
    sockets.truncate(2);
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
    let b = work(ports[1])?;
    let c = work(ports[2])?;
    let first_id = a.assignment.id;
    let sibling_id = c.assignment.id;
    if matches!(first, First::Retry) {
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
        status.exit = Some("port_busy".into());
        local::publish(&directory.join("launch.json"), &launch)?;
        local::publish(&directory.join("status.json"), &status)?;
    }
    let snapshot = json!({
        "generation": 1, "unchanged": false, "assignments": [a, b, c],
        "node": {
            "id": node_id, "name": "local", "credential_id": TokenId::generate(),
            "capacity": {"cpu_millis": 1000, "memory_mib": 1024},
            "headroom": {"cpu_millis": 0, "memory_mib": 0}, "cordoned": false,
            "ports": ports.iter().map(|p| json!({"first": p, "last": p})).collect::<Vec<_>>()
        }
    });
    let (sent, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let handle = move |uri: Uri, body: Bytes| {
        let snapshot = snapshot.clone();
        let sent = sent.clone();
        async move {
            let call: CallRequest = serde_json::from_slice(&body).unwrap();
            let operation = uri.path().rsplit('/').next().unwrap();
            let output = match (operation, call.mode) {
                (NODE_ASSIGNMENTS, _) => snapshot,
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
    let result = agent.tick().await;
    service.abort();
    result?;
    let first_report = match first {
        First::Move | First::Refusal => json!([first_id, Report::busy_port(ports[3]), false]),
        First::Retry => json!([first_id, "port_busy", true]),
    };
    assert_eq!(seen.try_recv()?, first_report, "{first:?}");
    assert_eq!(
        seen.try_recv()?,
        json!([sibling_id, "verifying_artifacts", false]),
        "{first:?}"
    );
    assert_eq!(seen.try_recv()?, json!("heartbeat"), "{first:?}");
    assert!(seen.try_recv().is_err());
    Ok(())
}
