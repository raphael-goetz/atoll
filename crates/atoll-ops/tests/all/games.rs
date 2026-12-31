//! Games from templates through the registry, with a lab that only pretends
//! to play. The lab of the host is tested in `crates/atoll`.
#![cfg(test)]

mod launch;
mod map_rights;
mod saved_map;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices,
    assistant::SURFACE,
    games::{
        Check, Finding, GameLab, GuestManifest, Lab, Progress, Runtime, SUITE_VERSION, Template,
        Trial,
    },
    jobs::State,
};
use atoll_store::{BlobId, Storage, Store, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, OperationId, PlanId, TokenId};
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
    version: Mutex<String>,
    finding: Mutex<Finding>,
    /// Runs that go on until they are cancelled.
    endless: Mutex<bool>,
    cancelled: Mutex<Vec<OperationId>>,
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
            version: self.version.lock().unwrap().clone(),
        }
    }

    fn component(&self, template: Template) -> Result<Vec<u8>, ApiError> {
        Ok(format!("component {}", template.name()).into_bytes())
    }

    fn check(&self, _: &GuestManifest, component: Vec<u8>) -> Result<Vec<String>, ApiError> {
        if component == b"component of an author" {
            Ok(vec!["The component imports sounds without a grant.".into()])
        } else if component.starts_with(b"component") {
            Ok(vec![])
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

    fn cancel(&self, id: OperationId) {
        self.runs.lock().unwrap().remove(&id);
        self.cancelled.lock().unwrap().push(id);
    }

    fn poll(&self, id: OperationId) -> Option<Progress> {
        let runs = self.runs.lock().unwrap();
        if *self.endless.lock().unwrap() {
            return runs.get(&id).map(|_| Progress::Running(10));
        }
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
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let runtime = store.blobs().put(b"runtime").unwrap();
        let lab = Arc::new(FakeLab {
            runtime,
            version: Mutex::new("one".into()),
            finding: Mutex::new(won()),
            endless: Mutex::default(),
            cancelled: Mutex::default(),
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
                "network.scale",
                "secrets.manage",
                "jobs.read",
                "jobs.cancel",
                "ops.production",
            ],
        )
        .authenticated(PrincipalKind::Staff, TokenId::generate(), TestHost);
        principal.scope = "local".into();
        let ctx = Context::new(principal)
            .with_service(WriteServices::new(store.clone(), TestHost))
            .with_service(Lab(lab.clone()));
        let mut fixture = Self {
            ops: registry(),
            store,
            ctx,
            lab,
            _dir: dir,
        };
        let network = fixture
            .change(
                "network.create",
                json!({"name": "test", "budget": {"cpu_millis": 8000, "memory_mib": 8192}}),
            )
            .await;
        fixture.ctx.principal.scope = format!("network:{}", network["id"].as_str().unwrap());
        fixture
    }

    fn network(&self) -> Value {
        json!(self.ctx.principal.scope.strip_prefix("network:").unwrap())
    }

    /// A token with the same grants that another account issued.
    fn agent(&self) -> Self {
        let mut principal = Principal::new(
            AccountId::generate().to_string(),
            [
                "content.read",
                "content.write",
                "cms.write",
                "maps.read",
                "maps.write",
                "maps.release",
                "network.read",
                "network.write",
                "jobs.read",
            ],
        )
        .authenticated(PrincipalKind::Agent, TokenId::generate(), TestHost);
        principal.scope = self.ctx.principal.scope.clone();
        Self {
            ops: registry(),
            store: self.store.clone(),
            ctx: Context::new(principal)
                .with_service(WriteServices::new(self.store.clone(), TestHost))
                .with_service(Lab(self.lab.clone())),
            lab: self.lab.clone(),
            _dir: tempfile::tempdir().unwrap(),
        }
    }

    /// Plan as `self`, see it refused, and apply it once `reviewer` confirms.
    async fn confirmed(&self, reviewer: &Self, name: &str, input: Value) -> Value {
        let plan: Plan =
            serde_json::from_value(self.call(name, Mode::Plan, &input).await.unwrap()).unwrap();
        assert_eq!(plan.impact.approvals, ["Human confirmation"], "{name}");
        let apply = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(plan.plan_id),
        };
        for ctx in [
            self.ctx.fresh(),
            self.ctx.fresh().with_approval(&plan, &self.ctx.principal),
        ] {
            let error = self.ops.dispatch(&ctx, name, apply.clone()).await;
            assert_eq!(error.unwrap_err().code, ErrorCode::Forbidden, "{name}");
        }
        let ctx = self
            .ctx
            .fresh()
            .with_approval(&plan, &reviewer.ctx.principal);
        self.ops
            .dispatch(&ctx, name, apply)
            .await
            .unwrap_or_else(|error| panic!("{name}: {error:?}"))
    }

    /// An environment and a node with room for two servers. Returns the node.
    async fn servers(&self, production: bool) -> (Value, TokenId) {
        let network = self.network();
        let credential = TokenId::generate();
        self.change(
            "environment.create",
            json!({"network_id": network, "name": "dev", "production": production}),
        )
        .await;
        let node = self
            .change(
                "node.register",
                json!({
                    "network_id": network, "name": "local", "credential_id": credential,
                    "capacity": {"cpu_millis": 4000, "memory_mib": 4096},
                    "ports": [{"first": 27000, "last": 27009}],
                }),
            )
            .await;
        (node["id"].clone(), credential)
    }

    /// Leave a group without servers: it wants none, and the node lost them.
    async fn stop(&self, (node, credential): (Value, TokenId), group: &Value) {
        let network = self.network();
        self.change(
            "group.scale",
            json!({"network_id": network, "group_id": group, "replicas": 0}),
        )
        .await;
        let mut principal = Principal::new("node", ["node.assignments", "node.report"])
            .authenticated(PrincipalKind::Node, credential, TestHost);
        principal.scope = self.ctx.principal.scope.clone();
        let mut host = self.agent();
        host.ctx.principal = principal;
        let known = host
            .read(
                "node.assignments",
                json!({"network_id": network, "node_id": node}),
            )
            .await;
        for row in known["assignments"].as_array().unwrap() {
            host.change(
                "node.report",
                json!({
                    "network_id": network, "node_id": node, "instance_id": row["id"],
                    "generation": row["generation"], "phase": "failed",
                    "reason": "node_acknowledged",
                }),
            )
            .await;
        }
    }

    /// Apply with the ID of a plan that does not exist.
    async fn unplanned(&self, name: &str, input: Value) -> ApiError {
        let apply = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(PlanId::generate()),
        };
        let result = self.ops.dispatch(&self.ctx.fresh(), name, apply).await;
        result.expect_err(name)
    }

    fn stored(&self, id: BlobId) -> bool {
        self.store.blobs().verify(id).is_ok()
    }

    async fn refused(&self, name: &str, input: Value) -> ApiError {
        self.try_change(name, input).await.expect_err(name)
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
        self.test_draft(key, &Value::Null).await
    }

    /// Test the game as a draft would release it.
    async fn test_draft(&self, key: &str, draft: &Value) -> Value {
        let job = self
            .change("game.test", json!({"key": key, "draft_id": draft}))
            .await;
        self.finish(key, &job).await
    }

    /// Run a job of `game.test` to its end and return its report.
    async fn finish(&self, key: &str, job: &Value) -> Value {
        for _ in 0..600 {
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

fn registry() -> Registry {
    let mut registry = Registry::standard().unwrap();
    atoll_ops::control::register(&mut registry).unwrap();
    registry
}

fn capture(values: Value) -> Value {
    json!({"template": "capture", "key": "hill", "name": "Hill", "values": values})
}

#[tokio::test]
async fn a_translation_grant_does_not_expose_the_asset_library_or_games() {
    use atoll_kraken::distribution::{ConsumerKind, EntryRule, Grant};

    let f = Fixture::new().await;
    let upload = f.upload(br#"{"parent":"minecraft:block/stone"}"#).await;
    let path = "demo:models/stone.json";
    let asset = f
        .change(
            "asset.register",
            json!({
                "upload":upload,"path":path,"used_as":"model"
            }),
        )
        .await;
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let reader =
        f.ctx
            .fresh()
            .with_service(
                Grant::new("translator", ConsumerKind::Studio, "dev").allow(EntryRule {
                    schema: atoll_kraken::builtin::MESSAGE.into(),
                    fields: ["/locales/de".into()].into(),
                    ..EntryRule::default()
                }),
            );
    let mut exposed = Vec::new();
    for (name, input) in [
        ("asset.list", json!({})),
        ("asset.get", json!({"path":path})),
        ("asset.get", json!({"hash":asset["hash"]})),
        ("game.list", json!({})),
        ("game.get", json!({"key":"hill"})),
        ("game.report", json!({"key":"hill"})),
        // The dry run includes the component, scenario and draft candidate.
        ("game.test", json!({"key":"hill"})),
        ("game.publish", json!({"key":"hill"})),
    ] {
        f.read(name, input.clone()).await;
        let call = Call {
            input,
            ..Call::default()
        };
        match f.ops.dispatch(&reader.fresh(), name, call).await {
            Ok(_) => exposed.push(name),
            Err(error) => assert_eq!(error.code, ErrorCode::Forbidden, "{name}"),
        }
    }
    assert!(exposed.is_empty(), "{exposed:?}");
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
async fn a_bundled_game_plans_every_file_and_preserves_a_changed_item() {
    let f = Fixture::new().await;
    f.servers(false).await;
    let input = json!({"template":"ghost-house","key":"hall","name":"Hall"});
    let plan = f.call("game.scaffold", Mode::DryRun, &input).await.unwrap();
    let files = plan["changes"]["assets"].as_object().unwrap();
    assert_eq!(files.len(), 43);
    for path in [
        "models/ghost.json",
        "models/eyes.json",
        "textures/item/shroud.png",
        "sounds/hunt.ogg",
        "textures/font/face.png",
    ] {
        assert_eq!(files[&format!("ghost_house:{path}")]["add"], true);
    }
    assert_eq!(f.read("asset.list", json!({})).await["total"], 0);
    let written = f.change("game.scaffold", input.clone()).await;
    let draft = &written["draft_id"];
    let font = id_of(&written, "ghost_house:face");
    let hud = id_of(&written, "ghost_house:caught");
    let title = f.entry(draft, &hud).await;
    assert_eq!(title["payload"]["layers"][0]["glyph"]["font"], font);
    assert_eq!(title["payload"]["width"], 101);
    let mask = id_of(&written, "ghost_house:ghost");
    f.patch(draft, &mask, "/display_name/0/text", json!("The visitor"))
        .await;
    let version = f.version(draft).await;
    let repeat = f.change("game.scaffold", input).await;
    assert_eq!(repeat["entries"], json!([]));
    assert_eq!(version, f.version(draft).await);
    assert_eq!(
        f.entry(draft, &mask).await["payload"]["display_name"][0]["text"],
        "The visitor"
    );
    assert_eq!(f.read("asset.list", json!({})).await["total"], 43);
    let game = json!({"key":"hall"});
    assert_eq!(f.test("hall").await["passed"], true);
    let plan = f.call("game.deploy", Mode::DryRun, &game).await.unwrap();
    assert!(plan["changes"]["content_release"].is_null());
    let release = f.change("game.publish", game.clone()).await["release_id"].clone();
    let selection = json!({"release": release});
    f.change("pack.build", selection.clone()).await;
    f.change("pack.publish", selection).await;
    let plan = f.call("game.deploy", Mode::DryRun, &game).await.unwrap();
    assert_eq!(plan["changes"]["content_release"], release);
    f.change("game.deploy", game).await;

    // Another template can use the published head by ID in a fixed slot.
    let values = json!({"kits":{"red":[{"item":mask, "slot":39}]}});
    f.change("game.scaffold", capture(values)).await;
    let hill = json!({"key":"hill"});
    let current = f.read("game.get", hill.clone()).await;
    assert_eq!(current["values"]["kits"]["red"][0]["item"], mask);
    assert_eq!(current["values"]["kits"]["red"][0]["slot"], 39);
    assert_eq!(f.test("hill").await["passed"], true);
    let plan = f.call("game.deploy", Mode::DryRun, &hill).await.unwrap();
    assert_eq!(plan["changes"]["content_release"], release);
    f.change("game.deploy", hill).await;
}

#[tokio::test]
async fn scaffolding_keeps_the_texture_an_author_chose_for_a_bundled_path() {
    let f = Fixture::new().await;
    let input = json!({"template":"ghost-house","key":"hall","name":"Hall"});
    f.change("game.scaffold", input.clone()).await;
    let path = "ghost_house:textures/item/sprint.png";
    let replacement =
        include_bytes!("../../../atoll-game-sdk/examples/ghost-house/look/textures/item/leap.png");
    let upload = f.upload(replacement).await;
    let entry = f
        .change(
            "asset.register",
            json!({"upload":upload,"path":path,"used_as":"item_texture","replace":true}),
        )
        .await;
    let plan = f.call("game.scaffold", Mode::DryRun, &input).await.unwrap();
    let file = &plan["changes"]["assets"][path];
    assert_eq!(file["add"], false);
    assert_eq!(file["keep"], entry["hash"]);
    assert_ne!(file["keep"], file["hash"]);
    f.change("game.scaffold", input).await;
    let listed = f.read("asset.list", json!({"query":path})).await;
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["items"][0]["hash"], entry["hash"]);
}

#[tokio::test]
async fn every_template_makes_a_definition_without_problems() {
    let f = Fixture::new().await;
    for template in Template::ALL.map(Template::name) {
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
        assert_eq!(game["values"]["dynamic_light"], template == "ghost-house");
        assert_eq!(game["releasable"], false);
        assert_eq!(game["blocked_by"], "This game has not been tested");

        let report = f.test(template).await;
        assert_eq!(report["passed"], true, "{report}");
        assert_eq!(report["report"]["candidate"]["suite"], SUITE_VERSION);
    }
    // The bots play what the manifest shows.
    let trials = f.lab.trials.lock().unwrap();
    assert_eq!(trials.len(), Template::ALL.len());
    assert_eq!(trials[0].manifest.settings["target"], "3");
    assert_eq!(trials[0].manifest.settings["zone"], "9 64 -2 14 71 4");
    assert_eq!(
        trials[0].manifest.settings["kit.red"],
        "e1=minecraft:iron_sword*1@0, e2=minecraft:bread*4@8"
    );
    assert_eq!(trials[2].manifest.settings["fall_y"], "61");
    let house = &trials[3];
    assert!(house.dynamic_light);
    assert!(trials[..3].iter().all(|trial| !trial.dynamic_light));
    let settings = &house.manifest.settings;
    let fields = Template::GhostHouse.info().numbers;
    assert_eq!(fields.len(), 12);
    for (name, min, max, default) in [
        ("ghosts", 0, 3, 0),
        ("keys", 0, 4, 0),
        ("quota", 50, 100, 75),
        ("hide_seconds", 10, 60, 20),
        ("night_minutes", 3, 20, 8),
        ("lights_seconds", 60, 300, 120),
        ("turn_seconds", 1, 10, 3),
        ("ghost_damage", 2, 20, 7),
        ("ghost_health", 4, 40, 16),
        ("darkness", 0, 1, 1),
        ("house", 0, 2, 1),
        ("rest_percent", 50, 200, 100),
    ] {
        let field = fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!((field.min, field.max, field.default), (min, max, default));
        assert_eq!(settings[name], default.to_string());
    }
    assert_eq!(house.scenario.players, 1);
    assert_eq!(settings["kit.ghost"], "e1=minecraft:iron_hoe*1@0");
    assert_eq!(settings["kit.haunted"], "e1=minecraft:iron_sword*1@1");
    assert!(settings.len() <= 64 && settings.values().all(|v| v.len() <= 1024));
    for (name, minimum) in [
        ("ghost", 10),
        ("haunted", 16),
        ("lock", 32),
        ("lamp", 1),
        ("door", 1),
        ("candle", 1),
        ("sound_outside", 1),
        ("sound_upstairs", 1),
        ("sound_cellar", 1),
    ] {
        assert!(
            settings[name].split(';').count() >= minimum,
            "missing {name}"
        );
    }
    assert_eq!(
        json!(house.scenario.expect),
        json!({"end":"opponents","winner":"haunted","opponent":"ghost"})
    );
    assert!(house.scenario.check(settings).is_ok());
}

#[tokio::test]
async fn ghost_house_settings_drive_the_map_kits_and_bot_route() {
    let f = Fixture::new().await;
    let input = |values: Value| json!({"template":"ghost-house", "key":"manor", "name":"Manor", "seed":17, "values":values});
    let error = f
        .call(
            "game.scaffold",
            Mode::DryRun,
            &input(json!({
                "players":1, "numbers":{"house":0,"keys":5,"quota":49,"ghost_health":3}
            })),
        )
        .await
        .unwrap_err();
    let paths = error.details["field_paths"].as_array().unwrap();
    for path in [
        "/values/players",
        "/values/numbers/quota",
        "/values/numbers/keys",
        "/values/numbers/ghost_health",
    ] {
        assert!(paths.contains(&json!(path)), "{error:?}");
    }
    let written = f
        .change(
            "game.scaffold",
            input(json!({
                "players":1,"dynamic_light":false,"numbers":{"keys":3,"quota":50,"night_minutes":3,"darkness":0}
            })),
        )
        .await;
    let manifest = &written["manifest"];
    let settings = &manifest["guest"]["settings"];
    assert_eq!(settings["keys"], "3");
    assert_eq!(manifest["scenario"]["players"], 1);
    assert_eq!(
        f.read("game.get", json!({"key":"manor"})).await["values"]["dynamic_light"],
        false
    );
    assert_eq!(settings["darkness"], "0");
    assert_eq!(settings["night_minutes"], "3");
    let steps = manifest["scenario"]["steps"].as_array().unwrap();
    // Retries at the same vault do not count as another turn.
    let vaults = steps
        .iter()
        .filter(|s| s["act"]["do"] == "use_block")
        .map(|s| s["act"]["at"].to_string())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(vaults.len(), 2);
    let locks = settings["lock"].as_str().unwrap();
    assert!(
        locks
            .split(';')
            .all(|lock| matches!(lock.split_whitespace().nth(3), Some("N" | "E" | "S" | "W")))
    );
    assert!(locks.split(';').any(|lock| lock == "-4 65 16 N"));
    let map = f.read("game.get", json!({"key":"manor"})).await;
    assert_eq!(map["problems"], json!([]));
    assert_eq!(map["values"]["numbers"]["quota"], 50);
}

#[tokio::test]
async fn turning_off_the_house_in_a_draft_requires_a_two_player_minimum() {
    let f = Fixture::new().await;
    let written = f
        .change(
            "game.scaffold",
            json!({"template":"ghost-house","key":"manor","name":"Manor","values":{"players":4}}),
        )
        .await;
    let draft = &written["draft_id"];
    let id = id_of(&written, "games:manor/game");
    let entry = f.entry(draft, &id).await;
    assert_eq!(entry["payload"]["players"], json!({"min":1,"max":4}));

    f.patch(draft, &id, "/settings/house", json!(0)).await;
    let game = f.read("game.get", json!({"key":"manor"})).await;
    assert_eq!(game["problems"][0]["entry"], "games:manor/game");
    assert_eq!(game["problems"][0]["path"], "/settings/house");
    assert!(game["candidate"].is_null());
    let report = f.test("manor").await;
    assert_eq!(report["report"]["problems"], game["problems"]);
    assert!(f.lab.trials.lock().unwrap().is_empty());

    f.patch(draft, &id, "/players/min", json!(2)).await;
    let repaired = f.read("game.get", json!({"key":"manor"})).await;
    assert_eq!(repaired["problems"], json!([]));
    assert!(repaired["candidate"].is_object());
}

#[tokio::test]
async fn deployment_pins_the_light_of_the_tested_game_definition() {
    let f = Fixture::new().await;
    let node = f.servers(false).await;
    let hill = json!({"key": "hill"});
    let written = f
        .change("game.scaffold", capture(json!({"dynamic_light": true})))
        .await;
    let draft = &written["draft_id"];
    let id = id_of(&written, "games:hill/game");
    let entry = f.entry(draft, &id).await;
    assert_eq!(entry["payload"]["settings"]["dynamic_light"], true);
    assert_eq!(
        entry["payload"]["settings_schema"]["dynamic_light"],
        json!({"kind": "boolean", "default": false})
    );
    let game = f.read("game.get", hill.clone()).await;
    assert_eq!(game["values"]["dynamic_light"], true);
    f.test("hill").await;
    let plan = f.call("game.deploy", Mode::DryRun, &hill).await.unwrap();
    assert_eq!(plan["changes"]["dynamic_light"], true);
    assert!(plan["warnings"].to_string().contains("24 by 24 chunks"));
    assert!(
        plan["warnings"]
            .to_string()
            .contains("without stored terrain")
    );
    f.change("game.deploy", hill.clone()).await;
    let game = f.read("game.get", hill.clone()).await;
    f.stop(node, &game["group_id"]).await;

    // A Kraken edit supersedes the scaffold form and needs fresh evidence.
    f.patch(draft, &id, "/settings/dynamic_light", json!(false))
        .await;
    let edited = f.read("game.get", hill.clone()).await;
    assert_eq!(edited["values"]["dynamic_light"], false);
    let error = f.refused("game.deploy", hill.clone()).await;
    assert_eq!(error.code, ErrorCode::Conflict);
    f.test("hill").await;
    f.change("game.deploy", hill).await;
    let templates = f
        .read("template.list", json!({"network_id": f.network()}))
        .await;
    let revisions = &templates[0]["revisions"];
    assert_eq!(
        revisions["1"]["required_capabilities"],
        json!(["dynamic_light"])
    );
    assert_eq!(revisions["2"]["required_capabilities"], json!([]));
    // Both revisions run on Dev. Its lighting is available to map selection
    // even when a game no longer requires that capability on Arena.
    for revision in [1, 2] {
        let binding = f
            .read(
                "map.template.get",
                json!({
                    "network_id": f.network(),
                    "template_id": templates[0]["id"],
                    "revision": revision,
                }),
            )
            .await;
        assert_eq!(binding["roster"]["capabilities"], json!(["dynamic_light"]));
    }
}

#[tokio::test]
async fn equal_input_gives_equal_manifests_and_changes_nothing_twice() {
    let (first, second) = (Fixture::new().await, Fixture::new().await);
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

/// Values that change the world, and an upgrade of Atoll, give another
/// revision of the same map.
#[tokio::test]
async fn a_game_keeps_its_map_when_its_world_changes() {
    let f = Fixture::new().await;
    let maps = async || {
        let maps = f.read("map.list", json!({})).await;
        maps.as_array().unwrap().clone()
    };
    let smaller = |seats| capture(json!({"teams": {"red": seats, "blue": seats}}));
    f.change("game.scaffold", capture(json!({}))).await;
    let first = maps().await;
    assert_eq!(first.len(), 1);
    let id = first[0]["id"].clone();
    let written = f.change("game.scaffold", smaller(2)).await;
    let second = maps().await;
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(second[0]["id"], id);
    assert_ne!(second[0]["branches"]["main"], first[0]["branches"]["main"]);
    let map = f
        .entry(&written["draft_id"], &id_of(&written, "games:hill/map"))
        .await;
    assert_eq!(map["payload"]["world"], id);
    let release = json!({"map": id, "release": map["payload"]["release"]});
    let release = f.read("map.release.get", release).await;
    assert_eq!(
        release["candidate"]["revision"],
        second[0]["branches"]["main"]
    );

    // A map that somebody has put away is left alone.
    f.change("map.archive", json!({"map": id, "archived": true}))
        .await;
    f.change("game.scaffold", smaller(3)).await;
    let third = maps().await;
    assert!(third.iter().any(|map| map["id"] != id), "{third:?}");
}

#[tokio::test]
async fn every_wrong_value_is_reported_at_its_field() {
    let f = Fixture::new().await;
    let error = f
        .call(
            "game.scaffold",
            Mode::DryRun,
            &capture(json!({
                "numbers": {"target": 0, "speed": 1},
                "teams": {"red": 9},
                "kits": {"red": [{"item": "sword", "slot": 41}]},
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
async fn editing_a_kit_item_keeps_its_id_and_requires_that_release_at_deploy() {
    let f = Fixture::new().await;
    let written = f.change("game.scaffold", capture(json!({}))).await;
    let draft = &written["draft_id"];
    let item = id_of(&written, "games:hill/item/iron_sword");
    f.patch(
        draft,
        &item,
        "/display_name/0/text",
        json!("The last blade"),
    )
    .await;
    assert_eq!(f.test("hill").await["passed"], true);
    let id = item.as_str().unwrap();
    {
        let trials = f.lab.trials.lock().unwrap();
        let spec = &trials.last().unwrap().manifest.settings["kit.red"];
        assert!(spec.contains(&format!("={id}@0")), "{spec}");
        assert!(spec.contains("minecraft:bread*4@8"));
        let registry = trials
            .last()
            .unwrap()
            .items
            .as_ref()
            .unwrap()
            .registry()
            .unwrap();
        assert_eq!(registry.iter().count(), 1);
        assert!(registry.get(id.parse().unwrap()).is_some());
    }
    let error = f
        .call("game.deploy", Mode::Plan, &json!({"key":"hill"}))
        .await
        .unwrap_err();
    assert!(error.message.contains(id), "{error}");
    assert!(error.message.contains("dev release"));

    let game = json!({"key":"hill"});
    let release = f.change("game.publish", game.clone()).await["release_id"].clone();
    let pack = json!({"release":release});
    // A staged pack is private. Neither an unbuilt nor a private pack can
    // supply the server's registry when a kit explicitly requires the ID.
    let unbuilt = f.call("game.deploy", Mode::Plan, &game).await.unwrap_err();
    assert!(unbuilt.message.contains("Java pack"), "{unbuilt}");
    f.change("pack.build", pack.clone()).await;
    let private = f.call("game.deploy", Mode::Plan, &game).await.unwrap_err();
    assert!(private.message.contains("Java pack"), "{private}");
    let private = f.call("game.launch", Mode::Plan, &game).await.unwrap_err();
    assert!(private.message.contains("Java pack"), "{private}");
    f.change("pack.publish", pack).await;
    let plan = f.call("game.deploy", Mode::DryRun, &game).await.unwrap();
    assert_eq!(plan["changes"]["content_release"], release);
}

#[tokio::test]
async fn a_broken_spawn_reference_is_found_at_its_field_and_a_repair_passes() {
    let f = Fixture::new().await;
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
    let f = Fixture::new().await;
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
    let f = Fixture::new().await;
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
    let f = Fixture::new().await;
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
async fn retrying_a_push_returns_its_receipt_after_consumption() {
    let f = Fixture::new().await;
    f.change("game.scaffold", capture(json!({}))).await;
    let bytes = b"component retry";
    let name = "game.build.push";
    let input = json!({
        "key":"hill", "upload":f.upload(bytes).await, "digest":BlobId::digest(bytes)
    });
    let plan: Plan =
        serde_json::from_value(f.call(name, Mode::Plan, &input).await.unwrap()).unwrap();
    let mut call = Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    };
    let ctx = f.ctx.fresh();
    let first = f.ops.dispatch(&ctx, name, call.clone()).await.unwrap();
    assert_eq!(
        f.ops.dispatch(&ctx, name, call.clone()).await.unwrap(),
        first
    );
    call.input["digest"] = json!(BlobId::digest(b"other"));
    let error = f.ops.dispatch(&ctx, name, call).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
}

#[tokio::test]
async fn a_pushed_component_is_checked_pinned_and_needs_a_new_test() {
    let f = Fixture::new().await;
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

#[tokio::test]
async fn a_report_belongs_to_the_version_of_atoll_that_wrote_it() {
    let f = Fixture::new().await;
    f.change("game.scaffold", capture(json!({}))).await;
    let report = f.test("hill").await;
    assert_eq!(report["report"]["candidate"]["runtime_version"], "one");
    *f.lab.version.lock().unwrap() = "two".into();
    let game = f.read("game.get", json!({"key": "hill"})).await;
    assert_eq!(game["releasable"], false);
    assert_eq!(
        game["blocked_by"],
        "Another version of Atoll ran the last test of this game"
    );
    f.refused("game.publish", json!({"key": "hill"})).await;
    f.test("hill").await;
    f.change("game.publish", json!({"key": "hill"})).await;
}

#[tokio::test]
async fn a_token_needs_a_person_to_scaffold_push_deploy_and_roll_back() {
    let f = Fixture::new().await;
    let node = f.servers(false).await;
    // Staff installs the schemas with the first game of a network.
    f.change("game.scaffold", ring()).await;
    let agent = f.agent();
    let plan = agent
        .call("game.scaffold", Mode::DryRun, &capture(json!({})))
        .await
        .unwrap();
    assert!(
        plan["changes"]["map_release"]["world"].is_string(),
        "{plan}"
    );
    let written = agent
        .confirmed(&f, "game.scaffold", capture(json!({})))
        .await;

    // The approval of the map is the one of the person, not of the token.
    let map = f
        .entry(&written["draft_id"], &id_of(&written, "games:hill/map"))
        .await;
    let release = f
        .read(
            "map.release.get",
            json!({"map": map["payload"]["world"], "release": map["payload"]["release"]}),
        )
        .await;
    assert_eq!(
        release["approvals"][0]["reviewer"],
        json!(f.ctx.principal.id)
    );

    // The rules now belong to the token, not to the person who issued it.
    let mut issuer = f.agent();
    issuer.ctx.principal = Principal::new(
        &agent.ctx.principal.id,
        [
            "content.read",
            "content.publish",
            "cms.write",
            "network.read",
        ],
    )
    .authenticated(PrincipalKind::Staff, TokenId::generate(), TestHost);
    issuer.ctx.principal.scope = f.ctx.principal.scope.clone();
    let hill = json!({"key": "hill"});
    for (who, own) in [(&agent, true), (&issuer, false), (&f, false)] {
        assert_eq!(who.read("game.get", hill.clone()).await["draft_own"], own);
    }
    agent.test("hill").await;
    for who in [&issuer, &f] {
        let refused = who.refused("game.publish", hill.clone()).await;
        assert_eq!(refused.code, ErrorCode::Forbidden, "{refused}");
    }
    let first = agent
        .confirmed(&f, "game.deploy", json!({"key": "hill"}))
        .await;
    assert_eq!(first["revision"], 1);
    let bytes = b"component of an agent";
    let upload = agent.upload(bytes).await;
    agent
        .confirmed(
            &f,
            "game.build.push",
            json!({"key": "hill", "upload": upload, "digest": BlobId::digest(bytes)}),
        )
        .await;
    // Nothing returns to a build before the first one, for anybody.
    let hill = json!({"key": "hill"});
    let error = agent.refused("game.rollback", hill.clone()).await;
    assert!(error.message.contains("no earlier build"), "{error}");

    // Without a running server the next build serves at once.
    let game = f.read("game.get", hill.clone()).await;
    f.stop(node, &game["group_id"]).await;
    agent.test("hill").await;
    let second = agent.confirmed(&f, "game.deploy", hill.clone()).await;
    assert_eq!(second["revision"], 2);
    assert_eq!(second["component"], json!(BlobId::digest(bytes)));
    let back = agent.confirmed(&f, "game.rollback", hill).await;
    assert_eq!(back["revision"], 1);
    assert_eq!(back["component"], first["component"]);
}

impl Fixture {
    /// Plan as Tern does for this member of staff. Tern cannot apply the plan,
    /// the person can.
    async fn through_tern(&self, name: &str, input: Value) -> Value {
        let tern = || self.ctx.fresh().with_agent_surface(SURFACE);
        let call = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let planned = self.ops.dispatch(&tern(), name, call).await;
        let planned = planned.unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let token = planned["approval_token"].as_str().unwrap();
        let apply = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(serde_json::from_value(planned["plan_id"].clone()).unwrap()),
        };
        let ctx = tern().with_approval_token(token);
        let refused = self.ops.dispatch(&ctx, name, apply.clone()).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden, "{name}");
        let ctx = self.ctx.fresh().with_approval_token(token);
        let applied = self.ops.dispatch(&ctx, name, apply).await;
        applied.unwrap_or_else(|error| panic!("{name}: {error:?}"))
    }
}

#[tokio::test]
async fn a_person_applies_what_tern_planned() {
    let f = Fixture::new().await;
    let node = f.servers(false).await;
    let hill = json!({"key": "hill"});
    f.through_tern("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.through_tern("game.deploy", hill.clone()).await;
    let game = f.read("game.get", hill.clone()).await;
    f.stop(node, &game["group_id"]).await;
    let bytes = b"component of an author";
    let upload = f.upload(bytes).await;
    let input = json!({"key": "hill", "upload": upload, "digest": BlobId::digest(bytes)});
    f.through_tern("game.build.push", input).await;
    f.test("hill").await;
    f.through_tern("game.deploy", hill.clone()).await;
    let back = f.through_tern("game.rollback", hill).await;
    assert_eq!(back["revision"], 1);

    let templates = f
        .read("template.list", json!({"network_id": f.network()}))
        .await;
    let input = json!({"network_id": f.network(), "template_id": templates[0]["id"],
        "manifest": templates[0]["revisions"]["1"]});
    f.through_tern("template.publish", input).await;
}

/// The manifest of the game's first server, and its map selectors.
async fn deployed(f: &Fixture) -> Value {
    f.servers(false).await;
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.deploy", json!({"key": "hill"})).await;
    let templates = f
        .read("template.list", json!({"network_id": f.network()}))
        .await;
    f.read(
        "map.template.get",
        json!({"network_id": f.network(), "template_id": templates[0]["id"], "revision": 1}),
    )
    .await
}

#[tokio::test]
async fn a_token_needs_a_person_to_put_a_component_into_a_template() {
    let f = Fixture::new().await;
    let known = deployed(&f).await;
    let agent = f.agent();
    let template = |manifest: Value| json!({"network_id": f.network(), "template_id": known["template"]["template_id"], "manifest": manifest});
    let mut manifest = known["template"]["manifest"].clone();
    let raw = template(manifest.clone());
    let mapped = json!({"template": raw, "sources": known["sources"], "roster": known["roster"]});
    agent.confirmed(&f, "template.publish", raw.clone()).await;
    agent
        .confirmed(&f, "map.template.publish", mapped.clone())
        .await;
    // Staff decides by applying its own plan.
    f.change("template.publish", raw).await;
    f.change("map.template.publish", mapped).await;

    // A template that starts no component stays a matter of the grant.
    for field in ["game", "game_manifest"] {
        manifest[field] = Value::Null;
    }
    agent.change("template.publish", template(manifest)).await;
}

fn ring() -> Value {
    json!({"template": "ring", "key": "arena", "name": "Arena"})
}

impl Fixture {
    async fn version(&self, draft: &Value) -> Value {
        self.read("kraken.draft.get", json!({"draft_id": draft}))
            .await["edit_version"]
            .clone()
    }

    /// Change one field of an entry in a draft.
    async fn patch(&self, draft: &Value, id: &Value, path: &str, value: Value) {
        self.change(
            "kraken.draft.patch",
            json!({
                "draft_id": draft, "expected": self.version(draft).await, "id": id,
                "edits": [{"path": path, "value": value}],
            }),
        )
        .await;
    }

    async fn submit(&self, draft: &Value) -> Value {
        let input = json!({"draft_id": draft, "expected": self.version(draft).await});
        let submitted = self.change("kraken.review.request", input).await;
        json!({"draft_id": draft, "candidate": submitted["candidate"]})
    }
}

#[tokio::test]
async fn a_release_asks_for_every_changed_game_and_for_no_other() {
    let f = Fixture::new().await;
    let arena = f.change("game.scaffold", ring()).await;
    f.test("arena").await;
    let first = f.change("game.publish", json!({"key": "arena"})).await;
    let hill = f.change("game.scaffold", capture(json!({}))).await;

    // Atoll was updated. The arena is carried along as it is, without a test.
    *f.lab.version.lock().unwrap() = "two".into();
    f.test("hill").await;

    // A change to the arena in the hill's draft is a change to the arena.
    let id = id_of(&arena, "games:arena/kit/red");
    f.patch(&hill["draft_id"], &id, "/inventory_slots", json!(20))
        .await;
    let refused = f.refused("game.publish", json!({"key": "hill"})).await;
    assert!(refused.message.starts_with("arena: "), "{refused}");
    let report = f.test_draft("arena", &hill["draft_id"]).await;
    assert_eq!(report["passed"], true, "{report}");
    f.change("game.publish", json!({"key": "hill"})).await;
    let arena = f.read("game.get", json!({"key": "arena"})).await;
    assert_ne!(arena["release_id"], first["release_id"]);

    // A change to the hill alone does not ask for the arena again.
    *f.lab.version.lock().unwrap() = "three".into();
    f.change("game.scaffold", capture(json!({"numbers": {"target": 5}})))
        .await;
    f.test("hill").await;
    f.change("game.publish", json!({"key": "hill"})).await;
}

#[tokio::test]
async fn a_test_of_a_draft_reports_that_its_pack_does_not_compile() {
    let f = Fixture::new().await;
    let hill = f.change("game.scaffold", capture(json!({}))).await;
    let draft = &hill["draft_id"];
    let model = json!({"path": "demo:models/gone.json", "hash": "0".repeat(64)});
    f.change(
        "kraken.draft.add",
        json!({
            "draft_id": draft, "expected": f.version(draft).await, "key": "demo:token",
            "schema": atoll_kraken::builtin::ITEM, "version": 1, "payload": {
                "material": "minecraft:paper", "display_name": [{"text": "Token"}],
                "model": model,
            },
        }),
    )
    .await;
    // The job is accepted without the compiler. The last level names the file.
    let report = f.test_draft("hill", draft).await;
    assert_eq!(report["passed"], false, "{report}");
    let levels = report["report"]["levels"].as_array().unwrap();
    assert_eq!(levels[3]["passed"], true, "{report}");
    let release = levels[4]["detail"].as_str().unwrap();
    assert!(release.contains("demo:models/gone.json"), "{report}");
}

#[tokio::test]
async fn a_test_counts_only_for_the_version_of_the_draft_that_was_played() {
    let f = Fixture::new().await;
    let hill = f.change("game.scaffold", capture(json!({}))).await;
    let draft = &hill["draft_id"];
    *f.lab.endless.lock().unwrap() = true;
    let job = f.change("game.test", json!({"key": "hill"})).await;
    while f.lab.runs.lock().unwrap().is_empty() {
        f.ops.run_job_step(&f.store, |_| Ok(f.ctx.fresh())).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // The game does not use this item, but the same release would hold it.
    f.change(
        "kraken.draft.add",
        json!({
            "draft_id": draft, "expected": f.version(draft).await, "key": "demo:token",
            "schema": atoll_kraken::builtin::ITEM, "version": 1, "payload": {
                "material": "minecraft:paper", "display_name": [{"text": "Token"}],
            },
        }),
    )
    .await;
    *f.lab.endless.lock().unwrap() = false;
    let report = f.finish("hill", &job).await;
    let levels = report["report"]["levels"].as_array().unwrap();
    assert_eq!(levels[3]["passed"], true, "{report}");
    assert_eq!(levels[4]["passed"], false, "{report}");
    let detail = levels[4]["detail"].as_str().unwrap();
    assert!(detail.contains("changed after the test began"), "{report}");
    assert_eq!(f.test("hill").await["passed"], true);
}

#[tokio::test]
async fn an_older_release_and_another_draft_need_their_own_evidence() {
    let f = Fixture::new().await;
    let written = f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let first = f.change("game.publish", json!({"key": "hill"})).await;
    f.change("game.scaffold", capture(json!({"numbers": {"target": 5}})))
        .await;
    f.test("hill").await;
    f.change("game.publish", json!({"key": "hill"})).await;

    // Published once is not tested for ever.
    *f.lab.version.lock().unwrap() = "two".into();
    let restored = f
        .change(
            "kraken.release.restore",
            json!({"release_id": first["release_id"]}),
        )
        .await;
    let draft = &restored["draft_id"];
    let publish = json!({"draft_id": draft, "candidate": restored["candidate"]});
    let refused = f.refused("kraken.release.publish", publish.clone()).await;
    assert!(refused.message.starts_with("hill: "), "{refused}");
    assert_eq!(f.test_draft("hill", draft).await["passed"], true);
    f.change("kraken.release.publish", publish).await;

    // A kit of the game changes in a draft that is not the game's.
    let other = f
        .change(
            "kraken.draft.create",
            json!({"environment": "dev", "name": "Kits"}),
        )
        .await;
    let kit = id_of(&written, "games:hill/kit/red");
    f.patch(&other["draft_id"], &kit, "/inventory_slots", json!(20))
        .await;
    let publish = f.submit(&other["draft_id"]).await;
    let refused = f.refused("kraken.release.publish", publish.clone()).await;
    assert!(refused.message.starts_with("hill: "), "{refused}");
    f.test_draft("hill", &other["draft_id"]).await;
    f.change("kraken.release.publish", publish).await;
}

#[tokio::test]
async fn a_game_submitted_before_the_upgrade_is_submitted_again_when_it_is_published() {
    let f = Fixture::new().await;
    let hill = f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let draft = serde_json::from_value(hill["draft_id"].clone()).unwrap();
    // Without the check of the host, like an earlier version.
    let network = serde_json::from_value(f.network()).unwrap();
    let cms =
        atoll_kraken::Kraken::new(f.store.clone(), network).with_binding_permissions(["cms.write"]);
    let version = cms.draft(draft).unwrap().edit_version;
    let old = cms.submit_draft(draft, version).unwrap();
    assert!(!old.checked);
    let published = f.change("game.publish", json!({"key": "hill"})).await;
    assert!(published["release_id"].is_string(), "{published}");
    let now = cms.draft(draft).unwrap().candidate.unwrap();
    assert!(cms.candidate(now).unwrap().checked);
}

#[tokio::test]
async fn an_unpublished_build_does_not_block_other_releases() {
    let f = Fixture::new().await;
    f.change("game.scaffold", ring()).await;
    f.test("arena").await;
    f.change("game.publish", json!({"key": "arena"})).await;

    // The new build is not released yet, and Atoll was updated. Neither says
    // anything about the entries that players already have.
    *f.lab.version.lock().unwrap() = "two".into();
    let bytes = b"component with its own suite";
    let upload = f.upload(bytes).await;
    f.change(
        "game.build.push",
        json!({"key": "arena", "upload": upload, "digest": BlobId::digest(bytes)}),
    )
    .await;
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.publish", json!({"key": "hill"})).await;
}

#[tokio::test]
async fn a_plan_stores_nothing_and_an_apply_does() {
    let f = Fixture::new().await;
    let plan = f
        .call("game.scaffold", Mode::Plan, &capture(json!({})))
        .await
        .unwrap();
    let manifest = &plan["impact"]["changes"]["manifest"];
    let stored = |id: &Value| {
        let id: BlobId = id.as_str().unwrap().parse().unwrap();
        f.store.blobs().verify(id).is_ok()
    };
    let missing = || !stored(&manifest["component"]) && !stored(&manifest["world"]);
    assert!(missing());
    // Nor does an apply without its plan.
    let error = f.unplanned("game.scaffold", capture(json!({}))).await;
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(missing());
    f.change("game.scaffold", capture(json!({}))).await;
    assert!(stored(&manifest["component"]) && stored(&manifest["world"]));
}

#[tokio::test]
async fn a_refused_push_leaves_no_component_behind() {
    let f = Fixture::new().await;
    // Staff installs the schemas with the first game of a network.
    f.change("game.scaffold", ring()).await;
    let agent = f.agent();
    agent
        .confirmed(&f, "game.scaffold", capture(json!({})))
        .await;
    let bytes = b"component that nobody confirmed";
    let digest = BlobId::digest(bytes);
    let input = json!({"key": "hill", "upload": agent.upload(bytes).await, "digest": digest});
    let error = agent.unplanned("game.build.push", input.clone()).await;
    assert_eq!(error.code, ErrorCode::Conflict);
    let error = agent.refused("game.build.push", input.clone()).await;
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(!f.stored(digest));
    agent.confirmed(&f, "game.build.push", input).await;
    assert!(f.stored(digest));
}

#[tokio::test]
async fn a_game_goes_on_after_its_draft_was_discarded() {
    let f = Fixture::new().await;
    let discard = async |draft: &Value| {
        let input = json!({"draft_id": draft, "expected": f.version(draft).await});
        f.change("kraken.draft.discard", input).await;
    };
    let hill = json!({"key": "hill"});
    let first = f.change("game.scaffold", capture(json!({}))).await;
    discard(&first["draft_id"]).await;
    let game = f.read("game.get", hill.clone()).await;
    let problem = game["problems"][0]["message"].as_str().unwrap();
    assert!(problem.contains("Scaffold it again"), "{game}");
    assert_eq!(game["releasable"], false);

    let again = f.change("game.scaffold", capture(json!({}))).await;
    assert_ne!(again["draft_id"], first["draft_id"]);
    assert_eq!(
        again["entries"].as_array().unwrap().len(),
        first["entries"].as_array().unwrap().len()
    );
    let game = f.read("game.get", hill.clone()).await;
    assert_eq!(game["problems"], json!([]));
    f.test("hill").await;
    f.change("game.publish", hill.clone()).await;

    // The same build comes back after its draft was discarded.
    let bytes = b"component of an author";
    let digest = BlobId::digest(bytes);
    for _ in 0..2 {
        let upload = f.upload(bytes).await;
        let input = json!({"key": "hill", "upload": upload, "digest": digest});
        let pushed = f.change("game.build.push", input).await;
        assert_eq!(pushed["entries"].as_array().unwrap().len(), 2, "{pushed}");
        let game = f.read("game.get", hill.clone()).await;
        assert_eq!(game["candidate"]["component"], json!(digest));
        discard(&pushed["draft_id"]).await;
    }
}

#[tokio::test]
async fn an_author_suite_is_named_in_the_plan_the_report_and_the_release() {
    let f = Fixture::new().await;
    f.change("game.scaffold", capture(json!({}))).await;
    assert_eq!(f.test("hill").await["report"]["suite"], "template");
    let bytes = b"component of an author";
    let upload = f.upload(bytes).await;
    let input = json!({
        "key": "hill", "upload": upload, "digest": BlobId::digest(bytes),
        "capabilities": ["messages"],
        "scenario": {
            "players": 1,
            "steps": [{"act": {"do": "wait", "ticks": 5}}],
            "expect": {"end": "winner"},
        },
    });
    let plan = f.call("game.build.push", Mode::Plan, &input).await.unwrap();
    assert_eq!(
        plan["impact"]["warnings"][0],
        "The component imports sounds without a grant."
    );
    let changes = &plan["impact"]["changes"];
    assert_eq!(changes["before"]["suite"], "template");
    assert_eq!(changes["after"]["suite"], "author");
    assert_eq!(changes["after"]["capabilities"], json!(["messages"]));
    assert_eq!(changes["after"]["scenario"]["players"], 1);
    f.change("game.build.push", input).await;
    assert_eq!(f.test("hill").await["report"]["suite"], "author");
    let plan = f
        .call("game.publish", Mode::DryRun, &json!({"key": "hill"}))
        .await
        .unwrap();
    assert_eq!(plan["changes"]["suite"], "author");
}

#[tokio::test]
async fn a_cancelled_test_ends_its_run() {
    let f = Fixture::new().await;
    f.change("game.scaffold", capture(json!({}))).await;
    *f.lab.endless.lock().unwrap() = true;
    let job = f.change("game.test", json!({"key": "hill"})).await;
    while f.lab.runs.lock().unwrap().is_empty() {
        f.ops.run_job_step(&f.store, |_| Ok(f.ctx.fresh())).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    f.change("job.cancel", job).await;
    assert!(f.lab.runs.lock().unwrap().is_empty());
    assert_eq!(f.lab.cancelled.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_reload_pins_only_the_reviewed_build_for_this_running_generation() {
    use atoll_control::{DEV_CAPABILITY, DevReport, Manifest, RuntimePhase, RuntimeReport};

    let f = Fixture::new().await;
    let (node, credential) = f.servers(false).await;
    let network = f.network();
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let deployed = f.change("game.deploy", json!({"key": "hill"})).await;
    let mut host = f.agent();
    host.ctx.principal = Principal::new("node", ["node.assignments", "node.report"]).authenticated(
        PrincipalKind::Node,
        credential,
        TestHost,
    );
    host.ctx.principal.scope = f.ctx.principal.scope.clone();
    let poll = json!({"network_id": network, "node_id": node});
    let snapshot = host.read("node.assignments", poll.clone()).await;
    let server = &snapshot["assignments"][0];
    let manifest: Manifest = serde_json::from_value(server["manifest"].clone()).unwrap();
    assert_eq!(manifest.distro, "dev");
    let target = json!({
        "network_id": network, "instance_id": server["id"], "generation": server["generation"],
        "group_id": server["group_id"], "key": "hill",
    });
    let mut limited = f.agent();
    limited.ctx.principal = Principal::new(
        &f.ctx.principal.id,
        ["network.write", "network.read", "maps.read", "content.read"],
    )
    .authenticated(PrincipalKind::Staff, TokenId::generate(), TestHost);
    limited.ctx.principal.scope = f.ctx.principal.scope.clone();
    for mode in [Mode::DryRun, Mode::Plan] {
        for (operation, input) in [
            ("game.deploy", json!({"key": "hill"})),
            ("game.reload", target.clone()),
        ] {
            let error = limited.call(operation, mode, &input).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::Forbidden);
        }
    }
    for phase in ["preparing", "starting", "ready"] {
        host.change(
            "node.report",
            json!({
                "network_id": network, "node_id": node, "instance_id": server["id"],
                "generation": server["generation"], "phase": phase, "reason": "observed",
                "map": (phase == "ready").then_some(manifest.map),
            }),
        )
        .await;
    }

    let bytes = b"component after a push";
    let digest = BlobId::digest(bytes);
    let upload = f.upload(bytes).await;
    f.change(
        "game.build.push",
        json!({"key": "hill", "upload": upload, "digest": digest}),
    )
    .await;
    let mut runtime = RuntimeReport {
        phase: RuntimePhase::Ready,
        capabilities: manifest.required_capabilities,
        map: manifest.map,
        connection_limit: manifest.capacity.players,
        participant_limit: manifest.capacity.players,
        connections: Some(0),
        participants: Some(0),
        dev: Some(DevReport {
            build: Some(deployed["component"].as_str().unwrap().into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    runtime.capabilities.insert(DEV_CAPABILITY.into());
    runtime.metrics.tick_count = 2;
    let mut heartbeat = json!({
        "network_id": network, "node_id": node, "generation": snapshot["generation"],
        "architecture": "test", "labels": [], "logical_cpus": 4,
        "total_memory_bytes": 2048, "available_memory_bytes": 1024, "cpu_millis": 200,
        "cached_digests": [], "instances": [{
            "instance_id": server["id"], "generation": server["generation"],
            "live": true, "ready": true, "cpu_millis": 100, "rss_bytes": 512,
            "attempts": 1, "limits_enforced": false, "runtime": runtime,
        }]
    });
    let runtime = &mut heartbeat["instances"][0]["runtime"];
    runtime["arena"] = json!({"capacity":1, "matches":[{
        "id":4, "map":manifest.map, "revision":1, "state":"running", "players":2, "resets":3
    }]});
    runtime["dev"]["rounds"] = json!([{"match_id":4,"round":7,"build":deployed["component"]}]);
    runtime["connections"] = json!(2);
    runtime["metrics"]["players"] = json!(2);
    host.change("node.heartbeat", heartbeat.clone()).await;
    let mut live = target.clone();
    live["match_id"] = json!(4);
    let reviewed: Plan =
        serde_json::from_value(f.call("game.reload", Mode::Plan, &live).await.unwrap()).unwrap();
    assert_eq!(reviewed.impact.approvals, ["ops.production"]);
    assert_eq!(reviewed.impact.affected_players, Some(2));
    let restart = &reviewed.impact.changes["development"]["action"]["reload"]["restart"];
    assert_eq!(restart["guest"]["round"], 7);
    assert_eq!(restart["resets"], 3);
    let apply = Call {
        mode: Mode::Apply,
        input: live,
        plan_id: Some(reviewed.plan_id),
    };
    assert_eq!(
        f.ops
            .dispatch(&f.ctx.fresh(), "game.reload", apply.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    heartbeat["instances"][0]["runtime"]["dev"]["rounds"][0]["round"] = json!(8);
    host.change("node.heartbeat", heartbeat).await;
    let approved = f.ctx.fresh().with_approval(&reviewed, &f.ctx.principal);
    assert_eq!(
        f.ops
            .dispatch(&approved, "game.reload", apply)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );

    let fetch = json!({"network_id": network, "node_id": node, "instance_id": server["id"],
        "generation": server["generation"], "digest": digest});
    let denied = host
        .call("node.artifact", Mode::DryRun, &fetch)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    let mut ambiguous = target.clone();
    ambiguous["revision"] = json!(1);
    assert_eq!(
        f.refused("game.reload", ambiguous).await.code,
        ErrorCode::InvalidInput
    );
    let mut unknown = target.clone();
    unknown["force"] = json!(true);
    assert_eq!(
        f.refused("game.reload", unknown).await.code,
        ErrorCode::InvalidInput
    );
    let command = f.agent().confirmed(&f, "game.reload", target.clone()).await;
    assert_eq!(command["action"]["reload"]["build"], json!(digest));
    let work = host.read("node.assignments", poll).await;
    assert_eq!(work["assignments"][0]["dev_command"], command);
    assert_eq!(work["assignments"][0]["revision"], deployed["revision"]);
    assert_eq!(
        host.read("node.artifact", fetch.clone()).await,
        STANDARD.encode(bytes)
    );
    let mut stale = fetch;
    stale["generation"] = json!(0);
    assert!(
        host.call("node.artifact", Mode::DryRun, &stale)
            .await
            .is_err()
    );
    assert_eq!(
        f.refused("game.reload", target).await.code,
        ErrorCode::Conflict
    );
}

#[tokio::test]
async fn a_reload_uses_only_the_secrets_that_the_server_got_at_its_start() {
    use atoll_control::{DEV_CAPABILITY, DevReport, Manifest, RuntimePhase, RuntimeReport};

    let f = Fixture::new().await;
    let (node, credential) = f.servers(false).await;
    let network = f.network();
    let mut host = f.agent();
    host.ctx.principal = Principal::new("node", ["node.assignments", "node.report"]).authenticated(
        PrincipalKind::Node,
        credential,
        TestHost,
    );
    host.ctx.principal.scope = f.ctx.principal.scope.clone();
    let poll = json!({"network_id": network, "node_id": node});
    let snapshot = host.read("node.assignments", poll.clone()).await;
    let mut heartbeat = json!({
        "network_id": network, "node_id": node, "generation": snapshot["generation"],
        "service_secrets": true, "architecture": "test", "labels": [], "logical_cpus": 4,
        "total_memory_bytes": 4096, "available_memory_bytes": 2048, "cpu_millis": 0,
        "cached_digests": [], "instances": [],
    });
    host.change("node.heartbeat", heartbeat.clone()).await;
    f.change("game.scaffold", capture(json!({}))).await;
    let push = async |bytes: &'static [u8], secrets: Value| {
        let input = json!({
            "key": "hill", "upload": f.upload(bytes).await, "digest": BlobId::digest(bytes),
            "capabilities": ["secrets"], "secrets": secrets,
        });
        f.change("game.build.push", input).await;
    };
    // The deployment grants one of the two names that its build asks for.
    push(b"component one", json!(["signing", "optional"])).await;
    f.test("hill").await;
    let deploy = json!({"key": "hill", "secrets": ["signing"]});
    let deployed = f.change("game.deploy", deploy).await;

    let snapshot = host.read("node.assignments", poll).await;
    let server = &snapshot["assignments"][0];
    let manifest: Manifest = serde_json::from_value(server["manifest"].clone()).unwrap();
    assert_eq!(manifest.secrets, ["signing"]);
    for phase in ["preparing", "starting", "ready"] {
        host.change(
            "node.report",
            json!({
                "network_id": network, "node_id": node, "instance_id": server["id"],
                "generation": server["generation"], "phase": phase, "reason": "observed",
                "map": (phase == "ready").then_some(manifest.map),
            }),
        )
        .await;
    }
    let mut runtime = RuntimeReport {
        phase: RuntimePhase::Ready,
        capabilities: manifest.required_capabilities,
        map: manifest.map,
        connection_limit: manifest.capacity.players,
        participant_limit: manifest.capacity.players,
        connections: Some(0),
        participants: Some(0),
        dev: Some(DevReport {
            build: Some(deployed["component"].as_str().unwrap().into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    runtime.capabilities.insert(DEV_CAPABILITY.into());
    runtime.metrics.tick_count = 2;
    heartbeat["generation"] = snapshot["generation"].clone();
    heartbeat["instances"] = json!([{
        "instance_id": server["id"], "generation": server["generation"],
        "live": true, "ready": true, "cpu_millis": 100, "rss_bytes": 512,
        "attempts": 1, "limits_enforced": false, "runtime": runtime,
    }]);
    host.change("node.heartbeat", heartbeat).await;
    let target = json!({
        "network_id": network, "instance_id": server["id"], "generation": server["generation"],
        "group_id": server["group_id"], "key": "hill",
    });

    push(b"component two", json!(["signing", "payments"])).await;
    let error = f.refused("game.reload", target.clone()).await;
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("payments"), "{error}");

    // New code that reads a granted value needs the grant of a deployment.
    push(b"component three", json!(["signing", "optional"])).await;
    let error = f
        .agent()
        .call("game.reload", Mode::DryRun, &target)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let plan = f.call("game.reload", Mode::DryRun, &target).await.unwrap();
    assert_eq!(plan["changes"]["secrets"], json!(["signing"]));
    let published = &plan["changes"]["publish_template_revision"];
    assert_eq!(
        published["template"]["manifest"]["secrets"],
        json!(["signing"])
    );

    push(b"component four", json!([])).await;
    let plan = f
        .agent()
        .call("game.reload", Mode::DryRun, &target)
        .await
        .unwrap();
    assert_eq!(plan["changes"]["secrets"], json!([]));
}

#[tokio::test]
async fn a_development_server_keeps_its_results_apart() {
    let f = Fixture::new().await;
    f.servers(false).await;
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    f.change("game.deploy", json!({"key": "hill"})).await;
    let templates = f
        .read("template.list", json!({"network_id": f.network()}))
        .await;
    let pin = &templates[0]["revisions"]["1"]["game_manifest"];
    let manifest = f
        .store
        .blobs()
        .get(pin.as_str().unwrap().parse().unwrap())
        .unwrap();
    let manifest: Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(manifest["game"], "dev.hill");

    // A game that somebody deployed by hand keeps its name for itself.
    let mut by_hand = templates[0]["revisions"]["1"].clone();
    by_hand["map"] = Value::Null;
    by_hand["game_manifest"] = json!(
        f.store
            .blobs()
            .put(br#"{"game":"skirmish","version":"1"}"#)
            .unwrap()
    );
    let template = f
        .change(
            "template.create",
            json!({"network_id": f.network(), "name": "skirmish"}),
        )
        .await;
    f.change(
        "template.publish",
        json!({"network_id": f.network(), "template_id": template["id"], "manifest": by_hand}),
    )
    .await;
    let mut input = capture(json!({}));
    input["key"] = json!("skirmish");
    let error = f.refused("game.scaffold", input).await;
    assert_eq!(error.details["problems"][0]["path"], "/key");
}

#[tokio::test]
async fn a_game_requests_names_but_only_the_deployer_grants_them() {
    let f = Fixture::new().await;
    let node = f.servers(false).await;
    let mut host = f.agent();
    host.ctx.principal = Principal::new("node", ["node.assignments", "node.report"]).authenticated(
        PrincipalKind::Node,
        node.1,
        TestHost,
    );
    host.ctx.principal.scope = f.ctx.principal.scope.clone();
    let reference = json!({"network_id": f.network(), "node_id": node.0});
    let snapshot = host.read("node.assignments", reference).await;
    host.change(
        "node.heartbeat",
        json!({
            "network_id": f.network(), "node_id": node.0, "generation": snapshot["generation"],
            "service_secrets":true, "architecture":"test", "labels":[], "logical_cpus":4,
            "total_memory_bytes":4096, "available_memory_bytes":2048, "cpu_millis":0,
            "cached_digests":[], "instances":[]
        }),
    )
    .await;
    f.change("game.scaffold", capture(json!({}))).await;
    let bytes = b"component with an optional credential";
    let mut push = json!({
        "key":"hill", "upload":f.upload(bytes).await, "digest":BlobId::digest(bytes),
        "secrets":["signing", "optional"]
    });
    let error = f.refused("game.build.push", push.clone()).await;
    assert_eq!(error.code, ErrorCode::InvalidInput);
    push["capabilities"] = json!(["secrets"]);
    let mut invalid = push.clone();
    invalid["secrets"] = json!(["signing", "signing"]);
    let error = f.refused("game.build.push", invalid).await;
    assert_eq!(error.details["path"], "/secrets");
    let plan = f
        .call("game.build.push", Mode::DryRun, &push)
        .await
        .unwrap();
    assert_eq!(plan["changes"]["after"]["secrets"], push["secrets"]);
    f.change("game.build.push", push).await;
    f.test("hill").await;
    let deploy = json!({"key":"hill", "secrets":["signing"]});
    let error = f
        .agent()
        .call("game.deploy", Mode::DryRun, &deploy)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let error = f
        .refused("game.deploy", json!({"key":"hill","secrets":["extra"]}))
        .await;
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let plan = f.call("game.deploy", Mode::DryRun, &deploy).await.unwrap();
    assert_eq!(
        plan["changes"]["requested_secrets"],
        json!(["signing", "optional"])
    );
    assert_eq!(plan["changes"]["secrets"], json!(["signing"]));
    let first = f.change("game.deploy", deploy).await;
    assert_eq!(first["secrets"], json!(["signing"]));
    let templates = f
        .read("template.list", json!({"network_id": f.network()}))
        .await;
    let revision = &templates[0]["revisions"]["1"];
    assert_eq!(revision["secrets"], json!(["signing"]));
    let pin = revision["game_manifest"].as_str().unwrap().parse().unwrap();
    let manifest: GuestManifest =
        serde_json::from_slice(&f.store.blobs().get(pin).unwrap()).unwrap();
    assert_eq!(manifest.secrets, ["signing", "optional"]);

    // Neither a push nor an earlier grant gives a replacement server access.
    let hill = json!({"key":"hill"});
    let game = f.read("game.get", hill.clone()).await;
    f.stop(node, &game["group_id"]).await;
    let second = f.change("game.deploy", hill.clone()).await;
    assert!(second.get("secrets").is_none());
    let denied = f
        .agent()
        .call("game.rollback", Mode::DryRun, &hill)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    let rollback = f.call("game.rollback", Mode::DryRun, &hill).await.unwrap();
    assert_eq!(rollback["changes"]["secrets"], first["secrets"]);
}

#[tokio::test]
async fn a_production_environment_is_not_a_development_server() {
    let f = Fixture::new().await;
    f.servers(true).await;
    f.change("game.scaffold", capture(json!({}))).await;
    f.test("hill").await;
    let error = f.refused("game.deploy", json!({"key": "hill"})).await;
    assert!(
        error
            .message
            .contains("only deploys to development servers"),
        "{error}"
    );

    // Nor does game.publish finish a protected release, and it says what does.
    let dev = json!({"environment": "dev"});
    let settings = f.read("kraken.environment.get", dev).await;
    let alone = json!({"environment": "dev", "expected_version": settings["settings_version"],
        "required_approvals": 0, "exclude_author": false});
    let name = "kraken.environment.configure";
    let plan = f.call(name, Mode::Plan, &alone).await.unwrap();
    let plan: Plan = serde_json::from_value(plan).unwrap();
    let ctx = f.ctx.fresh().with_approval(&plan, &f.ctx.principal);
    let apply = Call {
        mode: Mode::Apply,
        input: alone,
        plan_id: Some(plan.plan_id),
    };
    f.ops.dispatch(&ctx, name, apply).await.unwrap();
    let error = f.refused("game.publish", json!({"key": "hill"})).await;
    assert!(error.message.contains("protected"), "{error}");
    let game = f.read("game.get", json!({"key": "hill"})).await;
    let draft = f
        .read("kraken.draft.get", json!({"draft_id": game["draft_id"]}))
        .await;
    assert_eq!(draft["status"], "editing", "{draft}");
}

#[tokio::test]
async fn the_first_manor_deployment_opens_one_room_and_preserves_operator_edits() {
    let f = Fixture::new().await;
    let node = f.servers(false).await;
    let network = json!({"network_id": f.network()});
    f.change(
        "game.scaffold",
        json!({
            "template":"ghost-house", "key":"manor", "name":"Manor", "values":{"players":8}
        }),
    )
    .await;
    f.test("manor").await;
    let game = json!({"key":"manor"});
    let plan = f.call("game.deploy", Mode::DryRun, &game).await.unwrap();
    let first = &plan["changes"]["add_room"];
    assert_eq!(first["host"], "game-manor.localhost");
    assert_eq!(first["minimum"], 1);
    assert_eq!(first["capacity"], 8);
    assert_eq!(first["matchmaking"]["team_size"], 8);
    assert_eq!(first["countdown_seconds"], 5);
    let before = f.read("queue.settings.get", network.clone()).await;
    assert_eq!(before["policy"]["rooms"], json!([]));
    f.change("game.deploy", game.clone()).await;
    let group = f.read("game.get", game.clone()).await;
    let mut after = f.read("queue.settings.get", network.clone()).await;
    assert_eq!(after["policy"]["rooms"][0]["group"], group["group_id"]);
    assert_eq!(after["policy"]["rooms"][0]["minimum"], 1);
    after["policy"]["rooms"][0]["host"] = json!("manor.example");
    f.change("queue.settings.set", json!({
        "network_id": f.network(), "expected_revision": after["revision"], "policy": after["policy"]
    })).await;
    f.stop(node, &group["group_id"]).await;
    let edited = f.read("queue.settings.get", network.clone()).await;
    let plan = f.call("game.deploy", Mode::DryRun, &game).await.unwrap();
    assert!(plan["warnings"].to_string().contains("stays closed"));
    f.change("game.deploy", game).await;
    assert_eq!(f.read("queue.settings.get", network).await, edited);
    let closed = f
        .read(
            "group.get",
            json!({
                "network_id": f.network(), "group_id":group["group_id"]
            }),
        )
        .await;
    assert_eq!(closed["policy"], json!({"fixed":{"replicas":0}}));
}
