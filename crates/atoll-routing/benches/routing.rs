//! NW-049. Measure the entire local decision, including reasons, ordered
//! fallbacks and metrics. Directory capture and policy compilation are setup.
use std::{hint::black_box, time::Instant};

use atoll_observe::Registry;
use atoll_routing::{
    CompiledPolicy, Conditions, Replica, RouteRequest, RoutingMetrics, Rule, RuleSet,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rules = (0..100)
        .map(|i| Rule {
            name: format!("route-{i}"),
            when: Conditions {
                host: Some(format!("play-{i}.example.invalid")),
                ..Conditions::default()
            },
            ..Rule::default()
        })
        .collect();
    let policy = CompiledPolicy::compile(1, &RuleSet { rules })?;
    let request = RouteRequest {
        host: "play-99.example.invalid".into(),
        party_size: 3,
        ..RouteRequest::default()
    };
    let replicas: Vec<_> = (0..1000)
        .map(|i| Replica {
            replica: format!("lobby-{i:04}"),
            capacity: 100 + i % 100,
            connections: Some(i % 97),
            pending: i % 7,
            weight: 1 + i % 4,
            ready: i % 10 != 0,
            blocked: i % 10 == 1,
            draining: i % 10 == 2,
            failed: i % 10 == 3,
            lease_until: Some(if i % 10 == 4 { 99 } else { 200 }),
            ..Replica::default()
        })
        .collect();
    let metrics = RoutingMetrics::new(&mut Registry::default())?;
    let run = || policy.route(black_box(&request), black_box(&replicas), 100, &metrics);
    let sample = run();
    assert!(sample.selected.is_some());
    assert_eq!(sample.rejected.len(), 500);
    assert_eq!(sample.fallback_order.len(), 499);
    for _ in 0..500 {
        black_box(run());
    }
    let mut samples = Vec::with_capacity(10_000);
    for _ in 0..10_000 {
        let start = Instant::now();
        black_box(run());
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    println!(
        "NW-049, {} {}, 1,000 replicas, 100 rules, 10,000 samples: p50 {:?}, p99 {:?}",
        std::env::consts::ARCH,
        std::env::consts::OS,
        samples[4999],
        samples[9899]
    );
    Ok(())
}
