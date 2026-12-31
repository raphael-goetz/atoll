use super::*;
use atoll_control::GameRecord;

impl Room {
    async fn send_start(&self) -> (Value, Value) {
        let claims = self.collect().await;
        for claim in &claims {
            self.seats.redeem(claim).unwrap();
            self.seats.confirm(claim, claim.member.epoch).unwrap();
        }
        self.advance();
        assert_eq!(self.command().await["action"]["start"]["match_id"], 7);
        let lease = &self.seats.inspect_queues().unwrap().matches[0];
        assert_eq!(lease.phase, MatchPhase::Starting);
        let assignment = self.f.node.poll(&self.host).await["assignments"][0].clone();
        let digest = assignment["manifest"]["game"].as_str().unwrap();
        let player = self.players[0].player;
        let record = json!({
            "key": GameRecord::key_of(lease.instance, lease.generation, "ring", digest, 7, 1),
            "match_id":7,"game":"ring","version":"1","digest":digest,"round":1,
            "outcome":"finished","winner":"red","summary":"",
            "placements":[{"player":player,"rank":1,"score":2}],
            "stats":[{"player":player,"stat":"wins","delta":1}]
        });
        (assignment, record)
    }

    async fn start_game(&self) -> (Value, Value) {
        let result = self.send_start().await;
        self.report(Some(3), Some("running")).await;
        self.advance();
        assert_eq!(
            self.seats.inspect_queues().unwrap().matches[0].phase,
            MatchPhase::Running
        );
        result
    }
}

#[tokio::test]
async fn a_short_start_returns_only_the_connected_player_to_the_same_room() {
    for (menu, failed_start) in [(false, false), (false, true), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let room = Room::start(&dir, "arena", Some(b"component"), 2, menu).await;
        let (assignment, mut record) = room.start_game().await;
        let other = room
            .seats
            .active_claims()
            .unwrap()
            .into_iter()
            .find(|(claim, _)| claim.member == room.players[1])
            .unwrap()
            .0;
        room.seats.edge_lost(&other).unwrap();
        record["winner"] = Value::Null;
        record["stats"] = json!([]);
        record["placements"] = json!([]);
        if failed_start {
            let now = Timestamp::now();
            record["result_at"] = json!(now);
            record["sealed_at"] = json!(now);
            record["summary"] = json!("Could not start. Return players to the queue.");
        }
        let report = json!({
            "network_id":room.f.network, "node_id":room.f.node.id, "instance_id":assignment["id"],
            "generation":assignment["generation"], "records":[record]
        });
        let node = room.f.node.client(&room.host);
        assert_eq!(
            node.change(control::NODE_RESULTS, report.clone()).await["stored"],
            1
        );
        let view = room.seats.inspect_queues().unwrap();
        assert_eq!(view.matches[0].phase, MatchPhase::Closing);
        if !failed_start {
            assert!(view.tickets.is_empty(), "a blank finish is a normal end");
            continue;
        }
        assert_eq!(view.retained, 1);
        room.advance();
        room.report(Some(4), None).await;
        room.advance();
        let (key, position) = room
            .seats
            .enqueue_at(
                room.players[0],
                &Entrance::Fallback {
                    host: "hub.example".into(),
                },
                &[],
                Default::default(),
            )
            .unwrap();
        assert!(position.room);
        assert_eq!(position.menu_host.is_some(), menu);
        assert_eq!(position.group, Some(view.matches[0].group));
        assert_eq!(
            node.change(control::NODE_RESULTS, report).await["duplicates"],
            1
        );
        assert!(room.seats.queue_position(key, true).unwrap().room);
        assert_eq!(room.seats.inspect_queues().unwrap().tickets.len(), 1);
    }
}

