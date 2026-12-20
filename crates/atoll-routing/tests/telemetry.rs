//! Test redaction with a dedicated process-wide observer.
#![cfg(test)]

use atoll_observe::{LogFormat, ObserveConfig, Registry, try_init};
use atoll_routing::{CompiledPolicy, Replica, RouteRequest, RoutingMetrics, Rule, RuleSet};

#[test]
fn only_live_attempts_emit_aggregate_diagnostics() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("routes.log");
    let guard = try_init(ObserveConfig {
        format: LogFormat::Json,
        filter: Some("atoll_routing=debug".into()),
        log_file: Some(path.clone()),
    })?;
    let mut registry = Registry::default();
    let metrics = RoutingMetrics::new(&mut registry)?;
    let policy = CompiledPolicy::compile(
        51,
        &RuleSet {
            rules: vec![Rule {
                name: "marker-rule".into(),
                ..Rule::default()
            }],
        },
    )?;
    let request = RouteRequest {
        host: "marker.example.invalid".into(),
        permissions: vec!["marker.grant".into()],
        player_state: Some("marker-state".into()),
        ..RouteRequest::default()
    };
    let entries = [Replica {
        replica: "marker-backend".into(),
        failed: true,
        ..Replica::default()
    }];
    assert_eq!(
        policy.evaluate(&request, &entries, 1),
        policy.route(&request, &entries, 1, &metrics)
    );
    drop(guard);
    let diagnostics = std::fs::read_to_string(path)?;
    assert_eq!(diagnostics.lines().count(), 1);
    assert!(diagnostics.contains("NoDestination"));
    assert!(diagnostics.contains("\"revision\":51"));
    assert!(!diagnostics.contains("marker"));
    assert!(!registry.render_prometheus().contains("marker"));
    Ok(())
}
