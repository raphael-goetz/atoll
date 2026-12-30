//! Queue order, leases and roster closure share the seat authority's clock.
#![cfg(test)]

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    time::Duration,
};

use atoll_control::{
    admission::Authority,
    queues::{Entrance, QueuePolicy, RoomPolicy},
};
use atoll_routing::{
    Purpose, Replica, RouteRequest,
    seats::{Limits, Member, RequestId, SeatError},
};
use atoll_types::{GroupId, Timestamp, players::SessionEpoch};

fn player(id: u32) -> Member {
    Member {
        player: format!("{id:032x}").parse().unwrap(),
        epoch: SessionEpoch::generate(),
        reference: None,
    }
}

fn clock(policy: QueuePolicy) -> (Authority, Arc<AtomicU64>) {
    clock_with_limits(policy, Limits::default())
}

fn clock_with_limits(policy: QueuePolicy, limits: Limits) -> (Authority, Arc<AtomicU64>) {
    let now = Arc::new(AtomicU64::default());
    let offset = now.clone();
    let start = Timestamp::now();
    let authority = Authority::local(limits, move || {
        start
            .checked_add(Duration::from_secs(offset.load(SeqCst)))
            .unwrap()
    });
    authority.configure_queues(policy).unwrap();
    (authority, now)
}

