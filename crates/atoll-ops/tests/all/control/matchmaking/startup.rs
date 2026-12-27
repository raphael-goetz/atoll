use super::*;
use atoll_routing::seats::Claim;

impl Room {
    /// Reopen the fixture before making a different selection of rooms.
    pub(super) async fn change_rooms(&self, change: impl FnOnce(&mut Vec<Value>)) {
        for key in self.keys {
            self.seats.leave_queue(key, false).unwrap();
        }
        let op = self.host.operator();
        let scope = json!({"network_id":self.f.network});
        let mut current = op.read("queue.settings.get", scope).await;
        change(current["policy"]["rooms"].as_array_mut().unwrap());
        op.change(
            "queue.settings.set",
            json!({
                "network_id":self.f.network, "expected_revision":current["revision"],
                "policy":current["policy"]
            }),
        )
        .await;
    }

    fn arrive(&self, claim: &Claim) {
        self.seats.redeem(claim).unwrap();
        self.seats.confirm(claim, claim.member.epoch).unwrap();
    }

    fn order(&self) -> Vec<(atoll_routing::seats::ReservationId, u64)> {
        self.seats
            .inspect_queues()
            .unwrap()
            .tickets
            .into_iter()
            .map(|t| (t.ticket, t.sequence))
            .collect()
    }
}

#[tokio::test]
async fn an_arrival_cannot_enter_another_room_while_the_party_transfers() {
    let dir = tempfile::tempdir().unwrap();
    let mut room = Room::new(&dir).await;
    let other = room.host.operator().change("group.create", json!({
        "network_id":room.f.network,"name":"other","environment":"dev","kind":"arena",
        "template_id":room.f.template["template_id"],"revision":1,"policy":{"fixed":{"replicas":0}}
    })).await;
    room.change_rooms(|rooms| {
        let mut second = rooms[0].clone();
        second["group"] = other["id"].clone();
        second["host"] = json!("other.example");
        rooms.push(second);
    })
    .await;
    room.keys = room
        .players
        .map(|p| room.seats.enqueue(p, "play.example", &[]).unwrap());
    room.seats
        .queue_positions(&room.keys.map(|key| (key, true)))
        .unwrap();
    let claims = room.collect().await;
    room.arrive(&claims[0]);
    assert!(matches!(
        room.seats.enqueue(room.players[0], "other.example", &[]),
        Err(SeatError::Ineligible)
    ));
    // Without the ticket the seat in the match still holds the player.
    let key = room
        .seats
        .enqueue(room.players[0], "play.example", &[])
        .unwrap();
    room.seats.leave_queue(key, false).unwrap();
    assert_eq!(room.order().len(), 1);
    for host in ["other.example", "play.example"] {
        assert!(matches!(
            room.seats.enqueue(room.players[0], host, &[]),
            Err(SeatError::Ineligible)
        ));
    }
    room.arrive(&claims[1]);
    room.advance();
    assert_eq!(room.command().await["action"]["start"]["match_id"], 7);
}

#[tokio::test]
async fn the_first_arrival_keeps_its_place_when_a_teammate_cannot_connect() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let before = room.order();
    let claims = room.collect().await;
    room.arrive(&claims[0]);
    room.seats.release(&claims[1]).unwrap();
    room.advance();
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    // The closed world sends the first arrival back to limbo.
    room.seats.release(&claims[0]).unwrap();
    let key = room
        .seats
        .enqueue(room.players[0], "play.example", &[])
        .unwrap();
    let position = room.seats.queue_position(key, true).unwrap();
    assert!(position.offer.is_none());
    assert_eq!(room.order(), before);
}

#[tokio::test]
async fn a_lost_slot_keeps_menu_entrants_in_line_for_another_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::start(&dir, "arena", None, 2, true).await;
    let before = room.order();
    room.advance();
    room.report_map(Some(1), Some("ready"), "other").await;
    room.advance();
    let place = room.seats.queue_position(room.keys[0], true).unwrap();
    assert_eq!(place.deferred, Some(Deferred::Preparation));
    assert!(!place.game_refused);
    assert_eq!(room.order(), before);
}

