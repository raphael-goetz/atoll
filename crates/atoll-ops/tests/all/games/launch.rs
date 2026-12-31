use super::*;

mod rollout;

const LAUNCH: &str = "game.launch";

#[tokio::test]
async fn the_manor_collects_friends_in_the_queue_before_freezing_the_roster() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    f.change(
        "game.scaffold",
        json!({"template":"ghost-house","key":"manor","name":"Manor"}),
    )
    .await;
    f.test("manor").await;
    let key = json!({"key":"manor"});
    f.change("game.publish", key.clone()).await;
    let plan = f.call(LAUNCH, Mode::DryRun, &key).await.unwrap();
    let room = &plan["changes"]["room"];
    assert_eq!(room["minimum"], 1);
    assert_eq!(room["countdown_seconds"], 5);
    assert_eq!(room["shorten_at"], room["capacity"]);
    assert_eq!(room["short_seconds"], 0);
}

impl Fixture {
    async fn approve_change(&self, name: &str, input: Value) -> Value {
        let plan: Plan =
            serde_json::from_value(self.call(name, Mode::Plan, &input).await.unwrap()).unwrap();
        assert_eq!(plan.impact.approvals, ["ops.production"]);
        let ctx = self.ctx.fresh().with_approval(&plan, &self.ctx.principal);
        self.ops
            .dispatch(
                &ctx,
                name,
                Call {
                    input,
                    mode: Mode::Apply,
                    plan_id: Some(plan.plan_id),
                },
            )
            .await
            .unwrap()
    }

    /// Keep the lobby stopped. Launch must find its environment without any
    /// live servers, and a sleeping arena can roll forward without a node.
    async fn lobby(&self, environment: &str) {
        self.lobby_with_pack(environment, None).await;
    }

    async fn lobby_with_pack(&self, environment: &str, pack: Option<BlobId>) {
        let network = self.network();
        if environment == "prod" {
            self.change(
                "environment.create",
                json!({"network_id":network,"name":environment}),
            )
            .await;
        }
        let template = self
            .change(
                "template.create",
                json!({"network_id":network,"name":"hub"}),
            )
            .await;
        self.change(
            "template.publish",
            json!({
                "network_id":network, "template_id":template["id"],
                "manifest":{
                    "runtime_digest": self.lab.runtime, "protocol": atoll_control::JAVA_PROTOCOL,
                    "configuration": self.store.blobs().put(b"[server]").unwrap(),
                    "distro":"lobby", "capacity":{"players":16}, "pack":pack,
                    "resources":{
                        "steady":{"cpu_millis":200,"memory_mib":256},
                        "startup":{"cpu_millis":300,"memory_mib":512}
                    }
                }
            }),
        )
        .await;
        let input = json!({
            "network_id":network, "name":"lobby", "kind":"lobby", "environment":environment,
            "template_id":template["id"], "revision":1, "policy":{"fixed":{"replicas":0}}
        });
        if environment == "prod" {
            self.approve_change("group.create", input).await;
        } else {
            self.change("group.create", input).await;
        }
    }

    async fn groups(&self) -> Value {
        self.read("group.list", json!({"network_id":self.network()}))
            .await
    }

    async fn queue(&self) -> Value {
        self.read("queue.settings.get", json!({"network_id":self.network()}))
            .await
    }

    /// Publish the second generation under a real Kraken trial.
    async fn trial_publication(&self) -> Value {
        let hill = self
            .change("game.scaffold", capture(json!({"numbers":{"target":5}})))
            .await;
        self.test("hill").await;
        self.publish_trial(&hill["draft_id"]).await
    }

    async fn publish_trial(&self, draft: &Value) -> Value {
        let publish = self.submit(draft).await;
        self.change(
            "kraken.rollout.schedule",
            json!({
                "environment":"dev", "candidate":publish["candidate"],
                "plan":{"generation":2,"groups":["canary"],"reject_at":1}
            }),
        )
        .await;
        self.change("kraken.release.publish", publish).await["release_id"].clone()
    }

    fn end_untried_publication(&self) {
        use atoll_kraken::distribution::{Controller, NO_CONSUMER_GRACE, SettleReason};
        use atoll_types::Timestamp;

        let mut controller = Controller::new();
        let now = Timestamp::now();
        let start = controller
            .pass(&self.store, std::time::Duration::ZERO, now)
            .unwrap();
        assert!(start.is_empty());
        let mut ended = controller
            .pass(&self.store, NO_CONSUMER_GRACE, now)
            .unwrap();
        assert_eq!(ended.len(), 1);
        let decision = ended.remove(0).2.unwrap();
        assert_eq!(decision.reason, SettleReason::NoConsumer);
        assert!(decision.restored.is_some());
    }

    async fn stale_launch(&self, input: Value, plan: Plan) {
        let apply = Call {
            input,
            mode: Mode::Apply,
            plan_id: Some(plan.plan_id),
        };
        let error = self
            .ops
            .dispatch(&self.ctx.fresh(), LAUNCH, apply)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
    }
}

#[tokio::test]
async fn room_saves_and_relaunches_require_a_source_for_each_match_filter() {
    use atoll_control::{
        Boundary,
        queues::{MatchInputs, SetQueueSettings},
    };
    use atoll_types::Timestamp;

    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.publish", json!({"key":"hill"})).await;
    let launch = json!({"key":"hill","replicas":0});
    f.change(LAUNCH, launch.clone()).await;
    let original = f.queue().await;
    for (field, value, reason) in [
        (
            "rating",
            json!({"initial":50,"increment":25,"every_seconds":10,"maximum":500}),
            "rating",
        ),
        ("max_latency_ms", json!(90), "latency"),
    ] {
        let mut policy = original["policy"].clone();
        policy["rooms"][0]["matchmaking"][field] = value;
        let current = f.queue().await;
        let request = json!({
            "network_id":f.network(), "expected_revision":current["revision"], "policy":policy
        });
        let refused = f
            .call("queue.settings.set", Mode::Plan, &request)
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput);
        assert!(refused.message.contains(reason));
        assert_eq!(f.queue().await, current);

        // Simulate reopening a store last used by a host with a trusted
        // provider. Even an identical relaunch has to check the room.
        let settings: SetQueueSettings = serde_json::from_value(request).unwrap();
        let inputs = MatchInputs {
            rating: field == "rating",
            latency: field == "max_latency_ms",
        };
        f.store
            .write(|tx| {
                let prepared = settings.preview_with_inputs(
                    tx,
                    Boundary::Installation,
                    Timestamp::now(),
                    inputs,
                )?;
                Ok(prepared.commit(tx)?)
            })
            .unwrap();
        let refused = f.call(LAUNCH, Mode::Plan, &launch).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput);
        assert!(refused.message.contains(reason));
    }
}

