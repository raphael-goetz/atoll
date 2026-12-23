//! Games from templates through the registry, with a lab that only pretends
//! to play. The lab of the host is tested in `crates/atoll`.
#![cfg(test)]

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices,
    games::{
        Check, Finding, GameLab, GuestManifest, Lab, Progress, Runtime, SUITE_VERSION, Template,
        Trial,
    },
    jobs::State,
};
use atoll_store::{BlobId, Storage, Store, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, OperationId, TokenId};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

struct TestHost;

impl Authority for TestHost {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

impl AuditSink for TestHost {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }
}

/// Finishes every run at once with the finding that the test set.
struct FakeLab {
    runtime: BlobId,
    finding: Mutex<Finding>,
    runs: Mutex<HashMap<OperationId, Finding>>,
    trials: Mutex<Vec<Trial>>,
}

fn won() -> Finding {
    Finding {
        startup: Check::pass("a round started"),
        playability: Check::pass("red won"),
        limit: None,
        timeline: Vec::new(),
    }
}

impl GameLab for FakeLab {
    fn runtime(&self) -> Runtime {
        Runtime {
            pin: self.runtime,
            version: "test",
        }
    }

    fn component(&self, template: Template) -> Result<Vec<u8>, ApiError> {
        Ok(format!("component {}", template.name()).into_bytes())
    }

    fn check(&self, _: &GuestManifest, component: Vec<u8>) -> Result<(), ApiError> {
        if component.starts_with(b"component") {
            Ok(())
        } else {
            Err(ApiError::new(ErrorCode::InvalidInput, "not a component"))
        }
    }

    fn start(&self, id: OperationId, trial: Trial) -> Result<(), ApiError> {
        self.trials.lock().unwrap().push(trial);
        let finding = self.finding.lock().unwrap().clone();
        self.runs.lock().unwrap().insert(id, finding);
        Ok(())
    }

    fn poll(&self, id: OperationId) -> Option<Progress> {
        let runs = self.runs.lock().unwrap();
        runs.get(&id).cloned().map(|f| Progress::Done(Box::new(f)))
    }
}

struct Fixture {
    ops: Registry,
    store: Store,
    ctx: Context,
    lab: Arc<FakeLab>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let runtime = store.blobs().put(b"runtime").unwrap();
        let lab = Arc::new(FakeLab {
            runtime,
            finding: Mutex::new(won()),
            runs: Mutex::default(),
            trials: Mutex::default(),
        });
        let mut principal = Principal::new(
            AccountId::generate().to_string(),
            [
                "content.read",
                "content.write",
                "content.publish",
                "cms.write",
                "cms.review",
                "maps.read",
                "maps.write",
                "maps.release",
                "network.read",
                "network.write",
                "jobs.read",
                "ops.production",
            ],
        )
        .authenticated(PrincipalKind::Staff, TokenId::generate(), TestHost);
        principal.scope = format!("network:{}", NetworkId::generate());
        let ctx = Context::new(principal)
            .with_service(WriteServices::new(store.clone(), TestHost))
            .with_service(Lab(lab.clone()));
        Self {
            ops: Registry::standard().unwrap(),
            store,
            ctx,
            lab,
            _dir: dir,
        }
    }

    async fn call(&self, name: &str, mode: Mode, input: &Value) -> Result<Value, ApiError> {
        let call = Call {
            mode,
            input: input.clone(),
            plan_id: None,
        };
        self.ops.dispatch(&self.ctx.fresh(), name, call).await
    }

    async fn read(&self, name: &str, input: Value) -> Value {
        self.call(name, Mode::default(), &input).await.unwrap()
    }

    async fn try_change(&self, name: &str, input: Value) -> Result<Value, ApiError> {
        let plan: Plan =
            serde_json::from_value(self.call(name, Mode::Plan, &input).await?).unwrap();
        let apply = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(plan.plan_id),
        };
        self.ops.dispatch(&self.ctx.fresh(), name, apply).await
    }

    async fn change(&self, name: &str, input: Value) -> Value {
        self.try_change(name, input)
            .await
            .unwrap_or_else(|error| panic!("{name}: {error:?}"))
    }

    /// Run `game.test` to its end and return the report.
    async fn test(&self, key: &str) -> Value {
        let job = self.change("game.test", json!({"key": key})).await;
        for _ in 0..40 {
            // A waiting run releases its slot for a moment.
            if !self
                .ops
                .run_job_step(&self.store, |_| Ok(self.ctx.fresh()))
                .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            let state = self.read("job.get", job.clone()).await;
            let done: State = serde_json::from_value(state["state"].clone()).unwrap();
            if done == State::Committed {
                return self.read("game.report", json!({"key": key})).await;
            }
            assert_ne!(done, State::Failed, "{state}");
        }
        panic!("the test did not finish");
    }

    async fn entry(&self, draft: &Value, id: &Value) -> Value {
        self.read("kraken.draft.entry", json!({"draft_id": draft, "id": id}))
            .await
    }
}

