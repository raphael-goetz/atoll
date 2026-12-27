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