#[test]
fn priority_ages_into_an_arrival_tie_with_one_snapshot_per_tick() {
    let (a, now) = clock(QueuePolicy {
        update_seconds: 2,
        aging_seconds: 2,
        priorities: [("priority".into(), 255)].into(),
        ..Default::default()
    });
    let old = a.enqueue(player(1), "", &[]).unwrap();
    let first = a.enqueue(player(2), "", &["priority".into()]).unwrap();
    let second = a.enqueue(player(3), "", &["priority".into()]).unwrap();
    let batch = [(old, true), (first, true), (second, true)];
    now.store(2, SeqCst);
    let ranks = || {
        a.queue_positions(&batch)
            .unwrap()
            .positions
            .into_iter()
            .map(|r| r.unwrap().rank.unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(ranks(), [3, 1, 2]);
    let revision = a.inspect_queues().unwrap().rankings;
    now.store(3, SeqCst);
    for _ in 0..50 {
        assert_eq!(ranks(), [3, 1, 2]);
    }
    assert_eq!(a.inspect_queues().unwrap().rankings, revision);
    for t in (15..=510).step_by(15) {
        now.store(t, SeqCst);
        ranks();
    }
    assert_eq!(ranks(), [1, 2, 3]);
    assert!(a.queue_position(old, true).unwrap().may_try);
}

#[test]
fn a_reconnect_preserves_order_until_expiry_and_fences_old_cleanup() {
    let (a, now) = clock(QueuePolicy {
        grace_seconds: 5,
        ..Default::default()
    });
    let key = a.enqueue(player(1), "", &[]).unwrap();
    let next = a.enqueue(player(2), "", &[]).unwrap();
    let original = a.inspect_queues().unwrap().tickets[0].ticket;
    a.leave_queue(key, true).unwrap();
    now.store(1, SeqCst);
    assert!(a.queue_position(next, true).unwrap().may_try);
    let restored = a.enqueue(player(1), "", &[]).unwrap();
    a.leave_queue(key, false).unwrap();
    assert_eq!(a.queue_position(key, true), Err(SeatError::Stale));
    now.store(2, SeqCst);
    assert!(a.queue_position(restored, true).unwrap().may_try);
    assert_eq!(a.inspect_queues().unwrap().tickets[0].ticket, original);
    a.recover_local_edge().unwrap();
    assert_eq!(a.inspect_queues().unwrap().retained, 2);
    now.store(3, SeqCst);
    let next = a.enqueue(player(2), "", &[]).unwrap();
    now.store(7, SeqCst);
    let late = a.enqueue(player(1), "", &[]).unwrap();
    now.store(8, SeqCst);
    assert!(a.queue_position(next, true).unwrap().may_try);
    assert_eq!(a.queue_position(late, true).unwrap().rank, Some(2));
    assert_ne!(a.inspect_queues().unwrap().tickets[1].ticket, original);
    a.leave_queue(late, false).unwrap();
    assert_eq!(a.inspect_queues().unwrap().tickets.len(), 1);
}

fn destination() -> Replica {
    Replica {
        replica: "hub".into(),
        ready: true,
        capacity: 2,
        connections: Some(0),
        participants: Some(0),
        ..Default::default()
    }
}

#[test]
fn readiness_reservation_and_confirmed_arrival_gate_every_release() {
    let (a, _) = clock(QueuePolicy::default());
    let owner = player(1);
    let key = a.enqueue(owner, "", &[]).unwrap();
    let id = a.inspect_queues().unwrap().tickets[0].ticket;
    let reserve = |member, purpose| {
        a.reserve(
            RequestId::generate(),
            member,
            &RouteRequest {
                purpose,
                ..Default::default()
            },
            &destination(),
            true,
        )
    };
    assert_eq!(reserve(owner, Purpose::Join), Err(SeatError::Full));
    assert!(a.queue_position(key, true).unwrap().may_try);
    for purpose in [
        Purpose::Join,
        Purpose::QuickJoin,
        Purpose::StaffMove,
        Purpose::Follow,
        Purpose::Fallback,
        Purpose::Reconnect,
    ] {
        assert_eq!(reserve(player(2), purpose), Err(SeatError::Full));
    }
    for _ in 0..3 {
        let hold = reserve(owner, Purpose::Join).unwrap();
        let state = a.inspect_queues().unwrap();
        assert_eq!((state.queued, state.connecting), (0, 1));
        assert_eq!(state.tickets[0].ticket, id);
        assert!(!a.queue_position(key, true).unwrap().may_try);
        a.release(&hold).unwrap();
        assert!(a.queue_position(key, true).unwrap().may_try);
    }
    a.suspend().unwrap();
    assert!(matches!(
        a.enqueue(player(2), "", &[]),
        Err(SeatError::Unavailable)
    ));
    assert_eq!(reserve(owner, Purpose::Join), Err(SeatError::Unavailable));
    a.resume(&[]).unwrap();
    let hold = reserve(owner, Purpose::Join).unwrap();
    a.redeem(&hold).unwrap();
    assert_eq!(a.inspect_queues().unwrap().connecting, 1);
    a.confirm(&hold, owner.epoch).unwrap();
    assert_eq!(a.inspect().unwrap().occupied, 1);
    assert!(a.inspect_queues().unwrap().tickets.is_empty());
}

fn room() -> RoomPolicy {
    RoomPolicy {
        matchmaking: None,
        host: "play.example".into(),
        group: GroupId::generate(),
        minimum: 2,
        shorten_at: 3,
        capacity: 4,
        countdown_seconds: 10,
        short_seconds: 3,
    }
}

#[test]
fn a_room_host_must_match_the_address_after_normalization() {
    let mut policy = QueuePolicy {
        rooms: vec![room()],
        ..Default::default()
    };
    policy.rooms[0].host.push('.');
    assert!(policy.validate().is_err());
    policy.rooms[0].host.pop();
    let group = policy.rooms[0].group;
    let (a, _) = clock(policy);
    a.enqueue(player(1), "PLAY.EXAMPLE.", &[]).unwrap();
    assert_eq!(a.inspect_queues().unwrap().tickets[0].room, Some(group));
}

#[test]
fn a_late_menu_renewal_restores_only_the_original_ticket_during_grace() {
    let rule = room();
    let (a, now) = clock(QueuePolicy {
        rooms: vec![rule.clone()],
        grace_seconds: 5,
        ..Default::default()
    });
    let member = player(1);
    let (ticket, _) = a
        .enqueue_at(
            member,
            &Entrance::Menu { group: rule.group },
            &[],
            Default::default(),
        )
        .unwrap();
    let original = a.inspect_queues().unwrap().tickets[0].ticket;
    now.store(20, SeqCst);
    let other = a.enqueue(player(2), &rule.host, &[]).unwrap();
    now.store(31, SeqCst);
    assert_eq!(a.queue_position(ticket, true), Err(SeatError::Expired));
    let resume = |who| a.enqueue_at(who, &Entrance::Resume { ticket }, &[], Default::default());
    assert_eq!(resume(player(1)), Err(SeatError::Expired));
    assert_eq!(resume(player(2)), Err(SeatError::Expired));
    for _ in 0..2 {
        assert_eq!(resume(member).unwrap().0, ticket);
    }
    now.store(32, SeqCst);
    assert_eq!(a.queue_position(ticket, true).unwrap().rank, Some(1));
    assert_eq!(a.queue_position(other, true).unwrap().rank, Some(2));
    assert_eq!(a.inspect_queues().unwrap().tickets[0].ticket, original);
    now.store(70, SeqCst);
    assert_eq!(resume(member), Err(SeatError::Expired));
    assert_eq!(a.queue_position(ticket, true), Err(SeatError::Expired));
    assert!(a.inspect_queues().unwrap().tickets.is_empty());
}

#[test]
fn menu_and_address_share_one_line_and_reconnect_keeps_the_chosen_game() {
    let rule = RoomPolicy {
        capacity: 2,
        shorten_at: 2,
        ..room()
    };
    let another = RoomPolicy {
        host: "another.example".into(),
        ..room()
    };
    let (a, now) = clock(QueuePolicy {
        rooms: vec![rule.clone(), another.clone()],
        grace_seconds: 5,
        ..Default::default()
    });
    let click = |id, group| {
        a.enqueue_at(
            player(id),
            &Entrance::Menu { group },
            &[],
            Default::default(),
        )
    };
    assert!(matches!(
        click(1, GroupId::generate()),
        Err(SeatError::Ineligible)
    ));
    let (old, position) = click(1, rule.group).unwrap();
    assert_eq!(position.menu_host.as_ref(), Some(&rule.host));
    let direct = a.enqueue(player(2), &rule.host, &[]).unwrap();
    assert!(matches!(click(3, rule.group), Err(SeatError::Full)));
    assert!(matches!(
        a.enqueue(player(3), &rule.host, &[]),
        Err(SeatError::Full)
    ));
    let before = a.inspect_queues().unwrap().tickets[0].ticket;
    a.leave_queue(old, true).unwrap();
    now.store(1, SeqCst);
    assert!(matches!(
        a.enqueue(player(1), &another.host, &[]),
        Err(SeatError::Ineligible)
    ));
    let (restored, position) = a
        .enqueue_with_position(player(1), "lobby.example", &[])
        .unwrap();
    assert_eq!(position.menu_host.as_ref(), Some(&rule.host));
    assert_eq!(position.group, Some(rule.group));
    a.leave_queue(old, false).unwrap();
    now.store(2, SeqCst);
    let pulse = a
        .queue_positions(&[(restored, true), (direct, true)])
        .unwrap();
    assert_eq!(pulse.queued, 2);
    let first = pulse.positions[0].as_ref().unwrap();
    let second = pulse.positions[1].as_ref().unwrap();
    assert_eq!((first.rank, second.rank), (Some(1), Some(2)));
    assert_eq!(second.menu_host, None);
    assert_eq!(a.inspect_queues().unwrap().tickets[0].ticket, before);
    a.leave_queue(restored, true).unwrap();
    now.store(8, SeqCst);
    let (_, position) = a
        .enqueue_with_position(player(1), "lobby.example", &[])
        .unwrap();
    assert!(!position.room);
    assert_eq!(position.menu_host, None);
}

#[test]
fn cancelling_a_menu_ticket_ends_the_countdown_and_frees_the_place() {
    let rule = room();
    let (a, _) = clock(QueuePolicy {
        rooms: vec![rule.clone()],
        ..Default::default()
    });
    let member = player(1);
    let (menu, _) = a
        .enqueue_at(
            member,
            &Entrance::Menu { group: rule.group },
            &[],
            Default::default(),
        )
        .unwrap();
    let other = a.enqueue(player(2), &rule.host, &[]).unwrap();
    a.queue_positions(&[(menu, true), (other, true)]).unwrap();
    assert!(a.queue_position(other, true).unwrap().remaining.is_some());
    a.leave_queue(menu, false).unwrap();
    let (lobby, position) = a.enqueue_with_position(member, "", &[]).unwrap();
    assert!(!position.room);
    assert_eq!(position.menu_host, None);
    assert_eq!(a.queue_position(other, true).unwrap().remaining, None);
    a.leave_queue(menu, false).unwrap();
    assert!(a.queue_position(lobby, true).is_ok());
    assert_eq!(a.inspect_queues().unwrap().queued, 2);
}

#[test]
fn countdown_shortens_cancels_then_closes_before_a_late_join_and_times_out() {
    let rule = room();
    let (a, now) = clock(QueuePolicy {
        capacity: 1,
        rooms: vec![rule.clone()],
        ..Default::default()
    });
    a.enqueue(player(10), "", &[]).unwrap();
    assert!(matches!(
        a.enqueue(player(20), "", &[]),
        Err(SeatError::GlobalFull)
    ));
    let join = |id| a.enqueue(player(id), "PLAY.example.", &[]);
    let first = join(1).unwrap();
    let second = join(2).unwrap();
    let remaining = |key| a.queue_position(key, true).unwrap().remaining;
    assert_eq!(remaining(first), None);
    assert_eq!(remaining(second), Some(10));
    now.store(1, SeqCst);
    let third = join(3).unwrap();
    assert_eq!(remaining(third), Some(3));
    a.leave_queue(third, false).unwrap();
    a.leave_queue(second, false).unwrap();
    assert_eq!(remaining(first), None);
    let second = join(2).unwrap();
    assert_eq!(remaining(second), Some(10));
    now.store(11, SeqCst);
    assert!(matches!(join(4), Err(SeatError::Full)));
    assert_eq!(remaining(first), Some(0));
    assert!(!a.queue_position(first, true).unwrap().may_try);
    let state = a.inspect_queues().unwrap();
    assert_eq!(state.rooms[&rule.group].locked.len(), 2);
    a.leave_queue(second, false).unwrap();
    assert_eq!(remaining(first), None);
    let second = join(2).unwrap();
    assert_eq!(remaining(second), Some(10));
    // Already attached but not yet ready at lock. This ticket belongs
    // to the next roster, so expiry must not remove it.
    let pending = join(5).unwrap();
    for t in [21, 36, 51, 66] {
        now.store(t, SeqCst);
        assert_eq!(a.queue_position(pending, false).unwrap().remaining, None);
        assert_eq!(remaining(first), Some(0));
        assert_eq!(remaining(second), Some(0));
    }
    now.store(81, SeqCst);
    assert_eq!(a.queue_position(first, true), Err(SeatError::Expired));
    assert_eq!(a.queue_position(pending, true).unwrap().rank, Some(1));
    assert!(join(4).is_ok());
}

#[test]
fn edge_recovery_keeps_grace_when_the_roster_also_expires() {
    let rule = room();
    let (a, now) = clock(QueuePolicy {
        rooms: vec![rule.clone()],
        ..Default::default()
    });
    let keys = [1, 2].map(|id| a.enqueue(player(id), &rule.host, &[]).unwrap());
    for at in [0, 10, 20, 40] {
        now.store(at, SeqCst);
        a.queue_positions(&keys.map(|key| (key, true))).unwrap();
    }
    let before = a.inspect_queues().unwrap();
    assert_eq!(before.rooms[&rule.group].locked.len(), 2);
    now.store(70, SeqCst);
    a.recover_local_edge().unwrap();
    assert_eq!(a.inspect_queues().unwrap().retained, 2);
    a.enqueue(player(1), &rule.host, &[]).unwrap();
    let after = a.inspect_queues().unwrap();
    assert_eq!(after.tickets[0].ticket, before.tickets[0].ticket);
}

#[test]
fn a_player_who_lost_their_server_gets_a_lobby_while_the_mode_is_locked() {
    let rule = room();
    let (a, now) = clock(QueuePolicy {
        rooms: vec![rule.clone()],
        ..Default::default()
    });
    let keys = [1, 2].map(|id| (a.enqueue(player(id), &rule.host, &[]).unwrap(), true));
    a.queue_positions(&keys).unwrap();
    now.store(11, SeqCst);
    a.queue_positions(&keys).unwrap();
    assert_eq!(
        a.inspect_queues().unwrap().rooms[&rule.group].locked.len(),
        2
    );
    let reserve = |purpose, group: String| {
        a.reserve(
            RequestId::generate(),
            player(3),
            &RouteRequest {
                purpose,
                host: rule.host.clone(),
                ..Default::default()
            },
            &Replica {
                group,
                ..destination()
            },
            true,
        )
    };
    let hub = String::new;
    assert_eq!(reserve(Purpose::Join, hub()), Err(SeatError::Full));
    // The way into the mode itself still leads through its queue.
    assert_eq!(
        reserve(Purpose::Fallback, rule.group.to_string()),
        Err(SeatError::Full)
    );
    reserve(Purpose::Fallback, hub()).unwrap();
}

#[test]
fn solo_room_target_is_bound_to_the_closed_roster_and_network_gate() {
    let rule = RoomPolicy {
        minimum: 1,
        shorten_at: 1,
        capacity: 1,
        short_seconds: 0,
        ..room()
    };
    let (a, now) = clock(QueuePolicy {
        rooms: vec![rule.clone()],
        ..Default::default()
    });
    let owner = player(1);
    let mut game = destination();
    game.group = rule.group.to_string();
    let reserve = |dest: &Replica| {
        a.reserve(
            RequestId::generate(),
            owner,
            &RouteRequest {
                purpose: Purpose::QuickJoin,
                host: rule.host.clone(),
                ..Default::default()
            },
            dest,
            true,
        )
    };
    assert_eq!(reserve(&game), Err(SeatError::Full));
    let other = a.enqueue(player(2), "", &[]).unwrap();
    let key = a.enqueue(owner, &rule.host, &[]).unwrap();
    now.store(1, SeqCst);
    // The lobby player is still loading and cannot take a seat yet.
    assert!(a.queue_position(key, true).unwrap().may_try);
    assert_eq!(reserve(&destination()), Err(SeatError::Full));
    reserve(&game).unwrap();
    assert!(a.queue_position(other, true).unwrap().may_try);
}

#[test]
fn a_solo_room_yields_only_a_shared_network_place() {
    for (ready, places) in [(false, 1), (true, 2), (true, 1)] {
        let rule = RoomPolicy {
            minimum: 1,
            shorten_at: 1,
            capacity: 1,
            short_seconds: 0,
            ..room()
        };
        let lobby = GroupId::generate();
        let (a, now) = clock_with_limits(
            QueuePolicy {
                lobby: Some(lobby),
                rooms: vec![rule.clone()],
                ..Default::default()
            },
            Limits {
                participants: places,
                connections: places,
                ..Default::default()
            },
        );
        let hub = Replica {
            ready,
            group: lobby.to_string(),
            ..destination()
        };
        let game = Replica {
            replica: "solo".into(),
            group: rule.group.to_string(),
            lobby: false,
            ..destination()
        };
        a.publish_directory(vec![hub.clone(), game.clone()], true)
            .unwrap();
        let [waiting, playing] = [player(1), player(2)];
        let head = a.enqueue(waiting, "", &[]).unwrap();
        let key = a.enqueue(playing, &rule.host, &[]).unwrap();
        now.store(1, SeqCst);
        assert!(a.queue_position(head, true).unwrap().may_try);
        assert!(a.queue_position(key, true).unwrap().may_try);
        let result = a.reserve(
            RequestId::generate(),
            playing,
            &RouteRequest {
                purpose: Purpose::QuickJoin,
                host: rule.host.clone(),
                group: Some(game.group.clone()),
                ..Default::default()
            },
            &game,
            true,
        );
        if ready && places == 1 {
            assert_eq!(result, Err(SeatError::GlobalFull));
        } else {
            result.unwrap();
        }
        if ready {
            a.reserve(
                RequestId::generate(),
                waiting,
                &RouteRequest {
                    purpose: Purpose::Fallback,
                    ..Default::default()
                },
                &hub,
                true,
            )
            .unwrap();
        }
    }
}

#[test]
fn an_expired_hold_is_retried_but_an_uncertain_arrival_remains_fenced() {
    let (a, now) = clock(QueuePolicy::default());
    let owner = player(1);
    let key = a.enqueue(owner, "", &[]).unwrap();
    let reserve = || {
        a.reserve(
            RequestId::generate(),
            owner,
            &RouteRequest::default(),
            &destination(),
            true,
        )
    };
    a.queue_position(key, true).unwrap();
    let original = a.inspect_queues().unwrap().tickets[0].ticket;
    reserve().unwrap();
    now.store(15, SeqCst);
    assert!(!a.queue_position(key, true).unwrap().may_try);
    now.store(30, SeqCst);
    assert!(a.queue_position(key, true).unwrap().may_try);
    assert_eq!(a.inspect_queues().unwrap().tickets[0].ticket, original);
    let pending = reserve().unwrap();
    a.redeem(&pending).unwrap();
    a.uncertain(&pending).unwrap();
    for t in [45, 60, 75] {
        now.store(t, SeqCst);
        assert!(!a.queue_position(key, true).unwrap().may_try);
    }
    a.reconcile(&pending, None).unwrap();
    now.store(76, SeqCst);
    assert!(a.queue_position(key, true).unwrap().may_try);
}

#[test]
fn a_slow_transfer_leaves_spare_seats_available_and_retry_keeps_sequence() {
    let (a, now) = clock(QueuePolicy::default());
    let first = player(1);
    let next = player(2);
    let one = a.enqueue(first, "", &[]).unwrap();
    let two = a.enqueue(next, "", &[]).unwrap();
    let reserve = |member| {
        a.reserve(
            RequestId::generate(),
            member,
            &RouteRequest::default(),
            &destination(),
            true,
        )
    };
    a.queue_position(one, true).unwrap();
    let held = reserve(first).unwrap();
    assert_eq!(a.inspect_queues().unwrap().tickets[0].rank, None);
    now.store(1, SeqCst);
    assert!(a.queue_position(two, true).unwrap().may_try);
    let other = reserve(next).unwrap();
    assert_eq!(a.inspect().unwrap().held, 2);
    let view = a.inspect_queues().unwrap();
    assert_eq!((view.queued, view.connecting), (0, 2));
    a.release(&other).unwrap();
    a.release(&held).unwrap();
    now.store(2, SeqCst);
    assert!(a.queue_position(one, true).unwrap().may_try);
    assert_eq!(a.queue_position(two, true).unwrap().rank, Some(2));
}
