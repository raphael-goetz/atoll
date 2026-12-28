//! Replay captured decisions without network or clock dependencies.
#![cfg(test)]

use atoll_observe::Registry;
use atoll_routing::{
    CompiledPolicy, Conditions, Outcome, PROTOCOL_VERSION, Purpose, Rejection, Replica,
    RouteRequest, RoutingMetrics, Rule, RuleSet, Selection,
};

fn lobby(id: &str, capacity: u32, connections: u32) -> Replica {
    Replica {
        replica: id.into(),
        group: "hubs".into(),
        capacity,
        connections: Some(connections),
        ready: true,
        ..Replica::default()
    }
}

fn rule(name: &str, selection: Selection) -> Rule {
    Rule {
        name: name.into(),
        selection,
        ..Rule::default()
    }
}

#[test]
fn first_match_wins_even_when_exhausted_and_missing_facts_never_grant_access() {
    let source = RuleSet {
        rules: vec![
            Rule {
                when: Conditions {
                    host: Some("*.Example.invalid.".into()),
                    protocol: Some(PROTOCOL_VERSION),
                    group: Some("hubs".into()),
                    instance: Some("a".into()),
                    purpose: Some(Purpose::PartyMove),
                    release: Some("summer".into()),
                    permissions: vec!["join.event".into(), "party.lead".into()],
                    player_state: Some("returning".into()),
                    party_state: Some("leader".into()),
                    min_party_size: Some(2),
                    max_party_size: Some(4),
                    phase: Some("waiting".into()),
                },
                ..rule("event", Selection::Lobby)
            },
            rule("otherwise", Selection::Deny),
        ],
    };
    let policy = CompiledPolicy::compile(5, &source).unwrap();
    let mut request = RouteRequest {
        host: "PLAY.example.invalid".into(),
        group: Some("hubs".into()),
        instance: Some("a".into()),
        purpose: Purpose::PartyMove,
        release: Some("summer".into()),
        permissions: vec!["party.lead".into(), "join.event".into()],
        player_state: Some("returning".into()),
        party_state: Some("leader".into()),
        party_size: 4,
        phase: Some("waiting".into()),
        ..RouteRequest::default()
    };
    let mut entries = [Replica {
        phase: request.phase.clone(),
        release: request.release.clone(),
        ..lobby("a", 9, 5)
    }];
    let choose =
        |request: &RouteRequest, entries: &[Replica]| policy.evaluate(request, entries, 100);
    let joined = choose(&request, &entries);
    assert_eq!(joined.revision, 5);
    assert_eq!(joined.matched_rule.as_deref(), Some("event"));
    assert_eq!(joined.selected.unwrap().replica, "a");
    entries[0].pending = 1;
    let full = choose(&request, &entries);
    assert_eq!(full.matched_rule.as_deref(), Some("event"));
    assert_eq!(full.rejected[0].reason, Rejection::Full);
    entries[0].pending = 0;
    for denied in [
        RouteRequest {
            protocol: PROTOCOL_VERSION - 1,
            ..request.clone()
        },
        RouteRequest {
            party_size: 1,
            ..request.clone()
        },
        RouteRequest {
            party_size: 5,
            ..request.clone()
        },
        RouteRequest {
            group: None,
            ..request.clone()
        },
        RouteRequest {
            instance: None,
            ..request.clone()
        },
        RouteRequest {
            player_state: None,
            ..request.clone()
        },
        RouteRequest {
            party_state: None,
            ..request.clone()
        },
        RouteRequest {
            phase: None,
            ..request.clone()
        },
        RouteRequest {
            release: None,
            ..request.clone()
        },
        RouteRequest {
            host: "example.invalid".into(),
            ..request.clone()
        },
        RouteRequest {
            host: "notexample.invalid".into(),
            ..request.clone()
        },
        RouteRequest {
            host: "a..example.invalid".into(),
            ..request.clone()
        },
        request.fallback(),
    ] {
        let decision = choose(&denied, &entries);
        assert_eq!(decision.matched_rule.as_deref(), Some("otherwise"));
        assert_eq!(decision.rejected[0].reason, Rejection::Denied);
    }
    request.permissions.pop();
    assert_eq!(choose(&request, &entries).outcome, Outcome::NoDestination);
}