#[tokio::test]
async fn a_withdrawn_trial_cannot_open_or_be_a_rollback_target() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let key = json!({"key":"hill"});
    let launch = json!({"key":"hill","replicas":0});
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let first = f.change("game.publish", key.clone()).await;
    let trial = f.trial_publication().await;
    let named = json!({"key":"hill","release":trial,"replicas":0});
    let plan: Plan =
        serde_json::from_value(f.call(LAUNCH, Mode::Plan, &launch).await.unwrap()).unwrap();
    assert_eq!(plan.impact.changes["release_id"], trial);
    assert_eq!(plan.impact.changes["on_trial"], true);
    assert!(plan.impact.warnings.iter().any(|w| w.contains("on trial")));
    let opened = f.change(LAUNCH, named.clone()).await;
    assert_eq!(opened["release_id"], trial);
    let network = serde_json::from_value(f.network()).unwrap();
    let lobby = atoll_control::CreateGroup::id_for(network, "lobby");
    let arena = serde_json::from_value(opened["group_id"].clone()).unwrap();
    let route = || {
        f.store
            .read(|tx| Ok(atoll_control::menu_transfer(tx, network, lobby, arena)?))
            .unwrap()
    };
    let room = f.queue().await;
    assert_eq!(route(), Some(atoll_control::MenuTransfer::WaitingRoom));
    let automatic: Plan =
        serde_json::from_value(f.call(LAUNCH, Mode::Plan, &launch).await.unwrap()).unwrap();
    let explicit: Plan =
        serde_json::from_value(f.call(LAUNCH, Mode::Plan, &named).await.unwrap()).unwrap();

    f.end_untried_publication();
    assert_eq!(route(), None);
    assert_eq!(f.queue().await, room, "the room address remains in service");
    f.stale_launch(launch.clone(), automatic).await;
    f.stale_launch(named.clone(), explicit).await;
    assert_eq!(f.read("game.get", key).await["live"]["release_id"], trial);
    let back = f.call(LAUNCH, Mode::DryRun, &launch).await.unwrap();
    assert_eq!(back["changes"]["release_id"], first["release_id"]);
    assert_eq!(back["changes"]["on_trial"], false);
    assert!(
        back["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("newer publication"))
    );
    assert!(back["recovery"][0].as_str().unwrap().contains("withdrew"));
    let restored = f.change(LAUNCH, launch).await;
    assert_eq!(restored["group_id"], opened["group_id"]);
    assert_eq!(restored["release_id"], first["release_id"]);
    assert_eq!(route(), Some(atoll_control::MenuTransfer::WaitingRoom));
    let refused = f.refused(LAUNCH, named).await;
    assert!(refused.message.contains("withdrawn"));
    assert!(refused.guidance().is_some());
}

#[tokio::test]
async fn when_every_publication_was_withdrawn_a_new_review_can_release_the_same_game() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    // The baseline has no hill game.
    f.change("game.scaffold", ring()).await;
    f.test("arena").await;
    f.change("game.publish", json!({"key":"arena"})).await;
    let trial = f.trial_publication().await;
    f.end_untried_publication();
    let key = json!({"key":"hill"});
    let error = f.refused(LAUNCH, key.clone()).await;
    assert!(error.message.contains("withdrawn"));
    assert!(error.guidance().unwrap().contains("game.publish"));
    assert_eq!(f.groups().await.as_array().unwrap().len(), 1);
    let draft = f
        .change("kraken.release.restore", json!({"release_id":trial}))
        .await;
    let new = f
        .change(
            "kraken.release.publish",
            json!({
                "draft_id":draft["draft_id"],"candidate":draft["candidate"]
            }),
        )
        .await;
    assert_ne!(new["release_id"], trial);
    assert_eq!(f.change(LAUNCH, key).await["release_id"], new["release_id"]);
    let refused = f
        .refused(LAUNCH, json!({"key":"hill","release":trial}))
        .await;
    assert!(refused.message.contains("withdrawn"));
}

#[tokio::test]
async fn widening_a_trial_requires_a_new_launch_plan_for_the_same_release() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.publish", json!({"key":"hill"})).await;
    let trial = f.trial_publication().await;
    let input = json!({"key":"hill","release":trial});
    let plan: Plan =
        serde_json::from_value(f.call(LAUNCH, Mode::Plan, &input).await.unwrap()).unwrap();
    assert_eq!(plan.impact.changes["on_trial"], true);
    f.change(
        "kraken.rollout.finish",
        json!({"environment":"dev","generation":2}),
    )
    .await;
    f.stale_launch(input.clone(), plan).await;
    let next = f.call(LAUNCH, Mode::DryRun, &input).await.unwrap();
    assert_eq!(next["changes"]["on_trial"], false);
    assert_eq!(f.change(LAUNCH, input).await["release_id"], trial);
}

#[tokio::test]
async fn only_a_published_candidate_that_still_passes_can_open() {
    let f = Fixture::new().await;
    f.servers(false).await;
    let key = json!({"key":"hill"});
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let unpublished = f.refused(LAUNCH, key.clone()).await;
    assert!(unpublished.guidance().unwrap().contains("game.publish"));
    f.change("game.publish", key.clone()).await;
    assert!(
        f.refused(LAUNCH, key.clone())
            .await
            .message
            .contains("lobby")
    );
    f.lobby("dev").await;
    let wrong = json!({"key":"hill", "release":atoll_types::ReleaseId::generate()});
    assert!(f.refused(LAUNCH, wrong).await.guidance().is_some());
    *f.lab.version.lock().unwrap() = "two".into();
    let stale = f.refused(LAUNCH, key.clone()).await;
    assert!(stale.guidance().unwrap().contains("game.test"));
    *f.lab.version.lock().unwrap() = "one".into();
    *f.lab.finding.lock().unwrap() = Finding {
        playability: Check::fail("no winner"),
        ..won()
    };
    assert_eq!(f.test("hill").await["passed"], false);
    assert_eq!(
        f.refused(LAUNCH, key.clone()).await.code,
        ErrorCode::Conflict
    );
    assert_eq!(f.groups().await.as_array().unwrap().len(), 1);
    assert_eq!(f.queue().await["policy"]["rooms"], json!([]));
    *f.lab.finding.lock().unwrap() = won();
    f.test("hill").await;
    for room in [
        json!({"minimum":1}),
        json!({"capacity":9}),
        json!({"minimum":4,"capacity":3}),
        json!({"countdown_seconds":3601}),
    ] {
        let invalid = f.refused(LAUNCH, json!({"key":"hill","room":room})).await;
        assert_eq!(invalid.code, ErrorCode::InvalidInput, "{invalid}");
    }
    let too_many = f
        .refused(LAUNCH, json!({"key":"hill","replicas":4097}))
        .await;
    assert_eq!(too_many.code, ErrorCode::InvalidInput);
    let agent = f.agent();
    let denied = agent
        .refused(LAUNCH, json!({"key":"hill","secrets":["other"]}))
        .await;
    assert_eq!(denied.code, ErrorCode::Forbidden);
    let unexpected = f
        .refused(LAUNCH, json!({"key":"hill","secrets":["other"]}))
        .await;
    assert_eq!(unexpected.code, ErrorCode::InvalidInput);
    agent.confirmed(&f, LAUNCH, key).await;
}

