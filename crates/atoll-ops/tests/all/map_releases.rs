//! Exercise the full registry path, including real transaction aborts and replay.
#![cfg(test)]

#[path = "../../../atoll-world/tests/support/managed.rs"]
mod fixture;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices,
};
use atoll_store::{BlobId, Storage, Store, WriteTx};
use atoll_types::{ApiError, ErrorCode, TokenId};
use atoll_world::{MapId, MapStore, ValidationProfile};
use serde_json::{Value, json};

struct TestHost(Arc<AtomicBool>);

impl Authority for TestHost {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

impl AuditSink for TestHost {
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        if event.operation.starts_with("map.channel.") && self.0.load(Ordering::SeqCst) {
            return Err(ApiError::new(ErrorCode::Unavailable, "Audit failed"));
        }
        Ok(())
    }
}

struct Fixture {
    registry: Registry,
    ctx: Context,
    store: Store,
    map: MapId,
    revision: BlobId,
    profile: ValidationProfile,
    fail: Arc<AtomicBool>,
    _root: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_world(fixture::arena).await
    }

    async fn with_world(stage: fn(&Store) -> (atoll_world::Prepared, ValidationProfile)) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let (staged, profile) = stage(&store);
        let map = store
            .write(|tx| Ok(maps.create(tx, "local", "Arena", None, &staged)?.id))
            .unwrap();
        let fail = Arc::new(AtomicBool::new(false));
        let staff = Principal::new(
            "operator",
            [
                "maps.read",
                "maps.write",
                "maps.release",
                "ops.production",
                "network.read",
                "network.write",
            ],
        )
        .authenticated(
            PrincipalKind::Staff,
            TokenId::generate(),
            TestHost(fail.clone()),
        );
        let f = Self {
            registry: Registry::standard().unwrap(),
            ctx: Context::new(staff)
                .with_service(WriteServices::new(store.clone(), TestHost(fail.clone()))),
            map,
            revision: staged.id(),
            profile,
            store,
            fail,
            _root: root,
        };
        f.change(
            "map.release.configure",
            json!({"map":map,"profile":f.profile}),
        )
        .await;
        f
    }

    async fn read(&self, op: &str, input: Value) -> Result<Value, ApiError> {
        self.registry
            .dispatch(
                &self.ctx.fresh(),
                op,
                Call {
                    input,
                    ..Default::default()
                },
            )
            .await
    }

    async fn plan(&self, op: &str, input: Value) -> (Plan, Call) {
        let request = Call {
            input: input.clone(),
            mode: Mode::Plan,
            plan_id: None,
        };
        let plan: Plan = serde_json::from_value(
            self.registry
                .dispatch(&self.ctx.fresh(), op, request)
                .await
                .unwrap(),
        )
        .unwrap();
        let call = Call {
            input,
            mode: Mode::Apply,
            plan_id: Some(plan.plan_id),
        };
        (plan, call)
    }

    async fn change(&self, op: &str, input: Value) -> Value {
        let (plan, call) = self.plan(op, input).await;
        assert!(plan.impact.approvals.is_empty());
        let ctx = self.ctx.fresh();
        let output = self
            .registry
            .dispatch(&ctx, op, call.clone())
            .await
            .unwrap();
        assert_eq!(
            self.registry.dispatch(&ctx, op, call).await.unwrap(),
            output
        );
        output
    }

    async fn submit(&self, revision: BlobId) -> Value {
        self.change(
            "map.candidate.submit",
            json!({"map":self.map,"branch":"main","revision":revision}),
        )
        .await["key"]
            .clone()
    }

    async fn approve(&self, key: &Value) -> Value {
        let report = self.change("map.candidate.validate", key.clone()).await;
        self.change(
            "map.candidate.review",
            json!({"key":key,"decision":"approve"}),
        )
        .await;
        json!({"key":key,"evidence":report["digest"]})
    }

    async fn publish(&self, revision: BlobId) -> Value {
        let key = self.submit(revision).await;
        let input = self.approve(&key).await;
        let record = self.change("map.release.publish", input).await;
        assert_eq!(record["candidate"], key);
        assert_eq!(record["approvals"][0]["key"], key);
        assert_eq!(
            record["approvals"][0]["evidence"],
            record["evidence"]["digest"]
        );
        assert!(record["evidence"]["size_bytes"].as_u64().unwrap() > 0);
        assert_eq!(
            record["worlds"][self.map.to_string()][0],
            "minecraft:overworld"
        );
        let copy = self
            .read(
                "map.release.get",
                json!({"map":self.map, "release":record["id"]}),
            )
            .await
            .unwrap();
        assert_eq!(copy, record);
        record["id"].clone()
    }

    fn edit(&self) -> BlobId {
        let maps = MapStore::new(self.store.clone());
        let mut metadata = maps.metadata(self.revision).unwrap();
        metadata.spawns.get_mut("s1").unwrap().yaw = 120.0;
        maps.update_metadata("local", self.map, "main", self.revision, &metadata)
            .unwrap()
    }

    async fn status(&self) -> Value {
        self.read("map.release.list", json!({"map":self.map}))
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_backup_needs_the_chunks_of_a_published_map() {
    use atoll_store::backup::{BackupError, BackupOptions, RecoveryKey, Repository};

    let f = Fixture::new().await;
    f.publish(f.revision).await;
    let maps = MapStore::new(f.store.clone());
    let manifest = maps.manifest(f.revision).unwrap();
    let index = maps.index(manifest.regions["region/r.0.0.mca"]).unwrap();
    let chunk = index.slots[&0].blob;
    let root = tempfile::tempdir().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let repo = Repository::init(root.path(), &key.recipient()).unwrap();
    let options = BackupOptions {
        dedup_key: [7; 32].into(),
        max_bytes: None,
        created_at: None,
    };
    let good = f.store.backup(&repo, &options).unwrap();
    let name = chunk.to_string();
    let path = f
        .store
        .data_dir()
        .join("blobs")
        .join(&name[..2])
        .join(&name[2..]);
    std::fs::remove_file(path).unwrap();
    assert!(maps.verify(f.revision).is_err());
    assert!(matches!(
        f.store.backup(&repo, &options),
        Err(BackupError::DamagedSource(_))
    ));
    assert_eq!(repo.generations().unwrap(), [good]);
}

#[tokio::test]
async fn freeze_binds_the_exact_submission_and_changes_close_the_round() {
    let f = Fixture::new().await;
    let key = f.submit(f.revision).await;
    let fake = json!({"key":key,"evidence":BlobId::digest(b"absent")});
    let publish = "map.release.publish";
    assert_eq!(
        f.read(publish, fake.clone())
            .await
            .unwrap_err()
            .field_paths(),
        ["evidence"]
    );
    let approved = f.approve(&key).await;
    let next = f.edit();
    let review = f.read("map.candidate.get", key.clone()).await.unwrap();
    assert_eq!(review["metadata"]["spawns"]["s1"]["yaw"], 90.0);
    assert_eq!(review["candidate"]["key"]["revision"], json!(f.revision));
    let rehearsal = f.read("map.candidate.playtest", key.clone()).await.unwrap();
    assert_eq!(rehearsal["key"], key);
    assert_eq!(rehearsal["spawns"], json!(["s1", "s2", "s3", "s4"]));
    assert_eq!(
        f.read(publish, fake).await.unwrap_err().field_paths(),
        ["evidence"]
    );
    let mut swapped = key.clone();
    swapped["revision"] = json!(next);
    assert_eq!(
        f.read(
            "map.candidate.review",
            json!({"key":swapped,"decision":"approve"})
        )
        .await
        .unwrap_err()
        .code,
        ErrorCode::Conflict
    );
    f.change(
        "map.candidate.review",
        json!({"key":key, "decision":"request_changes"}),
    )
    .await;
    assert_eq!(
        f.read(publish, approved.clone()).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    let next_key = f.submit(next).await;
    let report = f.change("map.candidate.validate", next_key.clone()).await;
    assert_ne!(report["digest"], approved["evidence"]);
    assert_eq!(
        f.read(
            publish,
            json!({"key":next_key, "evidence":report["digest"]})
        )
        .await
        .unwrap_err()
        .field_paths(),
        ["approvals"]
    );
    assert_eq!(
        f.read(publish, approved).await.unwrap_err().code,
        ErrorCode::Conflict
    );
}

#[tokio::test]
async fn policy_changes_revoke_evidence_even_after_restoring_the_original_inputs() {
    let f = Fixture::new().await;
    let key = f.submit(f.revision).await;
    let approved = f.approve(&key).await;
    let mut changed = f.profile.clone();
    changed.seed += 1;
    let original = f.status().await["profile"]["digest"].clone();
    let result = f
        .change(
            "map.release.configure",
            json!({"map":f.map,"profile":changed,"expected":original}),
        )
        .await;
    f.change(
        "map.release.configure",
        json!({"map":f.map,"profile":f.profile,"expected":result["digest"]}),
    )
    .await;
    let candidate = f.status().await["candidates"]["main"].clone();
    assert_eq!(candidate["approvals"], json!([]));
    assert!(candidate["evidence"].is_null());
    assert_eq!(
        f.read("map.release.publish", approved)
            .await
            .unwrap_err()
            .field_paths(),
        ["evidence"]
    );
    let mut agent = f.ctx.fresh();
    agent.principal = Principal::new("agent", ["maps.release"]).authenticated(
        PrincipalKind::Agent,
        TokenId::generate(),
        TestHost(f.fail.clone()),
    );
    let call = Call {
        input: json!({"key":key,"decision":"approve"}),
        ..Default::default()
    };
    assert_eq!(
        f.registry
            .dispatch(&agent, "map.candidate.review", call)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
}

#[tokio::test]
async fn channel_switches_require_current_staff_consent_and_commit_with_audit() {
    let f = Fixture::new().await;
    let first = f.publish(f.revision).await;
    let second = f.publish(f.edit()).await;
    let promote = "map.channel.promote";
    let rollback = "map.channel.rollback";
    let channel = |release: &Value, generation| json!({"map":f.map,"channel":"production","release":release,"expected_generation":generation});
    let (_, stale) = f.plan(promote, channel(&second, 0)).await;
    for (generation, release, op) in [
        (0, &first, promote),
        (1, &second, promote),
        (2, &first, rollback),
    ] {
        let input = channel(release, generation);
        if generation < 2 {
            assert_eq!(
                f.read(rollback, input.clone()).await.unwrap_err().code,
                ErrorCode::Conflict
            );
        }
        let (plan, call) = f.plan(op, input).await;
        assert_eq!(plan.impact.approvals, ["ops.production"]);
        assert_eq!(plan.impact.changes["after"], *release);
        assert_eq!(
            plan.impact.changes["worlds"][f.map.to_string()][0],
            "minecraft:overworld"
        );
        assert_eq!(
            f.registry
                .dispatch(&f.ctx.fresh(), op, call.clone())
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
        let confirmed = f.ctx.fresh().with_approval(&plan, &f.ctx.principal);
        let before = f.status().await["channels"].clone();
        f.fail.store(true, Ordering::SeqCst);
        assert_eq!(
            f.registry
                .dispatch(&confirmed, op, call.clone())
                .await
                .unwrap_err()
                .code,
            ErrorCode::Unavailable
        );
        f.fail.store(false, Ordering::SeqCst);
        assert_eq!(before, f.status().await["channels"]);
        let receipt = f
            .registry
            .dispatch(&confirmed, op, call.clone())
            .await
            .unwrap();
        assert_eq!(
            receipt,
            f.registry.dispatch(&confirmed, op, call).await.unwrap()
        );
        assert_eq!(receipt["generation"], generation + 1);
        assert_eq!(receipt["release"], *release);
        assert_eq!(f.status().await["channels"]["production"], receipt);
    }
    assert_eq!(
        f.registry
            .dispatch(&f.ctx.fresh(), promote, stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
}

#[tokio::test]
async fn region_and_project_authority_are_required_for_review_and_delivery() {
    let f = Fixture::new().await;
    let key = f.submit(f.revision).await;
    f.change("map.candidate.validate", key.clone()).await;
    f.change(
        "map.access.set",
        json!({"map":f.map, "version":0, "policy":{"world":{"operator":["admin","read","edit"]}}}),
    )
    .await;
    assert_eq!(
        f.read(
            "map.candidate.review",
            json!({"key":key,"decision":"approve"})
        )
        .await
        .unwrap_err()
        .code,
        ErrorCode::Forbidden
    );
    let mut other = f.ctx.fresh();
    other.principal.scope = "another".into();
    let input = Call {
        input: key,
        ..Default::default()
    };
    assert_eq!(
        f.registry
            .dispatch(&other, "map.candidate.get", input)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn branch_pins_come_from_the_configured_inventory_and_require_a_fresh_revision() {
    let f = Fixture::new().await;
    let digest = f.status().await["profile"]["digest"].clone();
    let mut profile = f.profile.clone();
    let pack = f.store.blobs().put(b"pack").unwrap();
    profile.target.dependencies.pack = Some(pack);
    let asset = f.store.blobs().put(b"not-yet-bound texture").unwrap();
    let inventory = json!({"schema_version":1,"content":{"assets":{"test:model":asset}}});
    let registry = f
        .store
        .blobs()
        .put(&serde_json::to_vec(&inventory).unwrap())
        .unwrap();
    profile.target.dependencies.registry = Some(registry);
    profile
        .target
        .dependencies
        .capabilities
        .insert("displays".into());
    let configured = f
        .change(
            "map.release.configure",
            json!({
                "map": f.map, "expected": digest, "profile": profile
            }),
        )
        .await;
    // Nothing on the branch references the new inventory until the next edit.
    MapStore::new(f.store.clone())
        .collect(std::time::Duration::ZERO, |_, _| Ok(()))
        .unwrap();
    f.store.blobs().verify(asset).unwrap();
    let op = "map.dependencies.update";
    let mut edit = json!({
        "map":f.map,"branch":"main","revision":f.revision,
        "profile":digest, "capabilities":["displays"]
    });
    assert_eq!(
        f.read(op, edit.clone()).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    edit["profile"] = configured["digest"].clone();
    let result = f.change(op, edit.clone()).await;
    let revision = serde_json::from_value(result["revision"].clone()).unwrap();
    let manifest = MapStore::new(f.store.clone()).manifest(revision).unwrap();
    assert_eq!(manifest.dependencies, profile.target.dependencies);
    assert_eq!(manifest.parents, [f.revision]);
    assert_eq!(
        f.read(op, edit).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    f.publish(revision).await;
}

#[tokio::test]
async fn production_consumer_protects_a_channel_even_under_another_name() {
    let mut f = Fixture::with_world(fixture::managed).await;
    atoll_ops::control::register(&mut f.registry).unwrap();
    let net = f
        .change(
            "network.create",
            json!({
                "name":"main","budget":{"memory_mib":2048,"cpu_millis":1000}
            }),
        )
        .await["id"]
        .clone();
    f.change(
        "environment.create",
        json!({"network_id":net,"name":"prod"}),
    )
    .await;
    let template = f
        .change("template.create", json!({"network_id":net,"name":"games"}))
        .await["id"]
        .clone();
    let first = f.publish(f.revision).await;
    let next = f.publish(f.edit()).await;
    let promote = "map.channel.promote";
    let source = json!({"map":f.map,"selector":{"channel":"blue"}});
    f.change(
        promote,
        json!({"map":f.map,"channel":"blue","release":first,"expected_generation":0}),
    )
    .await;
    let request = json!({
        "template":{"network_id":net,"template_id":template,"manifest":{
            "distro":"arena","protocol":atoll_control::JAVA_PROTOCOL,
            "configuration":f.store.blobs().put(b"settings").unwrap(),
            "runtime_digest": f.profile.runtime_digest, "capacity":{"players":4},
            "resources":{"steady":{"cpu_millis":200,"memory_mib":128},"startup":{"cpu_millis":300,"memory_mib":256}}
        }},
        "sources":[source], "roster":{"players":3}
    });
    let pinned = f.change("map.template.publish", request).await;
    let reference = json!({"network_id":net,"template_id":template,"revision":1});
    assert_eq!(
        pinned,
        f.read("map.template.get", reference.clone()).await.unwrap()
    );
    assert_eq!(
        f.read("map.template.resolve", reference).await.unwrap()["release"],
        first
    );
    let change = json!({"map":f.map,"channel":"blue","release":next,"expected_generation":1});
    let (_, stale) = f.plan(promote, change.clone()).await;
    let (plan, call) = f
        .plan(
            "group.create",
            json!({
                "network_id":net,"name":"arena","environment":"prod","kind":"arena",
                "template_id":template,"revision":1,"policy":{"fixed":{"replicas":0}}
            }),
        )
        .await;
    let confirmed = f.ctx.fresh().with_approval(&plan, &f.ctx.principal);
    let group = f
        .registry
        .dispatch(&confirmed, "group.create", call)
        .await
        .unwrap();
    assert_eq!(
        f.registry
            .dispatch(&f.ctx.fresh(), promote, stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let (plan, _) = f.plan(promote, change).await;
    assert_eq!(plan.impact.approvals, ["ops.production"]);
    assert_eq!(plan.impact.changes["affected_groups"], json!([group["id"]]));
}