#[test]
fn invalid_policy_reports_multiple_paths_without_echoing_bad_values() {
    let repeated = rule("same", Selection::Lobby);
    let mut invalid = repeated.clone();
    invalid.when = Conditions {
        host: Some("broken.*.example".into()),
        protocol: Some(-1),
        min_party_size: Some(4),
        max_party_size: Some(2),
        ..Conditions::default()
    };
    let errors = CompiledPolicy::compile(
        42,
        &RuleSet {
            rules: vec![repeated, invalid],
        },
    )
    .unwrap_err();
    let paths: Vec<_> = errors
        .errors
        .iter()
        .map(|field| field.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "rules[1].name",
            "rules[1].when.host",
            "rules[1].when.max_party_size",
            "rules[1].when.protocol"
        ]
    );
    assert!(!format!("{errors:?}").contains("broken"));
    let invalid = RouteRequest {
        party_size: 0,
        ..RouteRequest::default()
    };
    assert!(invalid.validate().is_err());
}

#[test]
fn unequal_capacities_weights_pending_and_ties_agree_in_any_directory_order() {
    let policy = CompiledPolicy::default();
    let second = CompiledPolicy::compile(0, &RuleSet::default()).unwrap();
    let mut entries = [
        lobby("c", 30, 12),
        Replica {
            weight: 2,
            ..lobby("b", 20, 12)
        },
        Replica {
            pending: 2,
            ..lobby("a", 10, 1)
        },
    ];
    let request = RouteRequest::default();
    let first = policy.evaluate(&request, &entries, 10);
    assert_eq!(first.selected.as_ref().unwrap().replica, "a");
    assert_eq!(first.capacity.unwrap().available, Some(7));
    assert_eq!(first.rank.unwrap().denominator, 10);
    assert_eq!(first.alternatives[0].rank.denominator, 40);
    assert_eq!(first.alternatives[0].rank.used, 12);
    assert_eq!(first.fallback_order[0].replica, "b");
    assert_eq!(first.fallback_order[1].replica, "c");
    entries.reverse();
    assert_eq!(first, second.evaluate(&request, &entries, 10));
    entries[0].pending += 1;
    assert_eq!(
        policy
            .evaluate(&request, &entries, 10)
            .selected
            .unwrap()
            .replica,
        "b"
    );
    entries[1].participant_limit = Some(8);
    entries[1].participants = Some(7);
    assert_eq!(
        policy
            .evaluate(&request, &entries, 10)
            .selected
            .unwrap()
            .replica,
        "a"
    );
}

#[test]
fn games_fill_the_fullest_waiting_instance_that_fits_and_fallback_uses_its_own_rule() {
    let mut games = rule("play", Selection::Game);
    games.group = Some("games".into());
    games.release = Some("r1".into());
    let mut recovery = rule("recover", Selection::Lobby);
    recovery.when.purpose = Some(Purpose::Fallback);
    recovery.group = Some("hubs".into());
    let policy = CompiledPolicy::compile(
        8,
        &RuleSet {
            rules: vec![recovery, games],
        },
    )
    .unwrap();
    let request = RouteRequest {
        party_size: 3,
        group: Some("games".into()),
        ..RouteRequest::default()
    };
    let game = |id, players| Replica {
        lobby: false,
        group: "games".into(),
        phase: Some("waiting".into()),
        release: Some("r1".into()),
        participant_limit: Some(10),
        participants: Some(players),
        ..lobby(id, 20, players)
    };
    let entries = [
        game("a", 5),
        Replica {
            pending: 1,
            ..game("b", 6)
        },
        game("c", 8),
        Replica {
            phase: Some("active".into()),
            ..game("d", 7)
        },
        Replica {
            release: None,
            ..game("e", 7)
        },
        lobby("hub", 12, 0),
    ];
    let decision = policy.evaluate(&request, &entries, 123);
    assert_eq!(decision.selected.unwrap().replica, "b");
    assert_eq!(decision.capacity.unwrap().available, Some(3));
    assert_eq!(decision.fallback_rule.as_deref(), Some("recover"));
    assert_eq!(decision.fallback_order.len(), 1);
    assert_eq!(decision.fallback_order[0].replica, "hub");
    assert_eq!(
        decision
            .rejected
            .iter()
            .map(|r| r.reason)
            .collect::<Vec<_>>(),
        [
            Rejection::Full,
            Rejection::Phase,
            Rejection::Release,
            Rejection::Group
        ]
    );
}