#[tokio::test]
async fn replacing_a_games_scaling_policy_requires_network_scale() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let key = json!({"key":"hill"});
    f.change("game.publish", key.clone()).await;
    f.change(LAUNCH, json!({"key":"hill","replicas":0})).await;
    let author = f.agent();
    author.call(LAUNCH, Mode::DryRun, &key).await.unwrap();
    for replicas in [0, 1] {
        let input = json!({"key":"hill","replicas":replicas});
        let error = author.call(LAUNCH, Mode::Plan, &input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
}

#[tokio::test]
async fn every_live_revision_requires_an_explicit_secret_grant() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    f.change("game.scaffold", capture(json!({}))).await;
    let bytes = b"component with an optional credential";
    f.change(
        "game.build.push",
        json!({
            "key":"hill", "upload":f.upload(bytes).await, "digest":BlobId::digest(bytes),
            "capabilities":["secrets"], "secrets":["signing","optional"]
        }),
    )
    .await;
    f.test("hill").await;
    let key = json!({"key":"hill"});
    f.change("game.publish", key.clone()).await;
    let launch = json!({"key":"hill","replicas":0,"secrets":["signing"]});
    let first = f.change(LAUNCH, launch).await;
    let next = f.change(LAUNCH, key).await;
    assert_eq!(next["group_id"], first["group_id"]);
    let templates = f
        .read("template.list", json!({"network_id":f.network()}))
        .await;
    let arena = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "play-hill")
        .unwrap();
    assert_eq!(arena["revisions"]["1"]["secrets"], json!(["signing"]));
    assert!(arena["revisions"]["2"].get("secrets").is_none());
}

#[tokio::test]
async fn a_launch_pins_the_published_build_map_light_and_results_name_even_with_a_new_draft() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let key = json!({"key":"hill"});
    let first = f
        .change("game.scaffold", capture(json!({"dynamic_light":true})))
        .await;
    let original = &first["manifest"];
    f.test("hill").await;
    let published = f.change("game.publish", key.clone()).await;
    let bytes = b"component from the future";
    f.change(
        "game.build.push",
        json!({
            "key":"hill", "upload":f.upload(bytes).await, "digest":BlobId::digest(bytes)
        }),
    )
    .await;
    f.change(
        "game.scaffold",
        capture(json!({"teams":{"red":1,"blue":1}})),
    )
    .await;
    let plan = f.call(LAUNCH, Mode::DryRun, &key).await.unwrap();
    let changes = &plan["changes"];
    assert_eq!(changes["release_id"], published["release_id"]);
    assert_eq!(changes["world"], original["world"]);
    assert_eq!(changes["component"], original["component"]);
    assert_eq!(changes["room"]["minimum"], 2);
    assert_eq!(changes["room"]["capacity"], 8);
    assert_eq!(changes["queue_depth"], 32);
    assert_eq!(changes["room"]["countdown_seconds"], 2);
    assert_eq!(changes["dynamic_light"], true);
    assert_eq!(f.groups().await.as_array().unwrap().len(), 1);
    assert_eq!(f.queue().await["revision"], 0);
    let live = f.change(LAUNCH, key).await;
    assert_eq!(live["group_id"], changes["group_id"]);
    assert_eq!(live["host"], "play-hill.localhost");
    assert_eq!(live["release_id"], published["release_id"]);
    assert_eq!(f.queue().await["policy"]["rooms"], json!([changes["room"]]));
    let group = f
        .read(
            "group.get",
            json!({
                "network_id":f.network(), "group_id":live["group_id"]
            }),
        )
        .await;
    assert_eq!(group["kind"], "arena");
    assert_eq!(group["policy"]["fixed"]["replicas"], 1);
    let binding = f.read("map.template.get", json!({
        "network_id": f.network(), "template_id":group["template_id"], "revision":live["revision"]
    })).await;
    let manifest = &binding["template"]["manifest"];
    assert_eq!(manifest["distro"], "arena");
    assert_eq!(manifest["content_release"], published["release_id"]);
    assert_eq!(manifest["game"], original["component"]);
    assert_eq!(manifest["required_capabilities"], json!(["dynamic_light"]));
    assert_eq!(binding["roster"]["players"], 8);
    let guest = manifest["game_manifest"].as_str().unwrap().parse().unwrap();
    let bytes = f.store.blobs().get(guest).unwrap();
    let guest: GuestManifest = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(guest.game, "hill");
}

#[tokio::test]
async fn game_get_shows_both_deployments_to_a_network_reader() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let key = json!({"key":"hill"});
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.deploy", key.clone()).await;
    let published = f.change("game.publish", key.clone()).await;
    let arena = f.change(LAUNCH, json!({"key":"hill","replicas":0})).await;
    let view = f.read("game.get", key.clone()).await;
    let dev = &view["development"];
    let live = &view["live"];
    assert_eq!(dev["group_id"], view["group_id"]);
    assert_eq!(dev["environment"], "dev");
    assert_eq!(dev["state"], "starting");
    assert_eq!(dev["revision"], view["servers"][0]["revision"]);
    assert!(dev["release_id"].is_null());
    assert_ne!(live["group_id"], dev["group_id"]);
    assert_eq!(live["group_id"], arena["group_id"]);
    assert_eq!(live["host"], arena["host"]);
    assert_eq!(live["release_id"], published["release_id"]);
    assert_eq!(live["state"], "waiting");

    let mut reader = f.agent();
    reader.ctx.principal = Principal::new(AccountId::generate().to_string(), ["content.read"])
        .authenticated(PrincipalKind::Staff, TokenId::generate(), TestHost);
    reader.ctx.principal.scope = f.ctx.principal.scope.clone();
    let limited = reader.read("game.get", key).await;
    assert_eq!(limited["release_id"], published["release_id"]);
    assert!(limited["development"].is_null());
    assert!(limited["live"].is_null());
    assert_eq!(limited["servers"], json!([]));
}

#[tokio::test]
async fn players_read_a_new_name_only_after_the_next_launch() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let key = json!({"key":"hill"});
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.publish", key.clone()).await;
    let network: atoll_types::NetworkId = serde_json::from_value(f.network()).unwrap();
    let name = || {
        let games = f
            .store
            .read(|tx| Ok(atoll_ops::games::launched(tx, network)?))
            .unwrap();
        games.first().map(|game| game.name.clone())
    };
    assert_eq!(name(), None);
    let launch = json!({"key":"hill","replicas":0});
    f.change(LAUNCH, launch.clone()).await;
    assert_eq!(name().as_deref(), Some("Hill"));
    let mut draft = capture(json!({"numbers":{"target":5}}));
    draft["name"] = json!("Mountain");
    f.change("game.scaffold", draft).await;
    assert_eq!(name().as_deref(), Some("Hill"));
    f.test("hill").await;
    f.change("game.publish", key).await;
    assert_eq!(name().as_deref(), Some("Hill"));
    let plan: Plan =
        serde_json::from_value(f.call(LAUNCH, Mode::Plan, &launch).await.unwrap()).unwrap();
    assert_eq!(plan.impact.changes["name"], "Mountain");
    f.change(LAUNCH, launch).await;
    assert_eq!(name().as_deref(), Some("Mountain"));
}

