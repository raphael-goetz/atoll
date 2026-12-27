//! A node that serves real assignments from the registry. No server process
//! or timer is needed to exercise a rollout's health and rollback decisions.

use super::*;
use atoll_control::{
    ARENA_CAPABILITY, ArenaReport, Manifest, RuntimePhase, RuntimeReport, RuntimeRequirements,
};

struct ArenaNode {
    host: Fixture,
    reference: Value,
}

impl ArenaNode {
    async fn new(f: &Fixture) -> Self {
        let (node, credential) = f.servers(false).await;
        f.lobby("dev").await;
        let mut host = f.agent();
        host.ctx.principal = Principal::new("node", ["node.assignments", "node.report"])
            .authenticated(PrincipalKind::Node, credential, TestHost);
        host.ctx.principal.scope = f.ctx.principal.scope.clone();
        Self {
            host,
            reference: json!({"network_id": f.network(), "node_id": node}),
        }
    }

    async fn poll(&self) -> Value {
        self.host
            .read("node.assignments", self.reference.clone())
            .await
    }

    async fn report(&self, row: &Value, phase: &str) {
        let mut input = self.reference.clone();
        input["instance_id"] = row["id"].clone();
        input["generation"] = row["generation"].clone();
        input["phase"] = json!(phase);
        input["reason"] = json!("node_acknowledged");
        if phase == "ready" {
            input["map"] = row["manifest"]["map"].clone();
        }
        self.host.change("node.report", input).await;
    }

    async fn serve(&self, f: &Fixture, group: &Value) {
        let instances = f.read("instance.list", group.clone()).await;
        let work = self.poll().await;
        for row in work["assignments"].as_array().unwrap() {
            if row["intent"] == "run"
                && instances
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| i["id"] == row["id"] && i["phase"] == "assigned")
            {
                for phase in ["preparing", "starting", "ready"] {
                    self.report(row, phase).await;
                }
            }
        }
        let work = self.poll().await;
        let mut rows = Vec::new();
        for row in work["assignments"].as_array().unwrap() {
            if row["intent"] != "run" {
                continue;
            }
            let manifest: Manifest = serde_json::from_value(row["manifest"].clone()).unwrap();
            let required = RuntimeRequirements::from(&manifest);
            let mut runtime = RuntimeReport {
                phase: RuntimePhase::Ready,
                capabilities: required.required_capabilities,
                release: required.release,
                map: required.map,
                connection_limit: required.connection_limit,
                participant_limit: required.participant_limit,
                connections: Some(0),
                participants: Some(0),
                arena: Some(ArenaReport {
                    capacity: 1,
                    ..Default::default()
                }),
                ..Default::default()
            };
            for capability in ["java", "velocity", ARENA_CAPABILITY] {
                runtime.capabilities.insert(capability.into());
            }
            runtime.metrics.tick_count = 2;
            runtime.metrics.tick_ns = 100_000;
            runtime.metrics.rss_bytes = 512;
            runtime.metrics.tps_milli = 20_000;
            rows.push(json!({
                "instance_id": row["id"], "generation": row["generation"],
                "live": true, "ready": true, "cpu_millis": 100, "rss_bytes": 512,
                "attempts": 1, "limits_enforced": false, "runtime": runtime,
            }));
        }
        self.host
            .change(
                "node.heartbeat",
                json!({
                    "network_id": f.network(), "node_id": self.reference["node_id"],
                    "generation": work["generation"], "architecture":"test", "labels":[],
                    "logical_cpus":4, "total_memory_bytes":4_294_967_296_u64,
                    "available_memory_bytes":3_221_225_472_u64, "cpu_millis":200,
                    "cached_digests":[], "instances":rows,
                }),
            )
            .await;
    }

    async fn stop_retiring(&self) {
        let work = self.poll().await;
        let old = work["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["intent"] == "drain")
            .unwrap();
        self.report(old, "draining").await;
        self.report(old, "stopped").await;
    }

    async fn acknowledge_match(&self, f: &Fixture, action: Value, state: &str) {
        let work = self.poll().await;
        let row = &work["assignments"][0];
        let command = &row["arena_command"];
        assert_eq!(command["action"], action);
        let samples = f.read("node.health", self.reference.clone()).await;
        let mut heartbeat = samples.as_array().unwrap().last().unwrap()["heartbeat"].clone();
        heartbeat["generation"] = work["generation"].clone();
        heartbeat["instances"][0]["runtime"]["arena"] = json!({
            "capacity":1, "last_command":{"sequence":command["sequence"], "match_id":7},
            "matches":[{"id":7, "map":row["manifest"]["map"], "revision":row["revision"],
                        "state":state, "resets":0, "players":0}]
        });
        self.host.change("node.heartbeat", heartbeat).await;
    }

    async fn fail(&self, slot: &Value) {
        let work = self.poll().await;
        let new = work["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| {
                row["id"] == slot["new"]["instance"]
                    && row["generation"] == slot["new"]["generation"]
            })
            .unwrap();
        self.report(new, "failed").await;
    }
}

