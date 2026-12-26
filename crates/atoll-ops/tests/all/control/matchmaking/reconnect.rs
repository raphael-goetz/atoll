use super::*;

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
    let returning = Member {
        epoch: session.session().epoch,
        ..first
    };
    let (_, position) = room
        .seats
        .enqueue_with_position(returning, "play.example", &[])
        .unwrap();
    assert!(!position.room);
    assert!(position.offer.is_none());
    assert_eq!(room.seats.grant(first.player).unwrap().is_some(), granted);
    assert_eq!(room.seats.inspect_queues().unwrap().tickets[0].room, None);
}