#[tokio::test]
async fn a_score_before_the_start_heartbeat_fences_even_a_reconnect_in_progress() {
    for loading in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let room = Room::with_kind(&dir, "arena", Some(b"component")).await;
        let (assignment, record) = room.send_start().await;
        let first = room.players[0];
        let (original, _) = room
            .seats
            .active_claims()
            .unwrap()
            .into_iter()
            .find(|(claim, _)| claim.member == first)
            .unwrap();
        room.seats.edge_lost(&original).unwrap();
        let member = reconnect::reconnect(&room, first);
        let instances: Vec<Instance> = serde_json::from_value(
            room.host
                .operator()
                .read("instance.list", room.f.group.clone())
                .await,
        )
        .unwrap();
        let replica = instances[0].routing_replica(Timestamp::now());
        let reserve = || {
            room.seats.reserve_routed(
                atoll_routing::seats::RequestId::generate(),
                member,
                &RouteRequest {
                    purpose: Purpose::Reconnect,
                    instance: Some(replica.replica.clone()),
                    ..Default::default()
                },
                admission::Candidate {
                    replica: &replica,
                    includes_local: true,
                    policy: Default::default(),
                    reclaim: true,
                },
            )
        };
        let loading = loading.then(|| {
            let claim = reserve().unwrap();
            room.seats.redeem(&claim).unwrap();
            claim
        });

        let receipt = room.f.node.client(&room.host).change(
            control::NODE_RESULTS,
            json!({
                "network_id":room.f.network, "node_id":room.f.node.id, "instance_id":assignment["id"],
                "generation":assignment["generation"], "records":[record]
            }),
        ).await;
        assert_eq!(receipt["stored"], 1);
        if let Some(claim) = loading {
            assert_eq!(
                room.seats.confirm(&claim, member.epoch),
                Err(SeatError::Stale)
            );
            room.seats.release(&claim).unwrap();
        } else {
            assert_eq!(reserve(), Err(SeatError::Stale));
        }
        let view = room.seats.inspect_queues().unwrap();
        assert_eq!(view.matches[0].phase, MatchPhase::Closing);
        assert!(view.tickets.is_empty());
        // A late Start acknowledgement can only allow slot cleanup.
        room.report(Some(3), Some("running")).await;
        room.advance();
        assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    }
}

#[tokio::test]
async fn the_final_score_closes_just_its_own_slot_while_both_players_are_connected() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "arena", Some(b"component")).await;
    let (a, record) = room.start_game().await;
    let report = || {
        json!({
            "network_id":room.f.network, "node_id":room.f.node.id, "instance_id":a["id"],
            "generation":a["generation"], "records":[record]
        })
    };
    let node = room.f.node.client(&room.host);
    let plan = node.plan(control::NODE_RESULTS, &report()).await;
    room.advance();
    assert_eq!(
        room.seats.inspect_queues().unwrap().matches[0].phase,
        MatchPhase::Running
    );
    let receipt = node
        .apply(control::NODE_RESULTS, report(), &plan)
        .await
        .unwrap();
    assert_eq!(receipt["stored"], 1);
    assert_eq!(room.seats.inspect().unwrap().occupied, 2);
    room.advance();
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    room.report(Some(4), None).await;
    room.advance();
    assert!(room.seats.inspect_queues().unwrap().matches.is_empty());
    assert_eq!(room.seats.inspect().unwrap().occupied, 0);
    assert_eq!(
        node.change(control::NODE_RESULTS, report()).await["duplicates"],
        1
    );
    room.advance();
    assert_eq!(room.command().await["sequence"], 4);
}

/// Two rounds share one arena. The result of one says nothing about the other.
#[tokio::test]
async fn a_final_score_leaves_the_other_match_of_the_arena_running() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_seats(&dir, "arena", Some(b"component"), 4).await;
    let (a, record) = room.start_game().await;
    let others = ["Third", "Fourth"].map(|name| room.host.login(room.f.network, name));
    let keys = others.map(|p| {
        let key = room.seats.enqueue(p, "play.example", &[]).unwrap();
        (key, true)
    });
    room.seats.queue_positions(&keys).unwrap();
    room.advance();
    assert_eq!(
        room.command().await["action"]["create"]["revision"],
        1,
        "{:?}",
        room.seats.inspect_queues()
    );
    let report = |sequence: u64, state: &'static str| {
        let slot = |id: u32, state: &str| json!({"id":id,"map":"empty","revision":1,"state":state,"resets":0,"players":0});
        room.report_matches(
            Some(json!({"sequence":sequence,"match_id":8})),
            json!([slot(7, "running"), slot(8, state)]),
        )
    };
    report(4, "ready").await;
    room.advance();
    assert_eq!(room.command().await["action"]["game"]["match_id"], 8);
    report(5, "ready").await;
    room.advance();
    let phases = || {
        let mut phases: Vec<_> = room
            .seats
            .inspect_queues()
            .unwrap()
            .matches
            .iter()
            .map(|m| (m.slot, m.phase))
            .collect();
        phases.sort_by_key(|(slot, _)| *slot);
        phases
    };
    assert_eq!(
        phases(),
        [
            (Some(7), MatchPhase::Running),
            (Some(8), MatchPhase::Transferring)
        ]
    );
    room.f
        .node
        .client(&room.host)
        .change(
            control::NODE_RESULTS,
            json!({
                "network_id":room.f.network, "node_id":room.f.node.id, "instance_id":a["id"],
                "generation":a["generation"], "records":[record]
            }),
        )
        .await;
    room.advance();
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    assert_eq!(
        phases(),
        [
            (Some(7), MatchPhase::Closing),
            (Some(8), MatchPhase::Transferring)
        ]
    );
}