#[tokio::test]
async fn retention_keeps_the_publication_of_an_unopened_game() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let first = f.change("game.publish", json!({"key":"hill"})).await;
    f.change("game.scaffold", ring()).await;
    f.test("arena").await;
    f.change("game.publish", json!({"key":"arena"})).await;

    let policy = json!({"keep_releases":1, "keep_revisions":1});
    let plan = f
        .read("kraken.retention.plan", json!({"policy":policy}))
        .await;
    assert!(
        !plan["releases"]
            .as_array()
            .unwrap()
            .contains(&first["release_id"])
    );
    f.approve_change(
        "kraken.retention.apply",
        json!({"policy":policy,"digest":plan["digest"]}),
    )
    .await;
    let opened = f.change(LAUNCH, json!({"key":"hill","replicas":0})).await;
    assert_eq!(opened["release_id"], first["release_id"]);
}

#[tokio::test]
async fn a_new_suite_cannot_replace_the_proof_of_a_published_suite() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let written = f.change("game.scaffold", capture(json!({}))).await;
    let old = f.test("hill").await;
    let published = f.change("game.publish", json!({"key":"hill"})).await;
    let bytes = f.lab.component(Template::Capture).unwrap();
    let mut scenario = written["manifest"]["scenario"].clone();
    scenario["expect"]["name"] = Value::Null;
    let push = json!({
        "key":"hill", "digest":BlobId::digest(&bytes),
        "upload":f.upload(&bytes).await, "scenario":scenario
    });
    let updated = f.change("game.build.push", push).await;
    assert_eq!(updated["entries"], json!([]));
    let before = &old["report"]["candidate"];
    for _ in 0..5 {
        let new = f.test("hill").await;
        assert_eq!(new["passed"], true);
        let after = &new["report"]["candidate"];
        assert_eq!(after["definition"], before["definition"]);
        assert_ne!(after["scenario"], before["scenario"]);
    }
    let opened = f.change(LAUNCH, json!({"key":"hill","replicas":0})).await;
    assert_eq!(opened["release_id"], published["release_id"]);
}

#[tokio::test]
async fn a_later_launch_and_rollback_reuse_the_route_and_do_not_need_old_timelines() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let key = json!({"key":"hill"});
    let mut original = capture(json!({"numbers":{"target":4}}));
    original["seed"] = json!(42);
    f.change("game.scaffold", original).await;
    f.test("hill").await;
    let first = f.change("game.publish", key.clone()).await;
    let initial = f
        .change(
            LAUNCH,
            json!({
                "key":"hill", "replicas":0, "room":{"minimum":3,"capacity":4,"countdown_seconds":9}
            }),
        )
        .await;
    let mut queue = f.queue().await;
    let room = &mut queue["policy"]["rooms"][0];
    assert_eq!(room["minimum"], 3);
    assert_eq!(room["capacity"], 4);
    assert_eq!(room["matchmaking"]["team_size"], 4);
    assert_eq!(room["countdown_seconds"], 9);
    room["host"] = json!("hill.example");
    f.change("queue.settings.set", json!({
        "network_id":f.network(), "expected_revision":queue["revision"], "policy":queue["policy"]
    })).await;
    f.change("game.scaffold", capture(json!({"numbers":{"target":5}})))
        .await;
    // Evict the first report from the five-entry history.
    for _ in 0..5 {
        f.test("hill").await;
    }
    let second = f.change("game.publish", key.clone()).await;
    let next = f.change(LAUNCH, key).await;
    assert_eq!(next["release_id"], second["release_id"]);
    assert_eq!(next["group_id"], initial["group_id"]);
    assert_eq!(next["host"], "hill.example");
    let back = f
        .change(
            LAUNCH,
            json!({
                "key":"hill", "release":first["release_id"], "replicas":2
            }),
        )
        .await;
    assert_eq!(back["release_id"], first["release_id"]);
    assert_eq!(back["group_id"], initial["group_id"]);
    assert_eq!(back["revision"], 3);
    assert_eq!(f.groups().await.as_array().unwrap().len(), 2);
    let group = f
        .read(
            "group.get",
            json!({
                "network_id":f.network(), "group_id":back["group_id"]
            }),
        )
        .await;
    assert_eq!(group["policy"]["fixed"]["replicas"], 2);
    assert_eq!(group["rollout"]["status"], "completed");
    let queue = f.queue().await;
    assert_eq!(queue["policy"]["rooms"].as_array().unwrap().len(), 1);
    let room = &queue["policy"]["rooms"][0];
    assert_eq!(room["matchmaking"]["seed"], 42);
    assert_eq!(
        (
            &room["minimum"],
            &room["capacity"],
            &room["countdown_seconds"]
        ),
        (&json!(3), &json!(4), &json!(9))
    );
}

#[tokio::test]
async fn production_follows_the_lobby_and_needs_its_own_confirmation() {
    let f = Fixture::new().await;
    f.servers(false).await;
    let key = json!({"key":"hill"});
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.publish", key).await;
    f.lobby("prod").await;
    let input = json!({"key":"hill", "replicas":0});
    assert_eq!(
        f.refused(LAUNCH, input.clone()).await.code,
        ErrorCode::Forbidden
    );
    let live = f.approve_change(LAUNCH, input).await;
    let group = f
        .read(
            "group.get",
            json!({
                "network_id":f.network(), "group_id":live["group_id"]
            }),
        )
        .await;
    assert_eq!(group["environment"], "prod");
    assert_eq!(group["policy"]["ready_buffer"], json!({"ready":0,"max":1}));
}