#[tokio::test]
async fn a_sleeping_development_game_serves_the_redeployed_build_on_demand() {
    use std::time::Duration;

    use atoll_auth::{Authenticator, players::Subject};
    use atoll_control::{Instance, admission, queues::MatchPhase, scaling};
    use atoll_routing::{Purpose, RouteRequest, matchmaking::Deferred, seats::Member};
    use atoll_types::{
        InstanceId, Timestamp,
        players::{Destination, Profile},
    };

    let f = Fixture::new().await;
    let node = ArenaNode::new(&f).await;
    let game = json!({"key":"manor"});
    f.change(
        "game.scaffold",
        json!({
            "template":"ghost-house", "key":"manor", "name":"Manor", "values":{"players":8}
        }),
    )
    .await;
    f.test("manor").await;
    f.change("game.deploy", game.clone()).await;
    let view = f.read("game.get", game.clone()).await;
    let group = json!({"network_id":f.network(), "group_id":view["group_id"]});
    let mut policy = group.clone();
    policy["policy"] = json!({"fixed":{"replicas":1}});
    policy["dev_idle_seconds"] = json!(3);
    f.change("group.scaling.set", policy).await;
    node.serve(&f, &group).await;
    let idle = Timestamp::now()
        .checked_add(Duration::from_secs(4))
        .unwrap();
    assert!(scaling::run_once(&f.store, idle).unwrap().is_empty());
    node.stop_retiring().await;
    let asleep = f.read("game.get", game.clone()).await;
    assert_eq!(asleep["development"]["state"], "waiting");

    let bytes = b"component for the next round";
    let upload = f.upload(bytes).await;
    f.change(
        "game.build.push",
        json!({
            "key":"manor", "upload":upload, "digest":BlobId::digest(bytes)
        }),
    )
    .await;
    f.test("manor").await;
    let plan = f.call("game.deploy", Mode::DryRun, &game).await.unwrap();
    assert!(plan["warnings"].to_string().contains("on demand"));
    let deployed = f.change("game.deploy", game.clone()).await;
    assert_eq!(deployed["revision"], 2);
    let view = f.read("game.get", game).await;
    let dev = &view["development"];
    assert_eq!(dev["state"], "waiting");
    assert_eq!(dev["revision"], 2);
    assert_eq!(dev["group_id"], group["group_id"]);
    assert_eq!(node.poll().await["assignments"], json!([]));

    // Let the first ready ticket close the roster without a wall-clock wait.
    let network = serde_json::from_value(f.network()).unwrap();
    let mut queues = f
        .read("queue.settings.get", json!({"network_id":network}))
        .await;
    queues["policy"]["rooms"][0]["countdown_seconds"] = json!(0);
    f.change(
        "queue.settings.set",
        json!({
            "network_id":network,"expected_revision":queues["revision"],"policy":queues["policy"]
        }),
    )
    .await;
    let auth = Authenticator::new(f.store.clone());
    let proxy = InstanceId::generate();
    let raw: u128 = OperationId::generate().into_ulid().into();
    let player = format!("{raw:032x}").parse().unwrap();
    let login = auth
        .player_login(
            Subject { network, player },
            Profile {
                name: "Visitor".into(),
                skin: None,
            },
            Destination {
                proxy,
                backend: proxy,
                world: "atoll:holding".into(),
            },
        )
        .unwrap();
    let member = Member {
        player,
        epoch: login.session().epoch,
        reference: Some(
            auth.player_context(&login)
                .unwrap()
                .principal
                .id
                .parse()
                .unwrap(),
        ),
    };
    let seats = admission::Authority::managed(f.store.clone(), network);
    let host = dev["host"].as_str().unwrap();
    let key = seats.enqueue(member, host, &[]).unwrap();
    let position = || seats.queue_position(key, true).unwrap();
    assert_eq!(position().deferred, Some(Deferred::Capacity));
    assert!(
        scaling::run_once(&f.store, Timestamp::now())
            .unwrap()
            .is_empty()
    );
    let work = node.poll().await;
    let row = &work["assignments"][0];
    assert_eq!(row["revision"], 2);
    assert_eq!(row["manifest"]["game"], json!(BlobId::digest(bytes)));
    assert_eq!(row["manifest"]["distro"], "dev");
    seats.refresh().unwrap();
    assert_eq!(position().deferred, Some(Deferred::Capacity));
    node.serve(&f, &group).await;
    seats.refresh().unwrap();
    let preparing = position();
    assert_eq!((preparing.deferred, preparing.remaining), (None, Some(0)));
    node.acknowledge_match(&f, json!({"create":{"revision":2}}), "ready")
        .await;
    seats.refresh().unwrap();
    assert_eq!(position().remaining, Some(0));
    assert!(position().offer.is_none());
    node.acknowledge_match(&f, json!({"default_game":{"match_id":7}}), "ready")
        .await;
    seats.refresh().unwrap();

    let (request, target) = position().offer.unwrap();
    let servers: Vec<Instance> =
        serde_json::from_value(f.read("instance.list", group).await).unwrap();
    let dest = servers[0].routing_replica(Timestamp::now());
    assert_eq!(target, dest.target());
    let route = RouteRequest {
        purpose: Purpose::PartyMove,
        host: host.into(),
        group: Some(dest.group.clone()),
        instance: Some(dest.replica.clone()),
        ..Default::default()
    };
    let claim = seats.reserve(request, member, &route, &dest, true).unwrap();
    assert_eq!(claim.placement.unwrap().slot, Some(7));
    seats.redeem(&claim).unwrap();
    seats.confirm(&claim, member.epoch).unwrap();
    seats.refresh().unwrap();
    node.acknowledge_match(&f, json!({"start":{"match_id":7}}), "running")
        .await;
    seats.refresh().unwrap();
    assert_eq!(
        seats.inspect_queues().unwrap().matches[0].phase,
        MatchPhase::Running
    );
}

