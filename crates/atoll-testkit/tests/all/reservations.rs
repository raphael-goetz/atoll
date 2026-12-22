//! Step 52. Named players, one authority clock and independent edge handles.

use std::{
    sync::{
        Arc, Barrier,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use atoll_control::admission::{Authority, Candidate};
use atoll_observe::Registry;
use atoll_routing::{
    Purpose, Replica, RouteRequest,
    seats::{Claim, Limits, Member, PartyRevision, RequestId, SeatError, SeatMetrics, Status},
};
use atoll_types::{PlayerId, Timestamp, players::SessionEpoch, social::PartyId};
use ulid::Ulid;
use uuid::Uuid;

fn player(id: u128) -> Member {
    Member {
        player: PlayerId(Uuid::from_u128(id)),
        epoch: SessionEpoch::generate(),
        reference: None,
    }
}

fn lobby(name: &str, capacity: u32) -> Replica {
    Replica {
        replica: name.into(),
        ready: true,
        capacity,
        connections: Some(0),
        participants: Some(0),
        ..Default::default()
    }
}

fn authority(limits: Limits) -> (Authority, Arc<AtomicU64>) {
    let clock = Arc::new(AtomicU64::new(0));
    let now = clock.clone();
    let start = Timestamp::now();
    // Offsets stay far below the timestamp range in these scenarios.
    let authority = Authority::local(limits, move || {
        start
            .checked_add(Duration::from_secs(now.load(Ordering::SeqCst)))
            .unwrap_or(start)
    });
    (authority, clock)
}

/// A request ID minted by a caller whose clock reads `offset` seconds after
/// the start of the scenario, like the authority's virtual clock.
fn minted(start: Timestamp, offset: u64) -> Option<RequestId> {
    let at = start.checked_add(Duration::from_secs(offset))?;
    let ms = u64::try_from(at.into_jiff().as_millisecond()).ok()?;
    let random = RequestId::generate().into_ulid().random();
    Some(RequestId::from_ulid(Ulid::from_parts(ms, random)))
}

fn hold(auth: &Authority, member: Member, dest: &Replica) -> Result<Claim, SeatError> {
    auth.reserve(
        RequestId::generate(),
        member,
        &RouteRequest::default(),
        dest,
        true,
    )
}

fn occupy(auth: &Authority, member: Member, dest: &Replica) -> Result<Claim, SeatError> {
    let claim = hold(auth, member, dest)?;
    auth.redeem(&claim)?;
    auth.confirm(&claim, member.epoch)?;
    Ok(claim)
}

#[test]
fn forty_joins_on_three_edges_at_fifty_eight_of_sixty() {
    for (global, expected) in [(60, 2), (59, 1)] {
        let (auth, _) = authority(Limits {
            connections: global,
            ..Default::default()
        });
        let edges = [auth.clone(), auth.clone(), auth.clone()];
        let dest = Replica {
            connections: Some(58),
            participants: Some(58),
            participant_limit: Some(60),
            phase: Some("waiting".into()),
            lobby: false,
            ..lobby("round", 60)
        };
        let barrier = Barrier::new(40);
        let claims: Vec<_> = thread::scope(|scope| {
            let jobs: Vec<_> = (0..40)
                .map(|i| {
                    let edge = &edges[i % 3];
                    let dest = &dest;
                    let start = &barrier;
                    scope.spawn(move || {
                        start.wait();
                        hold(edge, player(i as u128 + 1), dest)
                    })
                })
                .collect();
            jobs.into_iter()
                .filter_map(|job| match job.join().unwrap() {
                    Ok(c) => Some(c),
                    Err(SeatError::Full | SeatError::GlobalFull) => None,
                    Err(reason) => panic!("unexpected failure {reason}"),
                })
                .collect()
        });
        assert_eq!(claims.len(), expected);
        for claim in claims {
            auth.redeem(&claim).unwrap();
            auth.confirm(&claim, claim.member.epoch).unwrap();
            auth.confirm(&claim, claim.member.epoch).unwrap();
        }
        let view = auth.inspect().unwrap();
        assert_eq!((view.held, view.occupied), (0, expected as u32));
        assert!(hold(&auth, player(43), &dest).is_err());
    }
}

#[test]
fn last_team_is_atomic_against_membership_revisions_and_replay() {
    let (auth, _) = authority(Limits::default());
    let teams = [[player(1), player(2)], [player(3), player(4)]];
    let parties = teams.map(|members| {
        let party = PartyRevision {
            party: PartyId::generate(),
            revision: 2,
        };
        auth.publish_party(party, members.to_vec()).unwrap();
        party
    });
    let route = RouteRequest {
        purpose: Purpose::PartyMove,
        party_size: 2,
        ..Default::default()
    };
    let dest = lobby("arena", 3);
    let stale = PartyRevision {
        revision: 1,
        ..parties[0]
    };
    let reserve =
        |id, party, members: &[Member]| auth.reserve_party(id, party, members, &route, &dest, true);
    assert_eq!(
        reserve(RequestId::generate(), stale, &teams[0]),
        Err(SeatError::Party)
    );
    assert_eq!(
        reserve(RequestId::generate(), parties[0], &teams[1]),
        Err(SeatError::Party)
    );
    assert_eq!(auth.inspect().unwrap().held, 0);
    let ids = [RequestId::generate(), RequestId::generate()];
    let barrier = Barrier::new(2);
    let race = |i: usize| {
        barrier.wait();
        reserve(ids[i], parties[i], &teams[i])
    };
    let results = thread::scope(|scope| {
        let a = scope.spawn(|| race(0));
        let b = race(1);
        [a.join().unwrap(), b]
    });
    let winner = usize::from(results[0].is_err());
    assert_eq!(results[1 - winner], Err(SeatError::Full));
    let claims = results[winner].as_ref().unwrap();
    assert_eq!(claims[0].reservation, claims[1].reservation);
    for _ in 0..100 {
        assert_eq!(
            reserve(ids[winner], parties[winner], &teams[winner]),
            Err(SeatError::Replay)
        );
    }
    assert_eq!(auth.inspect().unwrap().held, 2);
    for claim in claims {
        auth.release(claim).unwrap();
    }
    assert_eq!(auth.inspect().unwrap().held, 0);
}

#[test]
fn role_limits_and_global_counts_span_lobbies_during_moves() {
    let (auth, _) = authority(Limits {
        participants: 1,
        spectators: 1,
        connections: 2,
        ..Default::default()
    });
    let source = Replica {
        participant_limit: Some(1),
        spectator_limit: Some(1),
        ..lobby("a", 3)
    };
    let next = lobby("b", 20);
    let owner = player(1);
    let first = occupy(&auth, owner, &source).unwrap();
    assert_eq!(hold(&auth, player(2), &source), Err(SeatError::Full));
    assert_eq!(hold(&auth, player(2), &next), Err(SeatError::GlobalFull));
    let mut watch = RouteRequest {
        player_state: Some("spectator".into()),
        ..Default::default()
    };
    let spectate =
        |route: &RouteRequest| auth.reserve(RequestId::generate(), player(3), route, &source, true);
    assert_eq!(spectate(&watch), Err(SeatError::Ineligible));
    watch.permissions.push("network.spectate".into());
    let spectator = spectate(&watch).unwrap();
    assert_eq!(spectate(&watch), Err(SeatError::Conflict));
    let route = RouteRequest {
        purpose: Purpose::StaffMove,
        ..Default::default()
    };
    let request = RequestId::generate();
    let moving = auth.reserve(request, owner, &route, &next, true).unwrap();
    assert_eq!(auth.status(&first).unwrap(), Status::Occupied);
    auth.redeem(&moving).unwrap();
    let epoch = SessionEpoch::generate();
    for _ in 0..100 {
        auth.confirm(&moving, epoch).unwrap();
        assert_eq!(
            auth.reserve(request, owner, &route, &next, true),
            Err(SeatError::Replay)
        );
        auth.release(&first).unwrap();
    }
    assert_eq!(auth.status(&moving).unwrap(), Status::Occupied);
    assert_eq!(
        auth.reserve(RequestId::generate(), owner, &route, &source, true),
        Err(SeatError::Stale)
    );
    assert_eq!(auth.inspect().unwrap().occupied, 1);
    auth.release(&spectator).unwrap();
}

#[test]
fn pack_budget_is_pinned_bounded_and_cannot_renew_an_existing_claim() {
    let (auth, clock) = authority(Limits {
        hold_seconds: 45,
        replay_seconds: 60,
        ..Default::default()
    });
    let owner = player(1);
    let id = RequestId::generate();
    let reserve = |dest: &Replica, seconds| {
        auth.reserve_routed_with_packs(
            id,
            owner,
            &RouteRequest::default(),
            Candidate {
                replica: dest,
                includes_local: true,
                policy: Arc::default(),
                reclaim: false,
            },
            Duration::from_secs(seconds),
        )
    };
    let mut dest = lobby("packs", 1);
    assert_eq!(reserve(&dest, 1), Err(SeatError::Ineligible));
    dest.release = Some("published".into());
    assert_eq!(reserve(&dest, 26), Err(SeatError::Ineligible));
    let claim = reserve(&dest, 25).unwrap();
    auth.redeem(&claim).unwrap();
    clock.store(46, Ordering::SeqCst);
    assert_eq!(auth.inspect().unwrap().held, 1);
    assert_eq!(reserve(&dest, 25), Err(SeatError::Replay));
    assert_eq!(reserve(&dest, 15), Err(SeatError::Conflict));
    clock.store(60, Ordering::SeqCst);
    assert_eq!(auth.confirm(&claim, owner.epoch), Err(SeatError::Expired));
    assert_eq!(auth.inspect().unwrap().held, 0);
}

#[test]
fn expiry_generation_phase_and_claimant_are_independent_fences() {
    let (auth, clock) = authority(Limits {
        hold_seconds: 5,
        ..Default::default()
    });
    let mut dest = lobby("lobby", 1);
    let claim = hold(&auth, player(1), &dest).unwrap();
    for member in [player(2), player(1)] {
        let forged = Claim {
            member,
            ..claim.clone()
        };
        assert_eq!(auth.redeem(&forged), Err(SeatError::Stale));
    }
    auth.redeem(&claim).unwrap();
    clock.store(5, Ordering::SeqCst);
    assert_eq!(
        auth.confirm(&claim, claim.member.epoch),
        Err(SeatError::Expired)
    );
    assert_eq!(auth.inspect().unwrap().held, 0);
    let next = hold(&auth, player(2), &dest).unwrap();
    auth.release(&claim).unwrap();
    assert_eq!(auth.inspect().unwrap().held, 1);
    dest.phase = Some("locked".into());
    auth.publish_directory(vec![dest.clone()], true).unwrap();
    assert_eq!(auth.redeem(&next), Err(SeatError::Stale));
    dest.generation += 1;
    auth.publish_directory(vec![dest.clone()], true).unwrap();
    assert_eq!(auth.status(&next).unwrap(), Status::Released);
    assert_eq!(auth.redeem(&next), Err(SeatError::Stale));
    let replacement = hold(&auth, player(3), &dest).unwrap();
    auth.release(&replacement).unwrap();
    assert_eq!(auth.inspect().unwrap().held, 0);
}

#[test]
fn unchanged_heartbeat_cannot_resolve_arrival_or_open_a_partitioned_authority() {
    let (auth, clock) = authority(Limits::default());
    let mut metrics = Registry::default();
    let auth = auth.with_metrics(SeatMetrics::new(&mut metrics).unwrap());
    let home = lobby("a", 4);
    let away = lobby("b", 4);
    let connected = occupy(&auth, player(1), &home).unwrap();
    let pending = hold(&auth, player(2), &home).unwrap();
    auth.redeem(&pending).unwrap();
    auth.uncertain(&pending).unwrap();
    let other = occupy(&auth, player(3), &home).unwrap();
    auth.release(&other).unwrap();
    auth.publish_directory(vec![home.clone(), away.clone()], true)
        .unwrap();
    clock.store(31, Ordering::SeqCst);
    assert_eq!(
        hold(&auth, pending.member, &away),
        Err(SeatError::Uncertain)
    );
    auth.suspend().unwrap();
    assert_eq!(auth.available(), Err(SeatError::Unavailable));
    assert_eq!(hold(&auth, player(4), &away), Err(SeatError::Unavailable));
    assert_eq!(auth.status(&connected).unwrap(), Status::Occupied);
    assert_eq!(
        auth.resume(std::slice::from_ref(&connected)),
        Err(SeatError::Uncertain)
    );
    let text = metrics.render_prometheus();
    assert!(text.contains("atoll_reservation_held_seats 1\n"));
    assert!(text.contains("atoll_reservation_oldest_age_seconds 31\n"));
    assert!(text.contains("atoll_reservation_failures_unavailable_total 2\n"));
    assert!(!auth.needs_reconciliation());
    assert_eq!(
        auth.resume_after_failure(std::slice::from_ref(&connected)),
        Err(SeatError::Unavailable)
    );
    assert_eq!(auth.reconcile(&pending, None).unwrap(), Status::Released);
    assert_eq!(auth.resume(&[]), Err(SeatError::Stale));
    auth.resume(std::slice::from_ref(&connected)).unwrap();
    assert_eq!(auth.reconcile(&connected, None).unwrap(), Status::Occupied);
    assert_eq!(auth.inspect().unwrap().occupied, 1);
    hold(&auth, pending.member, &away).unwrap();
    assert!(
        metrics
            .render_prometheus()
            .contains("atoll_reservation_reconciliations_total 3\n")
    );
}

#[test]
fn edge_loss_grants_expire_and_require_fresh_policy_and_runtime() {
    let (auth, clock) = authority(Limits {
        reconnect_seconds: 10,
        connections: 1,
        ..Default::default()
    });
    let dest = lobby("game", 1);
    let owner = player(1);
    let lost = occupy(&auth, owner, &dest).unwrap();
    auth.edge_lost(&lost).unwrap();
    assert_eq!(hold(&auth, player(2), &dest), Err(SeatError::Full));
    let returning = player(1);
    let route = RouteRequest {
        purpose: Purpose::Reconnect,
        ..Default::default()
    };
    let reclaim = |member, replica: &Replica| {
        auth.reserve(RequestId::generate(), member, &route, replica, true)
    };
    assert_eq!(reclaim(owner, &dest), Err(SeatError::Stale));
    let blocked = Replica {
        blocked: true,
        ..dest.clone()
    };
    assert_eq!(reclaim(returning, &blocked), Err(SeatError::Ineligible));
    let ended = Replica {
        phase: Some("ended".into()),
        ..dest.clone()
    };
    assert_eq!(reclaim(returning, &ended), Err(SeatError::Stale));
    clock.store(9, Ordering::SeqCst);
    assert_eq!(auth.grant(owner.player).unwrap(), Some(dest.target()));
    let back = reclaim(returning, &dest).unwrap();
    auth.redeem(&back).unwrap();
    auth.confirm(&back, returning.epoch).unwrap();
    auth.release(&lost).unwrap();
    assert_eq!(auth.status(&back).unwrap(), Status::Occupied);
    auth.edge_lost(&back).unwrap();
    clock.store(18, Ordering::SeqCst);
    auth.edge_lost(&back).unwrap();
    clock.store(19, Ordering::SeqCst);
    assert_eq!(auth.grant(owner.player).unwrap(), None);
    // The edge ranked a protected return just before the deadline. The
    // writer sees an empty destination, but no remaining right to reclaim.
    assert_eq!(
        auth.reserve_routed(
            RequestId::generate(),
            player(1),
            &route,
            Candidate {
                replica: &dest,
                includes_local: true,
                policy: Arc::default(),
                reclaim: true,
            },
        ),
        Err(SeatError::Stale)
    );
    hold(&auth, player(2), &dest).unwrap();
    assert_eq!(reclaim(player(1), &dest), Err(SeatError::Full));
}

#[test]
fn redemption_races_cancellation_deadline_and_generation_replacement() {
    for round in 0..24 {
        let (auth, clock) = authority(Limits {
            connections: 1,
            hold_seconds: 1,
            ..Default::default()
        });
        let mut dest = lobby("arena", 1);
        let claim = hold(&auth, player(1), &dest).unwrap();
        let start = Barrier::new(4);
        let attempt = || {
            start.wait();
            if auth.redeem(&claim).is_ok() {
                let _ = auth.confirm(&claim, claim.member.epoch);
                return true;
            }
            false
        };
        let successes = thread::scope(|scope| {
            let jobs = [
                scope.spawn(attempt),
                scope.spawn(attempt),
                scope.spawn(attempt),
            ];
            start.wait();
            match round % 3 {
                0 => auth.release(&claim).unwrap(),
                1 => {
                    clock.store(1, Ordering::SeqCst);
                    auth.refresh().unwrap();
                }
                _ => {
                    dest.generation += 1;
                    auth.publish_directory(vec![dest.clone()], true).unwrap();
                }
            }
            jobs.into_iter()
                .map(|job| usize::from(job.join().unwrap()))
                .sum::<usize>()
        });
        assert!(successes <= 1);
        let view = auth.inspect().unwrap();
        assert_eq!(view.held, 0);
        if view.occupied != 0 {
            // Confirmation may beat the exclusive deadline. The other
            // outcomes must always fence a late confirmation.
            assert_eq!(round % 3, 1);
            assert_eq!(view.occupied, 1);
            assert_eq!(hold(&auth, player(2), &dest), Err(SeatError::Full));
            auth.release(&claim).unwrap();
        }
        let next = hold(&auth, player(2), &dest).unwrap();
        assert!(auth.confirm(&claim, claim.member.epoch).is_err());
        assert_eq!(auth.status(&next).unwrap(), Status::Held);
        assert_eq!(auth.inspect().unwrap().held, 1);
    }
}

#[test]
fn restart_and_retry_never_mint_more_reconnect_time() {
    for delay in [9, 10, 300] {
        let (auth, clock) = authority(Limits {
            reconnect_seconds: 10,
            ..Default::default()
        });
        let dest = lobby("a", 1);
        let claim = occupy(&auth, player(1), &dest).unwrap();
        clock.store(60, Ordering::SeqCst);
        auth.refresh().unwrap();
        clock.store(60 + delay, Ordering::SeqCst);
        auth.recover_local_edge().unwrap();
        assert_eq!(
            auth.grant(claim.member.player).unwrap().is_some(),
            delay < 10
        );
        clock.store(70 + delay, Ordering::SeqCst);
        auth.recover_local_edge().unwrap();
        assert_eq!(auth.inspect().unwrap().held, 0);
        auth.suspend().unwrap();
        auth.recover_local_edge().unwrap();
        assert_eq!(auth.available(), Err(SeatError::Unavailable));
        auth.resume(&[]).unwrap();
        let late = occupy(&auth, player(2), &dest).unwrap();
        clock.store(90 + delay, Ordering::SeqCst);
        // The socket closed before a store outage delayed its cleanup.
        auth.edge_lost_at(
            &late,
            late.expires_at
                .checked_sub(Duration::from_secs(30))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(auth.inspect().unwrap().held, 0);
    }
}

#[test]
fn reclaim_credits_only_the_named_attachment_in_an_unchanged_report() {
    let (auth, _) = authority(Limits {
        connections: 60,
        ..Default::default()
    });
    let mut dest = lobby("a", 60);
    dest.connections = Some(59);
    dest.participants = Some(59);
    let first = occupy(&auth, player(1), &dest).unwrap();
    dest.connections = Some(60);
    dest.participants = Some(60);
    auth.publish_directory(vec![dest.clone()], true).unwrap();
    auth.edge_lost(&first).unwrap();
    assert_eq!(hold(&auth, player(2), &dest), Err(SeatError::Full));
    let route = RouteRequest {
        purpose: Purpose::Reconnect,
        ..Default::default()
    };
    let back = auth
        .reserve(RequestId::generate(), player(1), &route, &dest, true)
        .unwrap();
    auth.redeem(&back).unwrap();
    auth.confirm(&back, back.member.epoch).unwrap();
    assert_eq!(auth.inspect().unwrap().occupied, 1);
    assert_eq!(hold(&auth, player(3), &dest), Err(SeatError::Full));
}

#[test]
fn replays_are_fenced_for_the_window_and_refused_after_it() {
    let (auth, clock) = authority(Limits {
        replay_seconds: 60,
        ..Default::default()
    });
    let start = Timestamp::now();
    let mut metrics = Registry::default();
    let auth = auth.with_metrics(SeatMetrics::new(&mut metrics).unwrap());
    let dest = lobby("lobby", 4);
    let owner = player(1);
    let route = RouteRequest::default();
    let id = minted(start, 0).unwrap();
    let claim = auth.reserve(id, owner, &route, &dest, true).unwrap();
    for _ in 0..100 {
        assert_eq!(
            auth.reserve(id, owner, &route, &dest, true),
            Err(SeatError::Replay)
        );
    }
    // Releasing the seat does not forget the request inside the window.
    auth.release(&claim).unwrap();
    clock.store(59, Ordering::SeqCst);
    assert_eq!(
        auth.reserve(id, owner, &route, &dest, true),
        Err(SeatError::Replay)
    );
    // After the window the receipt may be pruned. The ID is refused by its
    // own timestamp and never applied a second time.
    clock.store(61, Ordering::SeqCst);
    for _ in 0..100 {
        assert_eq!(
            auth.reserve(id, owner, &route, &dest, true),
            Err(SeatError::RequestExpired)
        );
    }
    assert_eq!(auth.inspect().unwrap().held, 0);
    // A fresh request prunes the old receipt. The old ID stays refused.
    let fresh = minted(start, 61).unwrap();
    let next = auth.reserve(fresh, owner, &route, &dest, true).unwrap();
    assert_eq!(
        auth.reserve(id, owner, &route, &dest, true),
        Err(SeatError::RequestExpired)
    );
    assert_eq!(auth.inspect().unwrap().held, 1);
    // An ID dated well ahead of the authority clock is refused as well.
    assert_eq!(
        auth.reserve(
            minted(start, 61 + 301).unwrap(),
            player(2),
            &route,
            &dest,
            true
        ),
        Err(SeatError::RequestExpired)
    );
    auth.release(&next).unwrap();
    assert!(
        metrics
            .render_prometheus()
            .contains("atoll_reservation_failures_request_expired_total 102\n")
    );
}