#[tokio::test]
async fn stale_or_failed_launch_leaves_neither_a_template_nor_a_room() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let key = json!({"key":"hill"});
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.publish", key.clone()).await;
    let plan: Plan =
        serde_json::from_value(f.call(LAUNCH, Mode::Plan, &key).await.unwrap()).unwrap();
    let network = json!({"network_id":f.network()});
    let before = f.read("template.list", network.clone()).await;
    let queues = f
        .change(
            "queue.settings.set",
            json!({
                "network_id":f.network(), "expected_revision":0, "policy":{"grace_seconds":10}
            }),
        )
        .await;
    let result = f
        .ops
        .dispatch(
            &f.ctx.fresh(),
            LAUNCH,
            Call {
                input: key,
                mode: Mode::Apply,
                plan_id: Some(plan.plan_id),
            },
        )
        .await;
    assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
    let blocked = f.refused(LAUNCH, json!({"key":"hill","replicas":10})).await;
    assert_eq!(blocked.code, ErrorCode::Conflict, "{blocked}");
    assert_eq!(f.queue().await, queues);
    assert_eq!(f.read("template.list", network).await, before);
    assert_eq!(f.groups().await.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_new_version_opens_for_people_in_line_and_leaves_their_room_alone() {
    use atoll_control::{admission::Authority, queues::Entrance};

    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let key = json!({"key":"hill"});
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.publish", key.clone()).await;
    let launched = f.change(LAUNCH, json!({"key":"hill","replicas":0})).await;
    let mut queue = f.queue().await;
    let room = &mut queue["policy"]["rooms"][0];
    for (field, value) in [
        ("minimum", 3),
        ("shorten_at", 4),
        ("countdown_seconds", 30),
        ("short_seconds", 5),
    ] {
        room[field] = json!(value);
    }
    f.change(
        "queue.settings.set",
        json!({
            "network_id":f.network(),"expected_revision":queue["revision"],"policy":queue["policy"]
        }),
    )
    .await;
    let queue = f.queue().await;
    let network = serde_json::from_value(f.network()).unwrap();
    let group = serde_json::from_value(launched["group_id"].clone()).unwrap();
    let player = crate::control::holding_player(&f.store, network, "Early");
    Authority::managed(f.store.clone(), network)
        .enqueue_at(player, &Entrance::Menu { group }, &[], Default::default())
        .unwrap();

    f.change("game.scaffold", capture(json!({"numbers":{"target":5}})))
        .await;
    f.test("hill").await;
    let second = f.change("game.publish", key.clone()).await;
    let next = f.change(LAUNCH, key.clone()).await;
    assert_eq!(next["release_id"], second["release_id"]);
    assert_eq!(f.queue().await, queue);

    // Another number of places is another room, so nobody may be in line. A
    // version may only add places: fewer would need another kind of entry.
    f.change(
        "game.scaffold",
        capture(json!({"numbers":{"target":5},"teams":{"red":5,"blue":5}})),
    )
    .await;
    f.test("hill").await;
    f.change("game.publish", key.clone()).await;
    assert_eq!(f.refused(LAUNCH, key).await.code, ErrorCode::Conflict);
}

#[tokio::test]
async fn ghost_lobby_stops_menu_visits_when_the_game_is_withdrawn_during_the_wait() {
    use atoll_control::{MenuTransfer, admission::Authority, menu_transfer, queues::Entrance};
    use atoll_routing::seats::SeatError;

    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let network = serde_json::from_value(f.network()).unwrap();
    let from = serde_json::from_value(f.groups().await[0]["id"].clone()).unwrap();
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let baseline = f.change("game.publish", json!({"key":"hill"})).await;
    let trial = f.trial_publication().await;
    let launched = f
        .change(LAUNCH, json!({"key":"hill","release":trial,"replicas":0}))
        .await;
    let group = serde_json::from_value(launched["group_id"].clone()).unwrap();
    let gate = || {
        f.store
            .read(|tx| Ok(menu_transfer(tx, network, from, group)?))
            .unwrap()
    };
    let seats = Authority::managed(f.store.clone(), network);
    let enter = |name| {
        let player = crate::control::holding_player(&f.store, network, name);
        seats.enqueue_at(player, &Entrance::Menu { group }, &[], Default::default())
    };
    assert_eq!(gate(), Some(MenuTransfer::WaitingRoom));
    let (ticket, _) = enter("Early").unwrap();
    assert!(!seats.queue_position(ticket, true).unwrap().game_refused);
    f.end_untried_publication();
    assert_eq!(gate(), None);
    // Following a channel changes who will recover the arena. It cannot
    // make the withdrawn revision safe while that change is pending.
    let policy =
        |follow: Option<&str>| json!({"network_id":network,"group_id":group,"follow":follow});
    f.change("group.content.set", policy(Some("dev"))).await;
    assert_eq!(gate(), None);
    // The proxy may already have picked up the move when the gate closed.
    assert!(matches!(enter("Late"), Err(SeatError::Ineligible)));
    seats.refresh().unwrap();
    assert!(seats.queue_position(ticket, true).unwrap().game_refused);
    seats.leave_queue(ticket, false).unwrap();
    f.change("group.content.set", policy(None)).await;
    let restored = f
        .change(
            LAUNCH,
            json!({"key":"hill","release":baseline["release_id"],"replicas":0}),
        )
        .await;
    assert_eq!(restored["group_id"], launched["group_id"]);
    assert_eq!(gate(), Some(MenuTransfer::WaitingRoom));

    // Neither turning off matchmaking nor deleting the room may bypass
    // the release check at match allocation.
    let mut queue = f.queue().await;
    queue["policy"]["rooms"][0]["matchmaking"] = Value::Null;
    f.change(
        "queue.settings.set",
        json!({
            "network_id":network,"expected_revision":queue["revision"],"policy":queue["policy"]
        }),
    )
    .await;
    assert_eq!(gate(), None);
    assert!(matches!(enter("Changed"), Err(SeatError::Ineligible)));
    let mut queue = f.queue().await;
    queue["policy"]["rooms"] = json!([]);
    f.change(
        "queue.settings.set",
        json!({
            "network_id":network,"expected_revision":queue["revision"],"policy":queue["policy"]
        }),
    )
    .await;
    assert_eq!(gate(), None);
}

#[tokio::test]
async fn ghost_lobby_names_the_trial_and_refuses_a_withdrawn_gate() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let lobby = &f.groups().await[0];
    f.change(
        "group.content.set",
        json!({"network_id":f.network(),"group_id":lobby["id"],"follow":"dev"}),
    )
    .await;
    f.change("game.scaffold", ring()).await;
    f.test("arena").await;
    f.change("game.publish", json!({"key":"arena"})).await;
    let input = json!({"template":"ghost-house","key":"manor"});
    let draft = f
        .change(
            "game.scaffold",
            json!({"template":"ghost-house","key":"manor","name":"Manor"}),
        )
        .await;
    assert_eq!(f.test("manor").await["passed"], true);
    let trial = f.publish_trial(&draft["draft_id"]).await;
    let pack = json!({"release":trial});
    f.change("pack.build", pack.clone()).await;
    f.change("pack.publish", pack).await;
    let opened = f.change(LAUNCH, json!({"key":"manor","replicas":0})).await;
    assert_eq!(opened["release_id"], trial);
    let plan: Plan =
        serde_json::from_value(f.call("lobby.scaffold", Mode::Plan, &input).await.unwrap())
            .unwrap();
    assert_eq!(plan.impact.changes["game_release"], trial);
    assert_eq!(plan.impact.changes["on_trial"], true);
    assert!(plan.impact.warnings.iter().any(|w| w.contains("on trial")));

    f.end_untried_publication();
    let stale = Call {
        mode: Mode::Apply,
        input: input.clone(),
        plan_id: Some(plan.plan_id),
    };
    let error = f
        .ops
        .dispatch(&f.ctx.fresh(), "lobby.scaffold", stale)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let refused = f.refused("lobby.scaffold", input).await;
    assert!(refused.message.contains("withdrawn"), "{refused:?}");
}