/// The server of a round says `waiting` until the last player has arrived.
#[test]
fn an_ordinary_login_never_enters_a_server_that_belongs_to_one_round() {
    let policy = CompiledPolicy::default();
    let entries = [
        lobby("hub", 1, 1),
        Replica {
            lobby: false,
            group: "duels".into(),
            phase: Some("waiting".into()),
            exclusive: true,
            ..lobby("duel", 2, 1)
        },
    ];
    let login = policy.evaluate(&RouteRequest::default(), &entries, 1);
    assert_eq!(login.outcome, Outcome::NoDestination);
    let mut reasons: Vec<_> = login
        .rejected
        .iter()
        .map(|r| (r.target.replica.as_str(), r.reason))
        .collect();
    reasons.sort_by_key(|(replica, _)| *replica);
    assert_eq!(
        reasons,
        [("duel", Rejection::Phase), ("hub", Rejection::Full)]
    );
    for request in [
        RouteRequest {
            group: Some("duels".into()),
            ..RouteRequest::default()
        },
        RouteRequest {
            instance: Some("duel".into()),
            ..RouteRequest::default()
        },
    ] {
        let named = policy.evaluate(&request, &entries, 1);
        assert_eq!(named.selected.unwrap().replica, "duel");
    }
}

#[test]
fn direct_and_automatic_routes_never_relax_health_or_capacity_checks() {
    let policy = CompiledPolicy::default();
    let base = lobby("only", 5, 0);
    for (candidate, reason) in [
        (
            Replica {
                lease_until: Some(99),
                ..base.clone()
            },
            Rejection::Expired,
        ),
        (
            Replica {
                online: false,
                ..base.clone()
            },
            Rejection::Offline,
        ),
        (
            Replica {
                ready: false,
                ..base.clone()
            },
            Rejection::Unready,
        ),
        (
            Replica {
                protocol: 1,
                ..base.clone()
            },
            Rejection::Protocol,
        ),
        (
            Replica {
                blocked: true,
                ..base.clone()
            },
            Rejection::Blocked,
        ),
        (
            Replica {
                failed: true,
                ..base.clone()
            },
            Rejection::Failed,
        ),
        (
            Replica {
                draining: true,
                ..base.clone()
            },
            Rejection::Draining,
        ),
        (
            Replica {
                phase: Some("DRAINING".into()),
                ..base.clone()
            },
            Rejection::Draining,
        ),
        (
            Replica {
                connections: None,
                ..base.clone()
            },
            Rejection::UnknownOccupancy,
        ),
        (
            Replica {
                participant_limit: Some(1),
                ..base.clone()
            },
            Rejection::UnknownOccupancy,
        ),
        (
            Replica {
                pending: u32::MAX,
                ..base.clone()
            },
            Rejection::Full,
        ),
        (
            Replica {
                weight: 0,
                ..base.clone()
            },
            Rejection::Blocked,
        ),
    ] {
        for purpose in [
            Purpose::Join,
            Purpose::Reconnect,
            Purpose::StaffMove,
            Purpose::Fallback,
            Purpose::QuickJoin,
            Purpose::PartyMove,
            Purpose::Follow,
        ] {
            let request = RouteRequest {
                purpose,
                instance: Some("only".into()),
                ..RouteRequest::default()
            };
            let decision = policy.evaluate(&request, std::slice::from_ref(&candidate), 99);
            assert_eq!(decision.outcome, Outcome::NoDestination);
            assert!(decision.selected.is_none() && decision.fallback_order.is_empty());
            assert_eq!(decision.rejected[0].reason, reason);
        }
    }
}

#[test]
fn simulation_and_live_decisions_match_without_mutating_the_capture_or_metrics() {
    let mut registry = Registry::default();
    let metrics = RoutingMetrics::new(&mut registry).unwrap();
    let policy = CompiledPolicy::default();
    let request = RouteRequest {
        group: Some("hubs".into()),
        ..RouteRequest::default()
    };
    let mut entries = [lobby("a", 9, 0), lobby("b", 18, 3)];
    for drained in [false, true] {
        for b in &mut entries {
            b.draining = drained;
        }
        let capture = entries.clone();
        let before = registry.render_prometheus();
        let simulation = policy.evaluate(&request, &entries, 123);
        assert_eq!(registry.render_prometheus(), before);
        assert_eq!(simulation, policy.route(&request, &entries, 123, &metrics));
        assert_eq!(entries, capture);
        assert_eq!(simulation.selected.is_none(), drained);
        assert_eq!(policy.evaluate(&request, &entries, 123), simulation);
    }
    let report = registry.render_prometheus();
    assert!(report.contains("atoll_routing_decisions_total 2\n"));
    assert!(report.contains("atoll_routing_no_destination_total 1\n"));
    assert!(report.contains("atoll_routing_rejected_draining_total 2\n"));
}

