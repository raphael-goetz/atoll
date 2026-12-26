use super::*;
use atoll_control::GameRecord;

impl Room {
    async fn start_game(&self) -> (Value, Value) {
        let claims = self.collect().await;
        for claim in &claims {
            self.seats.redeem(claim).unwrap();
            self.seats.confirm(claim, claim.member.epoch).unwrap();
        }
        self.advance();
        assert_eq!(self.command().await["action"]["start"]["match_id"], 7);
        self.report(Some(3), Some("running")).await;
        self.advance();
        let lease = &self.seats.inspect_queues().unwrap().matches[0];
        assert_eq!(lease.phase, MatchPhase::Running);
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
