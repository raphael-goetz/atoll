use super::*;

#[tokio::test]
async fn only_a_verified_reconnect_can_give_up_a_previous_menu_ticket_for_a_lobby() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::start(&dir, "arena", None, 2, true).await;
    let first = room.players[0];
    let game = room.keys[0];
    // Neither a retry on the same connection nor an invented epoch can
    // replace a live ticket. Normal cancellation needs its attachment.
    let stale = Member {
        epoch: atoll_types::players::SessionEpoch::generate(),
        ..first
    };
    for member in [first, stale] {
        assert!(matches!(
            room.seats.enqueue(member, "", &[]),
            Err(SeatError::Ineligible)
        ));
        assert!(room.seats.queue_position(game, true).unwrap().room);
    }
    room.seats.leave_queue(game, true).unwrap();
    let returning = reconnect(&room, first);
    // The proxy asks explicitly for lobby admission when it cannot restore
    // the old room. A delayed cleanup from the old socket must do no harm.
    let (lobby, position) = room
        .seats
        .enqueue_with_position(returning, "", &[])
        .unwrap();
    assert!(!position.room);
    room.seats.leave_queue(game, false).unwrap();
    assert!(!room.seats.queue_position(lobby, true).unwrap().room);
}

#[tokio::test]
async fn a_return_after_grace_can_wait_for_a_lobby_on_the_original_mode_host() {
    wait_for_lobby(false).await;
}

#[tokio::test]
async fn waiting_for_a_lobby_after_a_refused_reclaim_does_not_spend_the_grant() {
    wait_for_lobby(true).await;
}

async fn wait_for_lobby(granted: bool) {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let claims = room.collect().await;
    for claim in &claims {
        room.seats.redeem(claim).unwrap();
        room.seats.confirm(claim, claim.member.epoch).unwrap();
    }
    room.advance();
    room.report(Some(2), Some("running")).await;
    room.advance();

    let first = room.players[0];
    let lost = if granted {
        Timestamp::now()
    } else {
        Timestamp::now()
            .checked_sub(Duration::from_secs(31))
            .unwrap()
    };
    room.seats.edge_lost_at(&claims[0], lost).unwrap();
    room.advance();
    assert_eq!(room.seats.grant(first.player).unwrap().is_some(), granted);
    assert_eq!(room.seats.inspect().unwrap().occupied, 1);
    assert_eq!(
        room.seats.inspect_queues().unwrap().matches[0].phase,
        MatchPhase::Running
    );

    let returning = reconnect(&room, first);
    let (_, position) = room
        .seats
        .enqueue_with_position(returning, "play.example", &[])
        .unwrap();
    assert!(!position.room);
    assert!(position.offer.is_none());
    assert_eq!(room.seats.grant(first.player).unwrap().is_some(), granted);
    assert_eq!(room.seats.inspect_queues().unwrap().tickets[0].room, None);
}

pub(super) fn reconnect(room: &Room, first: Member) -> Member {
    let proxy = InstanceId::generate();
    let session = Authenticator::new(room.host.store.clone())
        .player_login(
            Subject {
                network: room.f.network,
                player: first.player,
            },
            Profile {
                name: "Leader".into(),
                skin: None,
            },
            Destination {
                proxy,
                backend: proxy,
                world: "atoll:holding".into(),
            },
        )
        .unwrap();
    Member {
        epoch: session.session().epoch,
        ..first
    }
}