#[tokio::test]
async fn refused_start_does_not_authorize_a_score() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "arena", Some(b"component")).await;
    let (a, record) = room.send_start().await;
    room.refuse(3, Some("ready")).await;
    room.advance();
    let report = json!({
        "network_id":room.f.network, "node_id":room.f.node.id, "instance_id":a["id"],
        "generation":a["generation"], "records":[record]
    });
    let node = room.f.node.client(&room.host);
    assert_eq!(
        node.preview(control::NODE_RESULTS, report)
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

#[tokio::test]
async fn a_delayed_score_is_checked_against_the_closed_roster() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "arena", Some(b"component")).await;
    let (a, record) = room.start_game().await;
    let future = Timestamp::now()
        .checked_add(Duration::from_secs(121))
        .unwrap();
    run_once(&room.host.store, room.f.network, future).unwrap();
    assert_eq!(
        room.seats.inspect_queues().unwrap().matches[0].phase,
        MatchPhase::Closing
    );
    // The next fresh sample acknowledges the slot has gone.
    room.advance();
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    room.report(Some(4), None).await;
    room.advance();
    assert!(room.seats.inspect_queues().unwrap().matches.is_empty());
    let node = room.f.node.client(&room.host);
    let report = |record: Value| {
        json!({
            "network_id":room.f.network, "node_id":room.f.node.id, "instance_id":a["id"],
            "generation":a["generation"], "records":[record]
        })
    };
    let mut wrong = record.clone();
    wrong["stats"][0]["player"] = json!(room.host.login(room.f.network, "Another").player);
    assert!(
        node.preview(control::NODE_RESULTS, report(wrong))
            .await
            .is_err()
    );
    assert_eq!(
        node.change(control::NODE_RESULTS, report(record)).await["stored"],
        1
    );
}

#[tokio::test]
async fn placements_and_statistics_must_belong_to_the_roster_that_started() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "arena", Some(b"component")).await;
    let (a, record) = room.start_game().await;
    let stranger = room.host.login(room.f.network, "Elsewhere");
    let node = room.f.node.client(&room.host);
    for field in ["placements", "stats", "winner_player"] {
        let mut wrong = record.clone();
        if field == "winner_player" {
            wrong[field] = json!(stranger.player);
        } else {
            wrong[field][0]["player"] = json!(stranger.player);
        }
        let report = json!({
            "network_id":room.f.network, "node_id":room.f.node.id, "instance_id":a["id"],
            "generation":a["generation"], "records":[wrong]
        });
        let error = node
            .preview(control::NODE_RESULTS, report)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
}

#[tokio::test]
async fn a_refused_start_names_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "arena", Some(b"component")).await;
    let group = serde_json::from_value(room.f.group["group_id"].clone()).unwrap();
    room.send_start().await;
    assert!(room.seats.inspect_queues().unwrap().failures.is_empty());
    room.refuse(3, Some("ready")).await;
    room.advance();
    let view = room.seats.inspect_queues().unwrap();
    assert_eq!(view.matches[0].phase, MatchPhase::Closing);
    let reason = view.matches[0].reason.clone().unwrap();
    assert!(reason.contains("refused to start the round"), "{reason}");
    assert_eq!(view.failures[&group].reason, reason);
}

/// The version before did not write down who started a round.
#[tokio::test]
async fn a_round_that_runs_during_the_upgrade_still_counts() {
    use atoll_store::{Table, WriteTransaction};
    use atoll_types::{InstanceId, NetworkId};

    const STARTS: Table<(NetworkId, InstanceId, u64, u32), Value> =
        Table::new("control.game_starts", 1);
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "arena", Some(b"component")).await;
    let (a, record) = room.start_game().await;
    let key = (
        room.f.network,
        serde_json::from_value(a["id"].clone()).unwrap(),
        a["generation"].as_u64().unwrap(),
        7,
    );
    room.host
        .store
        .write(|tx| tx.delete(STARTS, &key, None))
        .unwrap();
    let report = json!({
        "network_id":room.f.network, "node_id":room.f.node.id, "instance_id":a["id"],
        "generation":a["generation"], "records":[record]
    });
    let node = room.f.node.client(&room.host);
    assert_eq!(
        node.preview(control::NODE_RESULTS, report.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    room.advance();
    assert_eq!(
        node.change(control::NODE_RESULTS, report).await["stored"],
        1
    );
}
