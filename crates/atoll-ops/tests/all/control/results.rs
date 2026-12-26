//! Round results: which records a node may report and which one a player's
//! best value comes from.

use atoll_control::GameRecord;

use super::*;

const PLAYER: &str = "5f1c8a4e-2b3d-4c6e-8f9a-0b1c2d3e4f5a";

/// Match 1, round 1 of `game` as the arena of `assignment` seals it.
fn sealed(assignment: &Value, game: atoll_store::BlobId, ticks: i64) -> Value {
    let digest = game.to_string();
    json!({
        "key": GameRecord::key_of(
            serde_json::from_value(assignment["id"].clone()).unwrap(),
            assignment["generation"].as_u64().unwrap(),
            "ring", &digest, 1, 1,
        ),
        "match_id": 1, "game": "ring", "version": "1", "digest": digest, "round": 1,
        "outcome": "finished", "winner": "red", "summary": "",
        "placements": [{"player": PLAYER, "rank": 1, "score": 0}],
        "stats": [{"player": PLAYER, "stat": "best_ticks", "delta": ticks}],
    })
}

impl Fixture {
    /// An arena group with two replicas whose template pins `game`.
    async fn arena(host: &Host, game: Option<atoll_store::BlobId>) -> Self {
        let capacity = json!({"players":8,"matches":2});
        Self::with_game(host, capacity, "arena", 2, game).await
    }

    fn results(&self, assignment: &Value, records: Vec<Value>) -> Value {
        json!({
            "network_id":self.network, "node_id":self.node.id, "instance_id":assignment["id"],
            "generation":assignment["generation"], "records":records
        })
    }

    async fn submit(
        &self,
        host: &Host,
        assignment: &Value,
        records: Vec<Value>,
    ) -> Result<Value, ApiError> {
        let node = self.node.client(host);
        let input = self.results(assignment, records);
        // A refusal shows in the plan already.
        node.preview(control::NODE_RESULTS, input.clone()).await?;
        let plan = node.plan(control::NODE_RESULTS, &input).await;
        node.apply(control::NODE_RESULTS, input, &plan).await
    }

    async fn stored(&self, host: &Host) -> Vec<Value> {
        let listed = analyst(host)
            .read("game.results.list", json!({"network_id":self.network}))
            .await;
        listed.as_array().unwrap().clone()
    }
}

fn analyst(host: &Host) -> Client<'_> {
    host.client(Principal::new("analyst", ["players.read"]))
}

fn invalid(result: Result<Value, ApiError>) {
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn dev_results_with_a_released_name_are_listed_but_never_ranked() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let game = host.store.blobs().put(b"game").unwrap();
    let f = Fixture::with_game(
        &host,
        json!({"players":8,"matches":2}),
        "dev",
        1,
        Some(game),
    )
    .await;
    let snapshot = f.node.poll(&host).await;
    let assignment = &snapshot["assignments"][0];
    f.submit(&host, assignment, vec![sealed(assignment, game, 1)])
        .await
        .unwrap();
    assert_eq!(f.stored(&host).await[0]["development"], true);
    let input = json!({"network_id":f.network, "game":"ring", "stat":"best_ticks"});
    assert_eq!(
        analyst(&host).read("game.results.best", input).await,
        json!([])
    );
}

#[tokio::test]
async fn every_replica_and_generation_keeps_its_first_round() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let game = host.store.blobs().put(b"game").unwrap();
    let f = Fixture::arena(&host, Some(game)).await;
    let snapshot = f.node.poll(&host).await;
    let (first, second) = (&snapshot["assignments"][0], &snapshot["assignments"][1]);
    let one = json!({"stored":1, "duplicates":0});
    let again = json!({"stored":0, "duplicates":1});

    // Match 1, round 1 on both replicas are two results, each stored once.
    for assignment in [first, second] {
        let record = sealed(assignment, game, 90);
        let receipt = f.submit(&host, assignment, vec![record.clone()]).await;
        assert_eq!(receipt.unwrap(), one);
        let receipt = f.submit(&host, assignment, vec![record]).await;
        assert_eq!(receipt.unwrap(), again);
    }
    // One replica cannot report for the other.
    invalid(f.submit(&host, first, vec![sealed(second, game, 5)]).await);
    // Nor for a generation that has not started.
    let mut next = first.clone();
    next["generation"] = json!(2);
    invalid(f.submit(&host, first, vec![sealed(&next, game, 5)]).await);
    // The key has to describe the record.
    let mut other = sealed(first, game, 5);
    other["round"] = json!(2);
    invalid(f.submit(&host, first, vec![other]).await);
    assert_eq!(f.stored(&host).await.len(), 2);

    // The restarted arena counts its matches from one again.
    for phase in ["preparing", "starting", "ready"] {
        f.node.report(&host, first, phase).await;
    }
    let mut crash = f.node.observation(first, "failed");
    crash["restart"] = json!(true);
    f.node
        .client(&host)
        .change(control::NODE_REPORT, crash)
        .await;
    let snapshot = f.node.poll(&host).await;
    let restarted = snapshot["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == first["id"])
        .unwrap();
    assert_eq!(restarted["generation"], 2);
    // A file left over from the first generation keeps its key.
    let receipt = f
        .submit(
            &host,
            restarted,
            vec![sealed(first, game, 90), sealed(restarted, game, 70)],
        )
        .await;
    assert_eq!(receipt.unwrap(), json!({"stored":1, "duplicates":1}));
    let stored = f.stored(&host).await;
    assert_eq!(stored.len(), 3);
    let generations: Vec<_> = stored
        .iter()
        .filter(|row| row["instance_id"] == first["id"])
        .map(|row| row["generation"].as_u64().unwrap())
        .collect();
    assert!(generations.contains(&1) && generations.contains(&2));
}