async fn publish(f: &Fixture, target: u32) -> Value {
    f.change(
        "game.scaffold",
        capture(json!({"numbers":{"target":target}})),
    )
    .await;
    f.test("hill").await;
    f.change("game.publish", json!({"key":"hill"})).await["release_id"].clone()
}

#[tokio::test]
async fn a_sleeping_arena_reports_placement_and_wakes_only_when_it_fits() {
    use atoll_control::scaling::{DemandStage, DemandTicket, replace_demand};
    use atoll_routing::seats::ReservationId;
    use atoll_types::Timestamp;

    let f = Fixture::new().await;
    f.change(
        "environment.create",
        json!({"network_id": f.network(), "name":"dev"}),
    )
    .await;
    f.lobby("dev").await;
    publish(&f, 4).await;
    let cold = json!({"key":"hill", "replicas":0});
    let preview = f.call(LAUNCH, Mode::DryRun, &cold).await.unwrap();
    let placement = &preview["changes"]["placement"];
    assert_eq!(placement["sleeping"], true);
    assert_eq!(placement["startup_target"], 1);
    assert_eq!(placement["blocked"], json!(["No registered nodes"]));
    assert!(
        preview["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("no node"))
    );
    let opened = f.change(LAUNCH, cold).await;
    assert_eq!(opened["blocked"], placement["blocked"]);
    let group = json!({"network_id":f.network(),"group_id":opened["group_id"]});
    let before = f.read("group.get", group.clone()).await;
    let warm = json!({"key":"hill", "replicas":1});
    let plan: Plan =
        serde_json::from_value(f.call(LAUNCH, Mode::Plan, &warm).await.unwrap()).unwrap();
    assert_eq!(
        plan.impact.changes["placement"]["blocked"],
        opened["blocked"]
    );
    let refused = f.refused(LAUNCH, warm.clone()).await;
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("No registered nodes"));
    assert_eq!(f.read("group.get", group.clone()).await, before);
    f.change(
        "node.register",
        json!({
            "network_id":f.network(), "name":"local", "credential_id":TokenId::generate(),
            "capacity":{"cpu_millis":4000,"memory_mib":4096},
            "ports":[{"first":27000,"last":27000}]
        }),
    )
    .await;
    f.stale_launch(warm.clone(), plan).await;
    let two = f.refused(LAUNCH, json!({"key":"hill","replicas":2})).await;
    assert!(two.message.contains("ports"));
    // Omit replicas on relaunch. Demand in the original ready buffer must
    // still require a real placement even though its warm target is zero.
    let ticket = DemandTicket {
        unit: "players".into(),
        units: 2,
        stage: DemandStage::Queued,
        expires_at: Timestamp::now()
            .checked_add(std::time::Duration::from_secs(3600))
            .unwrap(),
    };
    let network = serde_json::from_value(f.network()).unwrap();
    let id = serde_json::from_value(opened["group_id"].clone()).unwrap();
    let tickets = [(ReservationId::generate(), ticket)].into();
    f.store
        .write(|tx| Ok(replace_demand(tx, network, id, &tickets)?))
        .unwrap();
    let keep = json!({"key":"hill"});
    let awake = f.call(LAUNCH, Mode::DryRun, &keep).await.unwrap();
    assert_eq!(awake["changes"]["placement"]["demand"], 1);
    assert_eq!(awake["changes"]["placement"]["sleeping"], false);
    let live = f.change(LAUNCH, keep).await;
    assert_eq!(live["revision"], 2);
    assert!(live.get("blocked").is_none());
    let instances = f.read("instance.list", group).await;
    assert_eq!(instances.as_array().unwrap().len(), 1);
    assert_eq!(instances[0]["revision"], 2);
    assert_eq!(instances[0]["phase"], "assigned");
    // The only port is reserved now. Replacing the build needs another.
    let next = f.call(LAUNCH, Mode::DryRun, &warm).await.unwrap();
    assert_eq!(next["changes"]["placement"]["startup_target"], 2);
    assert!(
        next["changes"]["placement"]["blocked"][0]
            .as_str()
            .unwrap()
            .contains("ports")
    );
}