#[test]
fn no_implicit_access_to_unclassified_servers_and_no_relaxing_pins_on_retry() {
    let policy = CompiledPolicy::default();
    let entries = [
        Replica {
            lobby: false,
            ..lobby("build", 10, 0)
        },
        Replica {
            release: Some("new".into()),
            ..lobby("changed", 10, 0)
        },
        Replica {
            release: Some("old".into()),
            ..lobby("old", 10, 0)
        },
    ];
    let request = RouteRequest {
        release: Some("old".into()),
        excluded: vec!["old".into()],
        ..RouteRequest::default()
    };
    let failed = policy.evaluate(&request, &entries, 1);
    assert_eq!(failed.outcome, Outcome::NoDestination);
    assert_eq!(
        failed.rejected.iter().map(|r| r.reason).collect::<Vec<_>>(),
        [Rejection::Phase, Rejection::Release, Rejection::Excluded]
    );
    let recovery = policy.evaluate(&request.fallback(), &entries, 1);
    assert!(recovery.selected.is_none());
    let direct = RouteRequest {
        instance: Some("build".into()),
        purpose: Purpose::StaffMove,
        ..RouteRequest::default()
    };
    let transfer = policy.evaluate(&direct, &entries, 1);
    assert_eq!(transfer.selected.unwrap().replica, "build");
    assert_eq!(transfer.fallback_order.len(), 2);
}

#[test]
fn comparison_handles_full_width_inputs_without_rounding_or_overflow() {
    let policy = CompiledPolicy::default();
    let entries = [
        Replica {
            weight: u32::MAX,
            ..lobby("a", u32::MAX, u32::MAX - 1)
        },
        Replica {
            weight: u32::MAX,
            ..lobby("b", u32::MAX - 1, u32::MAX - 2)
        },
    ];
    let selected = policy.evaluate(&RouteRequest::default(), &entries, 42);
    assert_eq!(selected.selected.unwrap().replica, "b");
    let request = RouteRequest {
        party_size: u32::MAX,
        ..RouteRequest::default()
    };
    let full = policy.evaluate(&request, &entries, 42);
    assert!(full.selected.is_none());
    assert_eq!(full.rejected.len(), 2);
}

#[test]
fn an_unmatched_request_cannot_use_an_implicit_default() {
    let mut clause = rule("support", Selection::Lobby);
    clause.when.permissions.push("support".into());
    let policy = CompiledPolicy::compile(
        1,
        &RuleSet {
            rules: vec![clause],
        },
    )
    .unwrap();
    let denied = policy.evaluate(&RouteRequest::default(), &[lobby("hub", 5, 0)], 1);
    assert_eq!(denied.matched_rule, None);
    assert_eq!(denied.outcome, Outcome::NoDestination);
    assert_eq!(denied.rejected[0].reason, Rejection::NoRule);
}

#[test]
fn a_waiting_room_needs_a_rule_that_leads_to_its_own_group() {
    let at = |host: &str, group: Option<&str>, permission: Option<&str>, selection| {
        let mut clause = rule(host, selection);
        clause.when.host = Some(host.into());
        clause.when.permissions = permission.into_iter().map(Into::into).collect();
        clause.group = group.map(Into::into);
        clause
    };
    let policy = CompiledPolicy::compile(
        1,
        &RuleSet {
            rules: vec![
                at("hill.example", Some("hill"), None, Selection::Game),
                at("open.example", None, None, Selection::Auto),
                at("moved.example", Some("other"), None, Selection::Game),
                at("lobby.example", None, None, Selection::Lobby),
                at("shut.example", None, None, Selection::Deny),
                at("team.example", None, Some("team"), Selection::Game),
            ],
        },
    )
    .unwrap();
    let leads = |host: &str, permissions: &[&str]| {
        policy.leads_to_group(&RouteRequest {
            host: host.into(),
            group: Some("hill".into()),
            permissions: permissions.iter().map(|&p| p.into()).collect(),
            ..RouteRequest::default()
        })
    };
    assert!(leads("hill.example", &[]) && leads("Open.example.", &[]));
    for host in [
        "moved.example",
        "lobby.example",
        "shut.example",
        "none.example",
    ] {
        assert!(!leads(host, &[]), "{host}");
    }
    assert!(!leads("team.example", &[]) && leads("team.example", &["team"]));
}
