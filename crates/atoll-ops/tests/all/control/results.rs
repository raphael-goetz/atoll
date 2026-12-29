//! Round results: which records a node may report and which one a player's
//! best value comes from.

use atoll_control::GameRecord;

use super::*;

const PLAYER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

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
        let f = Self::with_game(host, capacity, "arena", 2, game).await;
        if game.is_some() {
            let snapshot = f.node.poll(host).await;
            for assignment in snapshot["assignments"].as_array().unwrap() {
                f.play(host, assignment).await;
            }
        }
        f
    }

    // On a direct arena the operator places the players and starts the game.
    async fn play(&self, host: &Host, assignment: &Value) {
        for phase in ["preparing", "starting", "ready"] {
            self.node.report(host, assignment, phase).await;
        }
        let operator = host.client(
            Principal::new("operator", ["instance.console"]).authenticated(
                PrincipalKind::Staff,
                TokenId::generate(),
                TestAuthority,
            ),
        );
        for command in [format!("game place 1 {PLAYER}"), "game start 1".into()] {
            let mut input = self.group.clone();
            input["instance_id"] = assignment["id"].clone();
            input["generation"] = assignment["generation"].clone();
            input["command"] = json!(command);
            operator.change("instance.console.send", input).await;
        }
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
    f.play(&host, assignment).await;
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
    f.play(&host, restarted).await;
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
async fn a_node_cannot_invent_a_round_or_add_a_player_to_a_direct_game() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let game = host.store.blobs().put(b"game").unwrap();
    let f = Fixture::arena(&host, Some(game)).await;
    let snapshot = f.node.poll(&host).await;
    let a = &snapshot["assignments"][0];
    let mut wrong = sealed(a, game, 3);
    wrong["stats"][0]["player"] = json!(host.login(f.network, "Other").player);
    invalid(f.submit(&host, a, vec![wrong]).await);
    let mut wrong = sealed(a, game, 3);
    wrong["match_id"] = json!(2);
    wrong["key"] = json!(GameRecord::key_of(
        serde_json::from_value(a["id"].clone()).unwrap(),
        1,
        "ring",
        &game.to_string(),
        2,
        1
    ));
    invalid(f.submit(&host, a, vec![wrong]).await);
    assert!(f.stored(&host).await.is_empty());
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
    let mut relabeled = sealed(assignment, game, 1);
    relabeled["version"] = json!("2");
    invalid(f.submit(&host, assignment, vec![relabeled]).await);
    assert!(f.stored(&host).await.is_empty());

    // Publishing the build does not change what this generation ran.
    let mut update = f.template.clone();
    update["manifest"]["game"] = json!(foreign);
    host.operator().change("template.publish", update).await;
    invalid(f.submit(&host, assignment, vec![record]).await);
    let receipt = f
        .submit(&host, assignment, vec![sealed(assignment, game, 2)])
        .await
        .unwrap();
    assert_eq!(receipt["stored"], 1);
}

#[tokio::test]
async fn a_changed_winner_is_refused_and_the_original_can_still_be_retried() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let game = host.store.blobs().put(b"game").unwrap();
    let f = Fixture::arena(&host, Some(game)).await;
    let snapshot = f.node.poll(&host).await;
    let a = &snapshot["assignments"][0];
    let first = sealed(a, game, 5);
    let mut other = first.clone();
    other["winner"] = json!("blue");
    f.submit(&host, a, vec![first.clone()]).await.unwrap();
    assert!(f.submit(&host, a, vec![other]).await.is_err());
    assert_eq!(f.stored(&host).await[0]["record"], first);
    assert_eq!(
        f.submit(&host, a, vec![first]).await.unwrap()["duplicates"],
        1
    );
}

#[tokio::test]
async fn a_best_combines_one_players_totals_across_uuid_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let game = host.store.blobs().put(b"game").unwrap();
    let f = Fixture::arena(&host, Some(game)).await;
    let snapshot = f.node.poll(&host).await;
    let (a, b) = (&snapshot["assignments"][0], &snapshot["assignments"][1]);
    f.submit(&host, a, vec![sealed(a, game, 8)]).await.unwrap();
    let mut record = sealed(b, game, 4);
    record["stats"][0]["player"] = json!(PLAYER.to_uppercase());
    record["stats"]
        .as_array_mut()
        .unwrap()
        .push(json!({"player": PLAYER, "stat":"best_ticks", "delta":2}));
    f.submit(&host, b, vec![record]).await.unwrap();
    let best = analyst(&host)
        .read(
            "game.results.best",
            json!({
                "network_id":f.network, "game":"ring", "stat":"best_ticks"
            }),
        )
        .await;
    assert_eq!(best.as_array().unwrap().len(), 1);
    assert_eq!(best[0]["player"], PLAYER);
    assert_eq!(best[0]["value"], 6);
}

#[tokio::test]
async fn erasure_removes_pending_roster_members_before_a_late_score() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let game = host.store.blobs().put(b"game").unwrap();
    let f = Fixture::arena(&host, Some(game)).await;
    let snapshot = f.node.poll(&host).await;
    let assignment = &snapshot["assignments"][0];
    let who = atoll_control::privacy::Subject {
        network: f.network,
        player: PLAYER.parse().unwrap(),
        names: &[],
    };
    host.store
        .write(|tx| {
            assert!(atoll_control::privacy::discover(tx, &who)?);
            atoll_control::privacy::erase(tx, &who, Timestamp::now())?;
            assert!(!atoll_control::privacy::discover(tx, &who)?);
            Ok(())
        })
        .unwrap();
    let record = sealed(assignment, game, 3);
    let receipt = f
        .submit(&host, assignment, vec![record.clone()])
        .await
        .unwrap();
    assert_eq!(receipt["stored"], 1);
    let stored = &f.stored(&host).await[0]["record"];
    assert_eq!(stored["placements"], json!([]));
    assert_eq!(stored["stats"], json!([]));
    let receipt = f.submit(&host, assignment, vec![record]).await.unwrap();
    assert_eq!(receipt["duplicates"], 1);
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