#[tokio::test]
async fn withdrawal_fences_retries_before_and_after_a_first_canary_failure() {
    for before in [true, false] {
        let f = Fixture::new().await;
        let node = ArenaNode::new(&f).await;
        let first = publish(&f, 4).await;
        let trial = f.trial_publication().await;
        let opened = f
            .change(LAUNCH, json!({"key":"hill","release":trial}))
            .await;
        let group = json!({"network_id":f.network(),"group_id":opened["group_id"]});
        node.serve(&f, &group).await;
        let old = node.poll().await["assignments"][0].clone();
        f.change(LAUNCH, json!({"key":"hill","release":first}))
            .await;
        let rolling = f.read("group.get", group.clone()).await;
        if before {
            f.end_untried_publication();
        }
        node.fail(&rolling["rollout"]["slots"][0]).await;
        let state = f.read("group.get", group.clone()).await;
        if before {
            assert_eq!(state["rollout"]["status"], "rolling_back");
            let halted = f.change("group.rollout.advance", group.clone()).await;
            assert_eq!(halted["rollout"]["status"], "halted");
            assert!(
                halted["rollout"]["recovery"]
                    .as_str()
                    .unwrap()
                    .contains("withdrew")
            );
        } else {
            assert_eq!(state["rollout"]["status"], "rolled_back");
            f.end_untried_publication();
        }
        // The existing server stays up for address arrivals. Its later
        // crash can neither issue a new generation nor trigger a scale-up.
        let serving = node.poll().await;
        assert_eq!(serving["assignments"][0]["id"], old["id"]);
        assert_eq!(serving["assignments"][0]["generation"], old["generation"]);
        let mut crash = node.reference.clone();
        crash["instance_id"] = old["id"].clone();
        crash["generation"] = old["generation"].clone();
        crash["phase"] = json!("failed");
        crash["reason"] = json!("process_exited");
        crash["restart"] = json!(true);
        node.host.change("node.report", crash).await;
        assert_eq!(node.poll().await["assignments"], json!([]));
        if !before {
            let plan = f.read("group.scaling.plan", group.clone()).await;
            assert!(
                plan["plan"]["blocked"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r.as_str().unwrap().contains("withdrew"))
            );
        }
        f.refused("group.reconcile", group.clone()).await;

        // The same controller pass must still replenish another group.
        let network = serde_json::from_value(f.network()).unwrap();
        let lobby = atoll_control::CreateGroup::id_for(network, "lobby");
        f.change(
            "group.scale",
            json!({
                "network_id":network, "group_id":lobby, "replicas":1
            }),
        )
        .await;
        let serving = node.poll().await["assignments"][0].clone();
        f.change(
            "instance.drain",
            json!({
                "network_id":network, "group_id":lobby,
                "instance_id":serving["id"], "generation":serving["generation"]
            }),
        )
        .await;
        node.report(&serving, "stopped").await;
        let errors =
            atoll_control::scaling::run_once(&f.store, atoll_types::Timestamp::now()).unwrap();
        assert!(errors.keys().all(|id| json!(id) == group["group_id"]));
        let work = node.poll().await;
        assert_eq!(work["assignments"].as_array().unwrap().len(), 1);
        assert_eq!(work["assignments"][0]["group_id"], json!(lobby));
    }
}

