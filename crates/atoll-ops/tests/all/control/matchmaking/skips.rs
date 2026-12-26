use super::*;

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