fn capture(values: Value) -> Value {
    json!({"template": "capture", "key": "hill", "name": "Hill", "values": values})
}

fn id_of(written: &Value, key: &str) -> Value {
    written["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == key)
        .unwrap_or_else(|| panic!("no {key} in {written}"))["id"]
        .clone()
}

#[tokio::test]
async fn every_template_makes_a_definition_without_problems() {
    let f = Fixture::new();
    for template in ["capture", "ring", "parkour"] {
        let input = json!({"template": template, "key": template, "name": "A game"});
        // The plan names the entries before anything is written.
        let plan = f.call("game.scaffold", Mode::DryRun, &input).await.unwrap();
        let listed = plan["changes"]["entries"].as_array().unwrap().clone();
        assert!(listed.contains(&json!(format!("games:{template}/game"))));
        assert!(listed.contains(&json!(format!("games:{template}/map"))));

        let written = f.change("game.scaffold", input).await;
        assert_eq!(written["entries"].as_array().unwrap().len(), listed.len());
        assert_eq!(written["manifest"], plan["changes"]["manifest"]);

        let game = f.read("game.get", json!({"key": template})).await;
        assert_eq!(game["problems"], json!([]));
        assert_eq!(game["releasable"], false);
        assert_eq!(game["blocked_by"], "This game has not been tested");

        let report = f.test(template).await;
        assert_eq!(report["passed"], true, "{report}");
        assert_eq!(report["report"]["candidate"]["suite"], SUITE_VERSION);
    }
    // The bots play what the manifest shows.
    let trials = f.lab.trials.lock().unwrap();
    assert_eq!(trials.len(), 3);
    assert_eq!(trials[0].manifest.settings["target"], "3");
    assert_eq!(trials[0].manifest.settings["zone"], "9 64 -2 14 71 4");
    assert_eq!(
        trials[0].manifest.settings["kit.red"],
        "e1=minecraft:iron_sword*1@0, e2=minecraft:bread*4@8"
    );
    assert_eq!(trials[2].manifest.settings["fall_y"], "61");
}

#[tokio::test]
async fn equal_input_gives_equal_manifests_and_changes_nothing_twice() {
    let (first, second) = (Fixture::new(), Fixture::new());
    let one = first.change("game.scaffold", capture(json!({}))).await;
    let other = second.change("game.scaffold", capture(json!({}))).await;
    assert_eq!(
        serde_json::to_vec(&one["manifest"]).unwrap(),
        serde_json::to_vec(&other["manifest"]).unwrap()
    );
    // Written-out defaults are the same input.
    let templates = first.read("game.template.list", json!({})).await;
    let again = first
        .change("game.scaffold", capture(templates[0]["values"].clone()))
        .await;
    assert_eq!(again["manifest"], one["manifest"]);
    assert_eq!(again["entries"], json!([]));
    assert_eq!(again["draft_id"], one["draft_id"]);
}

#[tokio::test]
async fn every_wrong_value_is_reported_at_its_field() {
    let f = Fixture::new();
    let error = f
        .call(
            "game.scaffold",
            Mode::DryRun,
            &capture(json!({
                "numbers": {"target": 0, "speed": 1},
                "teams": {"red": 9},
                "kits": {"red": [{"item": "sword", "slot": 40}]},
                "markers": {"hill": {"kind": "zone", "min": [5, 64, 0], "max": [1, 64, 0]}},
            })),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let mut paths: Vec<&str> = error.details["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| problem["path"].as_str().unwrap())
        .collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "/values/kits/red/0/item",
            "/values/kits/red/0/slot",
            "/values/markers/hill",
            "/values/numbers/speed",
            "/values/numbers/target",
            "/values/teams/red",
        ]
    );
}

#[tokio::test]
async fn a_broken_spawn_reference_is_found_at_its_field_and_a_repair_passes() {
    let f = Fixture::new();
    let written = f.change("game.scaffold", capture(json!({}))).await;
    let draft = &written["draft_id"];
    let id = id_of(&written, "games:hill/game");
    let patch = |draft: Value, edits: Value| json!({"draft_id": draft["draft_id"], "expected": draft["edit_version"], "id": id, "edits": edits});
    let state = f.read("kraken.draft.get", json!({"draft_id": draft})).await;
    let entry = f.entry(draft, &id).await;
    let spawn = entry["payload"]["map"]["spawns"]["red_1"].clone();
    assert!(spawn.is_object(), "{entry}");
    f.change(
        "kraken.draft.patch",
        patch(
            state,
            json!([{"path": "/map/spawns/red_9", "value": spawn}]),
        ),
    )
    .await;

    let game = f.read("game.get", json!({"key": "hill"})).await;
    assert_eq!(game["problems"][0]["entry"], "games:hill/game");
    assert_eq!(game["problems"][0]["path"], "/map/spawns/red_9");
    let report = f.test("hill").await;
    let levels = report["report"]["levels"].as_array().unwrap();
    assert_eq!(levels[0]["level"], "definition");
    assert!(levels.iter().all(|level| level["passed"] == false));
    assert_eq!(report["report"]["problems"], game["problems"]);

    // Scaffolding again writes the entry as the form describes it.
    f.change("game.scaffold", capture(json!({}))).await;
    assert_eq!(f.test("hill").await["passed"], true);
}

#[tokio::test]
async fn a_report_counts_only_for_exactly_what_it_tested() {
    let f = Fixture::new();
    f.change("game.scaffold", capture(json!({}))).await;
    let refused = f
        .try_change("game.publish", json!({"key": "hill"}))
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    f.test("hill").await;

    // A kit, a rule and the map: each makes the report useless.
    for values in [
        json!({"kits": {"red": [{"item": "minecraft:stone_sword", "slot": 0}]}}),
        json!({"numbers": {"target": 4}}),
        json!({"markers": {"hill": {"kind": "zone", "min": [9, 64, -2], "max": [12, 70, 3]}}}),
    ] {
        f.change("game.scaffold", capture(values)).await;
        let game = f.read("game.get", json!({"key": "hill"})).await;
        assert_eq!(game["blocked_by"], "The game changed after its last test");
        f.try_change("game.publish", json!({"key": "hill"}))
            .await
            .unwrap_err();
        f.test("hill").await;
        assert_eq!(
            f.read("game.get", json!({"key": "hill"})).await["releasable"],
            true
        );
    }
}

#[tokio::test]
async fn a_game_that_cannot_be_won_is_started_but_not_released() {
    let f = Fixture::new();
    f.change("game.scaffold", capture(json!({}))).await;
    *f.lab.finding.lock().unwrap() = Finding {
        playability: Check::fail("nobody won"),
        ..won()
    };
    let report = f.test("hill").await;
    let passed: Vec<bool> = report["report"]["levels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|level| level["passed"].as_bool().unwrap())
        .collect();
    assert_eq!(passed, [true, true, true, false, false]);
    let game = f.read("game.get", json!({"key": "hill"})).await;
    assert_eq!(game["blocked_by"], "The last test of this game failed");
}

#[tokio::test]
async fn a_tested_game_is_published_and_the_kraken_operation_keeps_the_rule() {
    let f = Fixture::new();
    let written = f.change("game.scaffold", capture(json!({}))).await;
    let draft = &written["draft_id"];

    // The way around game.publish meets the same rule.
    let submitted = f
        .change(
            "kraken.review.request",
            json!({"draft_id": draft, "expected":
                f.read("kraken.draft.get", json!({"draft_id": draft})).await["edit_version"]}),
        )
        .await;
    let refused = f
        .try_change(
            "kraken.release.publish",
            json!({"draft_id": draft, "candidate": submitted["candidate"]}),
        )
        .await
        .unwrap_err();
    assert!(refused.message.contains("has not been tested"), "{refused}");

    f.test("hill").await;
    let published = f.change("game.publish", json!({"key": "hill"})).await;
    assert!(published["release_id"].is_string(), "{published}");
    let game = f.read("game.get", json!({"key": "hill"})).await;
    assert_eq!(game["release_id"], published["release_id"]);
    assert_eq!(game["draft_id"], Value::Null);

    // The next change goes to a new draft and needs a new test.
    let next = f
        .change("game.scaffold", capture(json!({"numbers": {"target": 5}})))
        .await;
    assert_ne!(next["draft_id"], written["draft_id"]);
    assert_eq!(next["entries"].as_array().unwrap().len(), 1);
    f.try_change("game.publish", json!({"key": "hill"}))
        .await
        .unwrap_err();
}

impl Fixture {
    async fn upload(&self, bytes: &[u8]) -> Value {
        let begun = self
            .change(
                "upload.begin",
                json!({"kind": "asset", "size": bytes.len(), "name": "game.wasm"}),
            )
            .await;
        let upload = &begun["upload"];
        self.change(
            "upload.append",
            json!({"upload": upload, "offset": 0, "data_base64": STANDARD.encode(bytes)}),
        )
        .await;
        self.change("upload.finish", json!({"upload": upload}))
            .await;
        upload.clone()
    }
}

#[tokio::test]
async fn a_pushed_component_is_checked_pinned_and_needs_a_new_test() {
    let f = Fixture::new();
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let bytes = b"component of an author";
    let digest = BlobId::digest(bytes);

    let upload = f.upload(bytes).await;
    let wrong = json!({"key": "hill", "upload": upload, "digest": BlobId::digest(b"other")});
    let error = f.try_change("game.build.push", wrong).await.unwrap_err();
    assert_eq!(error.details["path"], "/digest");
    let hostile = f.upload(b"something else").await;
    f.try_change(
        "game.build.push",
        json!({"key": "hill", "upload": hostile, "digest": BlobId::digest(b"something else")}),
    )
    .await
    .unwrap_err();

    f.change(
        "game.build.push",
        json!({"key": "hill", "upload": upload, "digest": digest}),
    )
    .await;
    let game = f.read("game.get", json!({"key": "hill"})).await;
    assert_eq!(game["component"], json!(digest));
    assert_eq!(game["pushed"], true);
    assert_eq!(game["problems"], json!([]));
    assert_eq!(game["releasable"], false);
    assert_eq!(f.test("hill").await["passed"], true);

    // The form keeps the author's build.
    let written = f
        .change("game.scaffold", capture(json!({"numbers": {"target": 5}})))
        .await;
    assert_eq!(written["manifest"]["component"], json!(digest));
}