#[tokio::test]
async fn ghost_lobby_selects_the_reviewed_map_only_with_its_release() {
    const SCAFFOLD: &str = "lobby.scaffold";
    let f = Fixture::new().await;
    f.servers(false).await;
    let template_pack = f.store.blobs().put(b"template pack").unwrap();
    f.lobby_with_pack("dev", Some(template_pack)).await;
    let network = f.network();
    let lobby = &f.groups().await[0];
    let input = json!({"template":"ghost-house","key":"manor"});
    let game = json!({"template":"ghost-house","key":"manor","name":"Manor","seed":17});
    f.change("game.scaffold", game.clone()).await;
    assert_eq!(
        f.refused(SCAFFOLD, input.clone()).await.code,
        ErrorCode::Conflict
    );
    assert_eq!(f.test("manor").await["passed"], true);
    let publication = f.change("game.publish", json!({"key":"manor"})).await;
    let pack = json!({"release":publication["release_id"]});
    f.change("pack.build", pack.clone()).await;
    f.change("pack.publish", pack).await;
    let live = f.change(LAUNCH, json!({"key":"manor","replicas":0})).await;
    assert!(
        f.refused(SCAFFOLD, input.clone())
            .await
            .message
            .contains("follow")
    );
    f.change(
        "group.content.set",
        json!({
            "network_id":network,"group_id":lobby["id"],"follow":"dev"
        }),
    )
    .await;

    // The author has moved on. Use the seed that is open to players.
    let mut next = game;
    next["seed"] = json!(91);
    f.change("game.scaffold", next).await;
    // Writing content alone cannot approve a network map. Even a preview
    // must not expose a protected world or the route behind a sign.
    let mut editor = f.agent();
    editor.ctx.principal = Principal::new(
        AccountId::generate().to_string(),
        [
            "content.read",
            "cms.write",
            "cms.review",
            "network.read",
            "network.write",
            "maps.read",
            "maps.write",
        ],
    )
    .authenticated(PrincipalKind::Staff, TokenId::generate(), TestHost);
    editor.ctx.principal.scope = f.ctx.principal.scope.clone();
    assert_eq!(
        editor
            .call(SCAFFOLD, Mode::DryRun, &input)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let plan = f.call(SCAFFOLD, Mode::DryRun, &input).await.unwrap();
    let changes = &plan["changes"];
    assert_eq!(changes["seed"], 17);
    assert_eq!(changes["on_trial"], false);
    assert_eq!(changes["map_release"]["time"], 18000);
    assert_eq!(changes["map_release"]["approve"], true);
    assert!(changes["map_release"]["reuse"].is_null());
    assert_eq!(changes["destination"], live["group_id"]);
    assert!(
        !f.stored(
            changes["map_release"]["world"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap()
        )
    );
    // Both proposals saw the lobby without an active draft. Only the first
    // can claim it. Retrying that very request returns the original receipt.
    let prepare = async || {
        let plan: Plan =
            serde_json::from_value(f.call(SCAFFOLD, Mode::Plan, &input).await.unwrap()).unwrap();
        Call {
            mode: Mode::Apply,
            input: input.clone(),
            plan_id: Some(plan.plan_id),
        }
    };
    let first = prepare().await;
    let other = prepare().await;
    let request = f.ctx.fresh();
    let proposed = f
        .ops
        .dispatch(&request, SCAFFOLD, first.clone())
        .await
        .unwrap();
    assert_eq!(
        f.ops.dispatch(&request, SCAFFOLD, first).await.unwrap(),
        proposed
    );
    assert_eq!(
        f.ops
            .dispatch(&f.ctx.fresh(), SCAFFOLD, other)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(proposed["previous_revision"], 1);
    assert_eq!(proposed["destination"], live["group_id"]);
    assert_eq!(f.change(SCAFFOLD, input.clone()).await, proposed);
    let draft = &proposed["draft_id"];
    let state = f.read("kraken.draft.get", json!({"draft_id":draft})).await;
    assert_eq!(state["edit_version"], proposed["edit_version"]);
    let mut entries = std::collections::BTreeMap::new();
    let diff = f
        .read("kraken.draft.diff", json!({"draft_id":draft,"limit":32}))
        .await;
    assert!(diff["next_cursor"].is_null());
    for item in diff["items"].as_array().unwrap() {
        let row = f.entry(draft, &item["id"]).await;
        let key = row["key"].as_str().unwrap().split_once('/').unwrap().1;
        entries.insert(key.to_owned(), row["payload"].clone());
    }
    assert_eq!(entries["grave_3"]["view_range"], 4);
    assert!(
        entries["grave_3"]["lines"][0]["packaged"]
            .as_str()
            .unwrap()
            .contains("NOBODY FOUND HIM")
    );
    assert_eq!(
        entries["wind"]["sound"]["event"],
        "minecraft:ambient.soul_sand_valley.loop"
    );
    let action = &entries["caretaker"]["dialogue"][0]["choices"][0]["action"];
    assert_eq!(action["kind"], "transfer");
    assert_eq!(action["route"], entries["gate"]["destination"]["route"]);
    assert_eq!(
        entries["settings"]["routes"][action["route"].as_str().unwrap()],
        live["group_id"]
    );
    let templates = f.read("template.list", json!({"network_id":network})).await;
    let hub = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == lobby["template_id"])
        .unwrap();
    assert_eq!(hub["revisions"].as_object().unwrap().len(), 1);
    let original = &hub["revisions"]["1"];
    let mut manifest = original.clone();
    let selection = |revision: &Value| {
        json!({
            "network_id":network,"template_id":hub["id"],"revision":revision
        })
    };
    let template = |m: &Value| json!({"network_id":network,"template_id":hub["id"],"manifest":m});
    // A release of the game alone still resolves to the platform.
    manifest["content_release"] = publication["release_id"].clone();
    let old = f.change("template.publish", template(&manifest)).await;
    let old_pin = selection(&old["revision"]);
    assert!(
        f.call("map.template.get", Mode::default(), &old_pin)
            .await
            .is_err()
    );
    let published = f
        .change("kraken.release.publish", f.submit(draft).await)
        .await;
    manifest["content_release"] = published["release_id"].clone();
    let revision = f.change("template.publish", template(&manifest)).await;
    let selected = f
        .read("map.template.resolve", selection(&revision["revision"]))
        .await;
    assert_eq!(selected["revision"], changes["map_release"]["world"]);
    assert_eq!(selected["map"], proposed["map"]);
    assert_eq!(selected["release"], proposed["map_release"]);
    assert!(
        f.call("map.template.get", Mode::default(), &old_pin)
            .await
            .is_err()
    );
    let plan = f.call(SCAFFOLD, Mode::DryRun, &input).await.unwrap();
    assert_eq!(plan["changes"]["map_release"]["approve"], false);
    assert_eq!(
        plan["changes"]["map_release"]["reuse"],
        proposed["map_release"]
    );
    let repeated = f.change(SCAFFOLD, input).await;
    assert_eq!(repeated["map_release"], proposed["map_release"]);
}

async fn opened_lobby() -> (Fixture, Value) {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.lobby("dev").await;
    let lobby = f.groups().await[0].clone();
    f.change(
        "group.content.set",
        json!({
            "network_id": f.network(), "group_id": lobby["id"], "follow":"dev"
        }),
    )
    .await;
    f.change(
        "game.scaffold",
        json!({
            "template":"ghost-house", "key":"manor", "name":"Manor", "seed":17
        }),
    )
    .await;
    assert_eq!(f.test("manor").await["passed"], true);
    let publication = f.change("game.publish", json!({"key":"manor"})).await;
    let pack = json!({"release":publication["release_id"]});
    f.change("pack.build", pack.clone()).await;
    f.change("pack.publish", pack).await;
    f.change(LAUNCH, json!({"key":"manor","replicas":0})).await;
    (f, lobby)
}

#[tokio::test]
async fn ghost_lobby_keeps_edits_and_accepts_extra_routes_but_checks_the_gate() {
    let (f, lobby) = opened_lobby().await;
    let input = json!({"template":"ghost-house","key":"manor"});
    let proposal = f.change("lobby.scaffold", input.clone()).await;
    let draft = &proposal["draft_id"];
    let diff = f
        .read("kraken.draft.diff", json!({"draft_id":draft, "limit":32}))
        .await;
    let find = |suffix: &str| {
        let row = diff["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["after"]["key"].as_str().unwrap().ends_with(suffix))
            .unwrap();
        (
            row["id"].clone(),
            row["after"]["key"].as_str().unwrap().to_string(),
        )
    };
    let (keeper, npc) = find("/caretaker");
    let (settings, routes) = find("/settings");
    f.patch(
        draft,
        &keeper,
        "/name/translations/en",
        json!("The last keeper"),
    )
    .await;
    f.patch(draft, &settings, "/routes/courtyard", lobby["id"].clone())
        .await;
    let version = f.version(draft).await;
    let plan = f
        .call("lobby.scaffold", Mode::DryRun, &input)
        .await
        .unwrap();
    assert_eq!(plan["changes"]["entries"], json!([]));
    let fields = &plan["changes"]["differences"];
    assert_eq!(fields[&npc], json!(["name"]));
    assert_eq!(fields[&routes], json!(["routes"]));
    let repeated = f.change("lobby.scaffold", input.clone()).await;
    assert_eq!(repeated["draft_id"], *draft);
    assert_eq!(repeated["edit_version"], version);
    f.change("kraken.release.publish", f.submit(draft).await)
        .await;
    let pending = || {
        f.store
            .read(|tx| {
                Ok(atoll_control::pending_follows(
                    tx,
                    &f.store,
                    atoll_types::Timestamp::now(),
                )?)
            })
            .unwrap()
    };
    let follows = pending();
    assert!(follows.blocked.is_empty());
    assert_eq!(follows.steps.len(), 1);
    f.store
        .read(|tx| Ok(follows.steps[0].check_lobby_map(tx, &f.store)?))
        .unwrap();

    // A repeat after publication opens an editable draft without copying
    // any authored entry into a new revision.
    let fresh = f.change("lobby.scaffold", input.clone()).await;
    let next = &fresh["draft_id"];
    assert_ne!(next, draft);
    assert_eq!(
        f.read("kraken.draft.diff", json!({"draft_id":next})).await["items"],
        json!([])
    );
    assert_eq!(
        f.entry(next, &keeper).await["payload"]["name"]["translations"]["en"],
        "The last keeper"
    );
    assert_eq!(
        f.entry(next, &settings).await["payload"]["routes"]["courtyard"],
        lobby["id"]
    );
    // An owner who retargets the generated gate by hand keeps that edit,
    // but it does not acquire a map approval as a side effect of a repeat.
    let route = plan["changes"]["route"].as_str().unwrap();
    f.patch(
        next,
        &settings,
        &format!("/routes/{route}"),
        lobby["id"].clone(),
    )
    .await;
    f.change("lobby.scaffold", input).await;
    assert_eq!(
        f.entry(next, &settings).await["payload"]["routes"][route],
        lobby["id"]
    );
    f.change("kraken.release.publish", f.submit(next).await)
        .await;
    let refused = pending();
    assert!(refused.steps.is_empty());
    assert_eq!(refused.blocked.len(), 1);
    assert!(
        refused.blocked[0]
            .1
            .error
            .message
            .contains("gate destination")
    );
}

#[tokio::test]
async fn ghost_lobby_reuses_one_publication_after_discard_and_a_new_destination() {
    let (f, _) = opened_lobby().await;
    let first = f
        .change(
            "lobby.scaffold",
            json!({"template":"ghost-house","key":"manor"}),
        )
        .await;
    let map = &first["map"];
    let release = &first["map_release"];
    f.change(
        "kraken.draft.discard",
        json!({
            "draft_id": first["draft_id"], "expected": first["edit_version"]
        }),
    )
    .await;
    let publication = json!({"map":map,"release":release});
    let retained = f.read("map.release.get", publication.clone()).await;
    assert_eq!(retained["id"], *release);

    // The second game has a different room but the same seed and runtime.
    f.change(
        "game.scaffold",
        json!({
            "template":"ghost-house", "key":"tower", "name":"Tower", "seed":17
        }),
    )
    .await;
    assert_eq!(f.test("tower").await["passed"], true);
    let published = f.change("game.publish", json!({"key":"tower"})).await;
    let pack = json!({"release":published["release_id"]});
    f.change("pack.build", pack.clone()).await;
    f.change("pack.publish", pack).await;
    let opened = f.change(LAUNCH, json!({"key":"tower","replicas":0})).await;
    assert_ne!(opened["group_id"], first["destination"]);
    let input = json!({"template":"ghost-house","key":"tower"});
    let before = f.read("map.list", json!({})).await;
    let plan = f
        .call("lobby.scaffold", Mode::DryRun, &input)
        .await
        .unwrap();
    assert_eq!(plan["changes"]["map_release"]["reuse"], *release);

    // The same scope does not confer rights to a protected release. Refuse
    // reuse rather than creating a second copy for an unauthorized caller.
    f.change("map.access.set", json!({
        "map":map, "version":0,
        "policy":{"world":{(f.ctx.principal.id.clone()):["admin","read","edit","release"]},"regions":{}}
    })).await;
    assert_eq!(
        f.agent()
            .call("lobby.scaffold", Mode::DryRun, &input)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    f.change("map.archive", json!({"map":map,"archived":true}))
        .await;
    let visible = f.read("map.list", json!({})).await;
    assert!(
        !visible
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| &entry["id"] == map)
    );
    let archived = f.read("map.list", json!({"include_archived":true})).await;
    assert!(
        archived
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| &entry["id"] == map && entry["archived"] == true)
    );
    assert_eq!(f.read("map.release.get", publication).await, retained);
    let error = f.refused("lobby.scaffold", input.clone()).await;
    assert!(error.message.contains("archived"), "{error:?}");
    f.change("map.archive", json!({"map":map,"archived":false}))
        .await;
    let second = f.change("lobby.scaffold", input).await;
    assert_eq!(second["map"], *map);
    assert_eq!(second["map_release"], *release);
    assert_ne!(second["draft_id"], first["draft_id"]);
    assert_eq!(second["destination"], opened["group_id"]);
    assert_eq!(f.read("map.list", json!({})).await, before);
}

#[tokio::test]
async fn ghost_lobby_approves_dev_and_production_and_opens_the_promoted_gate() {
    use atoll_kraken::{Kraken, ReviewDecision, builtin::NETWORK_SETTINGS};

    let (f, dev) = opened_lobby().await;
    // Both groups can reach the same arena. Only their Kraken heads differ.
    let live = f
        .change(
            "group.create",
            json!({
                "network_id":f.network(), "name":"live", "kind":"lobby", "environment":"dev",
                "template_id":dev["template_id"], "revision":1, "follow":"production",
                "policy":{"fixed":{"replicas":0}}
            }),
        )
        .await;
    let input = json!({"template":"ghost-house","key":"manor"});
    let plan: Plan =
        serde_json::from_value(f.call("lobby.scaffold", Mode::Plan, &input).await.unwrap())
            .unwrap();
    let groups = plan.impact.changes["groups"].as_object().unwrap();
    assert_eq!(groups.len(), 2);
    for (group, environment) in [(&dev, "dev"), (&live, "production")] {
        let row = &groups[group["id"].as_str().unwrap()];
        assert_eq!(row["environment"], environment);
        assert_eq!(row["name"], group["name"]);
    }
    let route = plan.impact.changes["route"].as_str().unwrap();
    let proposal = f
        .ops
        .dispatch(
            &f.ctx.fresh(),
            "lobby.scaffold",
            Call {
                mode: Mode::Apply,
                input,
                plan_id: Some(plan.plan_id),
            },
        )
        .await
        .unwrap();
    let published = f
        .change(
            "kraken.release.publish",
            f.submit(&proposal["draft_id"]).await,
        )
        .await;
    let controller = Context::new(Principal::new("rollout-controller", ["network.write"]))
        .with_service(WriteServices::new(f.store.clone(), TestHost));
    let follow = async || {
        let blocked = atoll_ops::follow::follow_content(&f.ops, &controller)
            .await
            .unwrap();
        assert!(blocked.is_empty(), "{blocked:?}");
    };
    let group = |g: &Value| json!({"network_id":f.network(), "group_id":g["id"]});
    follow().await;
    assert_ne!(f.read("group.get", group(&dev)).await["revision"], 1);
    assert_eq!(f.read("group.get", group(&live)).await["revision"], 1);

    let cms = Kraken::new(
        f.store.clone(),
        serde_json::from_value(f.network()).unwrap(),
    );
    let author = AccountId::generate();
    let source = serde_json::from_value(published["release_id"].clone()).unwrap();
    let draft = cms.promote(source, "production", author).unwrap();
    let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
    cms.review(
        draft.id,
        candidate.digest,
        AccountId::generate(),
        ReviewDecision::Approve,
    )
    .unwrap();
    let promoted = cms.publish(draft.id, candidate.digest, author).unwrap();
    follow().await;

    let serving = f.read("group.get", group(&live)).await;
    let pin = json!({
        "network_id":f.network(), "template_id":live["template_id"], "revision":serving["revision"]
    });
    let selected = f.read("map.template.resolve", pin.clone()).await;
    assert_eq!(selected["map"], proposal["map"]);
    assert_eq!(selected["release"], proposal["map_release"]);
    let template = f.read("map.template.get", pin).await;
    assert_eq!(
        template["template"]["manifest"]["content_release"],
        json!(promoted.release)
    );
    let release = cms.release(promoted.release).unwrap();
    let gate = release
        .content
        .values()
        .find(|row| row.schema == NETWORK_SETTINGS && row.key.as_str().ends_with("/settings"))
        .unwrap();
    let settings = cms.get(gate.id, Some(gate.revision)).unwrap().unwrap();
    assert_eq!(settings.payload["routes"][route], proposal["destination"]);
}

#[tokio::test]
async fn ghost_lobby_approval_covers_exactly_the_followers_in_the_plan() {
    let (f, lobby) = opened_lobby().await;
    let input = json!({"template":"ghost-house","key":"manor"});
    let plan = async || {
        serde_json::from_value::<Plan>(f.call("lobby.scaffold", Mode::Plan, &input).await.unwrap())
            .unwrap()
    };
    let apply = async |plan: Plan| {
        f.ops
            .dispatch(
                &f.ctx.fresh(),
                "lobby.scaffold",
                Call {
                    mode: Mode::Apply,
                    input: input.clone(),
                    plan_id: Some(plan.plan_id),
                },
            )
            .await
    };
    let add = async |name: &str| {
        f.change(
            "group.create",
            json!({
                "network_id": f.network(), "name":name, "kind":"lobby", "environment":"dev",
                "template_id":lobby["template_id"], "revision":1, "follow":"dev",
                "policy":{"fixed":{"replicas":0}}
            }),
        )
        .await
    };
    let stale = plan().await;
    let other = add("annex").await;
    assert_eq!(apply(stale).await.unwrap_err().code, ErrorCode::Conflict);
    let current = plan().await;
    let groups = current.impact.changes["groups"].as_object().unwrap();
    assert_eq!(groups.len(), 2);
    assert!(current.impact.recovery[0].contains("map.archive"));
    for group in [&lobby, &other] {
        let id = group["id"].as_str().unwrap();
        assert_eq!(groups[id]["name"], group["name"]);
        let target = format!("({id}) to revision {}.", group["revision"]);
        assert!(
            current
                .impact
                .recovery
                .iter()
                .any(|line| line.ends_with(&target))
        );
        assert!(
            current
                .impact
                .resources
                .iter()
                .any(|resource| resource == id)
        );
    }
    let draft = apply(current).await.unwrap();
    let late = add("late").await;
    f.change("kraken.release.publish", f.submit(&draft["draft_id"]).await)
        .await;
    let follows = f
        .store
        .read(|tx| {
            Ok(atoll_control::pending_follows(
                tx,
                &f.store,
                atoll_types::Timestamp::now(),
            )?)
        })
        .unwrap();
    assert_eq!(follows.steps.len(), 2);
    for group in [&lobby, &other] {
        assert!(
            follows
                .steps
                .iter()
                .any(|step| json!(step.group_id) == group["id"])
        );
    }
    assert_eq!(follows.blocked.len(), 1);
    let ((_, id), blocked) = &follows.blocked[0];
    assert_eq!(json!(id), late["id"]);
    assert!(blocked.error.message.contains("approval"));
    assert!(blocked.error.message.contains("group.content.set"));
}

#[path = "../bedrock_corpus.rs"]
mod bedrock_corpus;