#[tokio::test]
async fn a_refused_game_ends_only_the_menu_tickets_of_that_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::start(&dir, "arena", Some(b"component"), 2, true).await;
    let [menu, address] = room.keys;
    room.advance();
    room.report(Some(1), Some("ready")).await;
    room.advance();
    assert_eq!(room.command().await["action"]["game"]["match_id"], 7);
    assert!(!room.seats.queue_position(menu, true).unwrap().game_refused);
    room.refuse(2, Some("ready")).await;
    room.advance();

    // A reply already in flight cannot put the player in a new roster.
    let denied = room.seats.queue_position(menu, true).unwrap();
    assert!(denied.game_refused);
    assert!(!denied.may_try);
    assert!(
        !room
            .seats
            .queue_position(address, true)
            .unwrap()
            .game_refused
    );
    room.report(Some(3), None).await;
    room.advance();
    let view = room.seats.inspect_queues().unwrap();
    assert!(view.matches.is_empty());
    assert!(!view.tickets[0].ready);
    assert!(view.tickets[1].ready);

    // The operator's diagnostic survives until success. A fresh click
    // can still start the next match with the waiting member.
    room.seats.leave_queue(menu, false).unwrap();
    let group = denied.group.unwrap();
    let (fresh, position) = room
        .seats
        .enqueue_at(
            room.players[0],
            &Entrance::Menu { group },
            &[],
            Default::default(),
        )
        .unwrap();
    assert!(!position.game_refused);
    room.seats.queue_position(fresh, true).unwrap();
    room.advance();
    let view = room.seats.inspect_queues().unwrap();
    assert!(view.failures.contains_key(&group));
    assert_eq!(view.matches[0].phase, MatchPhase::Preparing);
}

#[tokio::test]
async fn a_start_refusal_follows_a_menu_entrant_back_from_the_arena() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::start(&dir, "arena", None, 2, true).await;
    let claims = room.collect().await;
    for claim in &claims {
        room.arrive(claim);
    }
    room.advance();
    room.refuse(2, Some("ready")).await;
    room.advance();
    room.seats.release(&claims[0]).unwrap();
    let (_, place) = room
        .seats
        .enqueue_with_position(room.players[0], "lobby.example", &[])
        .unwrap();
    assert!(place.game_refused);
    assert_eq!(place.menu_host.as_deref(), Some("play.example"));
}

#[tokio::test]
async fn a_refused_start_returns_both_arrivals_in_their_original_order() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let before = room.order();
    let claims = room.collect().await;
    for claim in &claims {
        room.arrive(claim);
    }
    room.advance();
    assert_eq!(room.command().await["action"]["start"]["match_id"], 7);
    room.refuse(2, Some("ready")).await;
    room.advance();
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    for claim in claims.iter().rev() {
        room.seats.release(claim).unwrap();
        room.seats
            .enqueue(claim.member, "play.example", &[])
            .unwrap();
    }
    assert_eq!(room.order(), before);
}

/// The proxy asks for the queue again at once. The match notices the failure up to a
/// second later.
#[tokio::test]
async fn players_of_a_failed_handoff_can_wait_again_before_the_match_ends() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let before = room.order();
    let claims = room.collect().await;
    room.arrive(&claims[0]);
    for claim in claims.iter().rev() {
        room.seats.release(claim).unwrap();
        room.seats
            .enqueue(claim.member, "play.example", &[])
            .unwrap();
    }
    assert_eq!(room.order(), before);
    room.advance();
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    assert_eq!(room.order(), before);
}

#[tokio::test]
async fn a_round_starts_although_a_player_loses_the_connection_for_a_moment() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let claims = room.collect().await;
    for claim in &claims {
        room.arrive(claim);
    }
    room.advance();
    let start = room.command().await;
    assert_eq!(start["action"]["start"]["match_id"], 7);
    room.seats.edge_lost(&claims[0]).unwrap();
    room.advance();
    assert_eq!(room.command().await, start);
    room.report(Some(2), Some("running")).await;
    room.advance();
    assert_eq!(
        room.seats.inspect_queues().unwrap().matches[0].phase,
        MatchPhase::Running
    );
}