#[tokio::test]
async fn a_node_reports_only_games_its_template_pins() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let game = host.store.blobs().put(b"game").unwrap();
    let foreign = host.store.blobs().put(b"another game").unwrap();
    let f = Fixture::arena(&host, Some(game)).await;
    let snapshot = f.node.poll(&host).await;
    let assignment = &snapshot["assignments"][0];
    let record = sealed(assignment, foreign, 1);
    invalid(f.submit(&host, assignment, vec![record.clone()]).await);
    // Nor may the pinned build claim another game, where it would take the
    // best values.
    let mut renamed = sealed(assignment, game, 1);
    let key = renamed["key"]
        .as_str()
        .unwrap()
        .replace("/ring/", "/parkour/");
    renamed["key"] = json!(key);
    renamed["game"] = json!("parkour");
    invalid(f.submit(&host, assignment, vec![renamed]).await);
    assert!(f.stored(&host).await.is_empty());

    // Once a later revision pins the build, its results count, also from an
    // instance that still runs the first revision.
    let mut update = f.template.clone();
    update["manifest"]["game"] = json!(foreign);
    host.operator().change("template.publish", update).await;
    let records = vec![record, sealed(assignment, game, 2)];
    let receipt = f.submit(&host, assignment, records).await.unwrap();
    assert_eq!(receipt["stored"], 2);
}

#[tokio::test]
async fn a_template_without_a_game_has_no_results() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let game = host.store.blobs().put(b"game").unwrap();
    let f = Fixture::arena(&host, None).await;
    let snapshot = f.node.poll(&host).await;
    let assignment = &snapshot["assignments"][0];
    let record = sealed(assignment, game, 1);
    invalid(f.submit(&host, assignment, vec![record]).await);
    assert!(f.stored(&host).await.is_empty());
}

#[tokio::test]
async fn reading_results_takes_the_grant_for_player_records() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::arena(&host, None).await;
    let list = json!({"network_id":f.network});
    let best = json!({"network_id":f.network, "game":"ring", "stat":"best_ticks"});
    // The operator of this fixture reads networks but no players.
    for (name, input) in [("game.results.list", list), ("game.results.best", best)] {
        host.operator().denied(name, input.clone()).await;
        assert_eq!(analyst(&host).read(name, input).await, json!([]));
    }
}

#[tokio::test]
async fn an_aborted_round_never_holds_a_best_value() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let game = host.store.blobs().put(b"game").unwrap();
    let f = Fixture::arena(&host, Some(game)).await;
    let snapshot = f.node.poll(&host).await;
    let (first, second) = (&snapshot["assignments"][0], &snapshot["assignments"][1]);
    let mut aborted = sealed(second, game, 5);
    aborted["outcome"] = json!("aborted");
    f.submit(&host, second, vec![aborted]).await.unwrap();
    let input = json!({
        "network_id":f.network, "game":"ring", "stat":"best_ticks", "order":"lowest"
    });
    let analyst = analyst(&host);
    let read = || analyst.read("game.results.best", input.clone());
    assert_eq!(read().await, json!([]));
    f.submit(&host, first, vec![sealed(first, game, 90)])
        .await
        .unwrap();
    let best = read().await;
    assert_eq!(best.as_array().unwrap().len(), 1);
    assert_eq!(best[0]["value"], 90);
}