#[tokio::test]
async fn rollback_never_restarts_a_withdrawn_arena() {
    for fallback in [false, true] {
        let f = Fixture::new().await;
        let node = ArenaNode::new(&f).await;
        let first = publish(&f, 4).await;
        if fallback {
            f.change(
                LAUNCH,
                json!({"key":"hill","replicas":0,"room":{"capacity":2}}),
            )
            .await;
        }
        let trial = f.trial_publication().await;
        let opened = f
            .change(
                LAUNCH,
                json!({"key":"hill","release":trial,"replicas":2,"room":{"capacity":4}}),
            )
            .await;
        let group = json!({"network_id":f.network(),"group_id":opened["group_id"]});
        f.change("group.reconcile", group.clone()).await;
        node.serve(&f, &group).await;
        let original = node.poll().await;
        let olds = original["assignments"].as_array().unwrap();
        assert_eq!(olds.len(), 2);
        f.end_untried_publication();
        publish(&f, 6).await;
        node.serve(&f, &group).await;
        f.change(LAUNCH, json!({"key":"hill","replicas":2})).await;
        node.serve(&f, &group).await;
        let advance = "group.rollout.advance";
        f.change(advance, group.clone()).await;
        node.stop_retiring().await;
        node.serve(&f, &group).await;
        let next = f.change(advance, group.clone()).await;
        node.fail(&next["rollout"]["slots"][1]).await;

        // The first old replica has drained. Replacing it with the same
        // release would reopen a withdrawn trial under a fresh generation.
        let step = f.change(advance, group.clone()).await;
        let rollout = &step["rollout"];
        assert!(rollout["recovery"].as_str().unwrap().contains("withdrew"));
        if fallback {
            assert_eq!(rollout["status"], "rolling_back");
            assert_eq!(rollout["from"], 1);
            assert_eq!(f.queue().await["policy"]["rooms"][0]["capacity"], 4);
            f.change(advance, group.clone()).await;
        } else {
            assert_eq!(rollout["status"], "halted");
            assert!(
                rollout["recovery"]
                    .as_str()
                    .unwrap()
                    .contains("game.launch")
            );
            f.refused("group.reconcile", group.clone()).await;
        }
        let work = node.poll().await;
        let assignments = work["assignments"].as_array().unwrap();
        assert!(assignments.iter().all(|a| {
            a["manifest"]["content_release"] != trial
                || olds
                    .iter()
                    .any(|old| old["id"] == a["id"] && old["generation"] == a["generation"])
        }));
        assert_eq!(
            assignments
                .iter()
                .any(|a| a["manifest"]["content_release"] == first),
            fallback
        );
        if fallback {
            // Drive the two surviving replicas through their separate
            // retirement gates. Every step must advance a concrete state.
            let mut step = f.read("group.get", group.clone()).await;
            while step["rollout"]["status"] == "rolling_back" {
                node.serve(&f, &group).await;
                let next = f.change(advance, group.clone()).await;
                assert_ne!(next["rollout"], step["rollout"]);
                if node.poll().await["assignments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|a| a["intent"] == "drain")
                {
                    node.stop_retiring().await;
                }
                step = next;
            }
            assert_eq!(step["rollout"]["status"], "rolled_back");
            assert_eq!(step["revision"], 1);
            assert_eq!(step["policy"]["ready_buffer"]["ready"], 0);
            assert_eq!(f.queue().await["policy"]["rooms"][0]["capacity"], 2);
        } else {
            // An explicit plan can still replace the mixed surviving fleet.
            f.change(LAUNCH, json!({"key":"hill","release":first}))
                .await;
        }
    }
}

#[tokio::test]
async fn an_arena_changes_its_room_and_scale_only_with_its_serving_build() {
    for fail in [true, false] {
        let f = Fixture::new().await;
        let node = ArenaNode::new(&f).await;
        publish(&f, 4).await;
        let initial = f
            .change(LAUNCH, json!({"key":"hill","room":{"capacity":2}}))
            .await;
        let group = json!({"network_id":f.network(),"group_id":initial["group_id"]});
        let before = f.queue().await;
        publish(&f, 5).await;
        node.serve(&f, &group).await;
        f.change(
            LAUNCH,
            json!({"key":"hill","room":{"capacity":4},"replicas":2}),
        )
        .await;
        let during = f.read("group.get", group.clone()).await;
        assert_eq!(during["rollout"]["status"], "running");
        assert_eq!(during["revision"], 1);
        assert_eq!(during["policy"]["fixed"]["replicas"], 1);
        assert_eq!(f.queue().await, before);
        let mut policy = before["policy"].clone();
        policy["rooms"][0]["countdown_seconds"] = json!(7);
        f.refused(
            "queue.settings.set",
            json!({
                "network_id":f.network(), "expected_revision":before["revision"], "policy":policy
            }),
        )
        .await;
        // An unrelated setting updated in the meantime must survive either outcome.
        let mut policy = before["policy"].clone();
        policy["grace_seconds"] = json!(9);
        let edited = f.change("queue.settings.set", json!({
            "network_id":f.network(), "expected_revision":before["revision"], "policy":policy
        })).await;
        if fail {
            node.fail(&during["rollout"]["slots"][0]).await;
            let after = f.read("group.get", group).await;
            assert_eq!(after["rollout"]["status"], "rolled_back");
            assert_eq!(after["revision"], 1);
            assert_eq!(after["policy"]["fixed"]["replicas"], 1);
            assert_eq!(f.queue().await, edited);
        } else {
            node.serve(&f, &group).await;
            f.change("group.rollout.advance", group.clone()).await;
            assert_eq!(f.queue().await, edited);
            node.stop_retiring().await;
            node.serve(&f, &group).await;
            let after = f.change("group.rollout.advance", group).await;
            assert_eq!(after["rollout"]["status"], "completed");
            assert_eq!(after["revision"], 2);
            assert_eq!(after["policy"]["fixed"]["replicas"], 2);
            let queue = f.queue().await;
            assert_eq!(queue["policy"]["rooms"][0]["capacity"], 4);
            assert_eq!(queue["policy"]["grace_seconds"], 9);
        }
    }
}
