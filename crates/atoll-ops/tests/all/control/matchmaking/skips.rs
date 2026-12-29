use super::*;

#[tokio::test]
async fn two_party_leaders_cannot_lock_their_partners_out_of_a_two_seat_game() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let network = room.f.network;
    let guests = ["OtherLeader", "OtherMember"].map(|name| room.host.login(network, name));
    Room::form_party(&room.host, network, guests);
    let join = |player| room.seats.enqueue(player, "play.example", &[]).unwrap();
    room.seats.leave_queue(room.keys[1], false).unwrap();
    let leaders = [room.keys[0], join(guests[0])];
    let positions = room
        .seats
        .queue_positions(&leaders.map(|key| (key, true)))
        .unwrap();
    let queues = room.seats.inspect_queues().unwrap();
    assert_eq!(queues.rooms.values().next().unwrap().locked.len(), 2);
    for position in positions.positions {
        let position = position.unwrap();
        assert_eq!(
            (position.deferred, position.remaining),
            (Some(Deferred::Capacity), None)
        );
    }

    // Both partners may wait even while the two leaders form a frozen,
    // incomplete roster. Their arrival never adds to that selection.
    let mates = [join(room.players[1]), join(guests[1])];
    let keys = [leaders[0], mates[0], leaders[1], mates[1]];
    let ready = || {
        room.seats
            .queue_positions(&keys.map(|key| (key, true)))
            .unwrap()
    };
    ready();
    room.advance();
    assert!(room.seats.inspect_queues().unwrap().matches.is_empty());
    ready();
    room.advance();
    room.report(Some(1), Some("ready")).await;
    room.advance();
    let offered = keys.map(|key| {
        room.seats
            .queue_position(key, true)
            .unwrap()
            .offer
            .is_some()
    });
    assert_eq!(offered, [true, true, false, false]);
    assert_eq!(room.seats.inspect().unwrap().held, 2);
}

#[tokio::test]
async fn the_party_that_cannot_fit_sees_why_while_two_solos_play() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    room.change_rooms(|rooms| {
        rooms[0]["capacity"] = json!(4);
        rooms[0]["matchmaking"]["teams"] = json!(2);
        rooms[0]["matchmaking"]["team_size"] = json!(1);
    })
    .await;
    let [first, second] = room.players;
    let players = [
        first,
        second,
        room.host.login(room.f.network, "SoloOne"),
        room.host.login(room.f.network, "SoloTwo"),
    ];
    let keys = players.map(|p| room.seats.enqueue(p, "play.example", &[]).unwrap());
    room.seats
        .queue_positions(&keys.map(|key| (key, true)))
        .unwrap();
    room.advance();
    room.report(Some(1), Some("ready")).await;
    room.advance();
    for key in &keys[2..] {
        assert!(
            room.seats
                .queue_position(*key, true)
                .unwrap()
                .offer
                .is_some()
        );
    }
    for key in &keys[..2] {
        let position = room.seats.queue_position(*key, true).unwrap();
        assert!(position.offer.is_none());
        assert_eq!(position.deferred, Some(Deferred::Team));
    }
}
