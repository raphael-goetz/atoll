//! Exercise the same registered calls used by management clients.
#![cfg(test)]

use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices,
    audit::AuditRow,
    jobs::{Job, JobId, JobRef, State},
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId, TokenId};
use atoll_world::{MapAction, MapId, MapStore, WorldError};
use serde_json::{Value, json};

const LOG: Table<OperationId, String> = Table::new("test.map_audit", 1);
const PUBLICATIONS: Table<OperationId, String> = Table::new("test.map_publications", 1);
const UPDATE: &str = "map.metadata.update";

struct Audit {
    fail: bool,
}

impl AuditSink for Audit {
    fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        // Admission and publication share the initiating request ID.
        let log = match event.operation {
            "map.import" | "map.render" | "job.publish" => {
                assert!(event.target.parse::<JobId>().is_ok());
                if event.operation == "job.publish" {
                    PUBLICATIONS
                } else {
                    LOG
                }
            }
            "job.cancel" => LOG,
            _ => {
                assert!(event.target.parse::<MapId>().is_ok());
                LOG
            }
        };
        tx.put(log, &event.request_id, &event.target, Some(0))?;
        if self.fail {
            return Err(ApiError::new(ErrorCode::Unavailable, "Audit failed"));
        }
        Ok(())
    }

    fn access(&self, tx: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
        tx.put(LOG, &row.request_id, &row.operation, None)?;
        Ok(())
    }
}

struct Fixture {
    registry: Registry,
    ctx: Context,
    store: Store,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let ctx = Context::new(Principal::new(
            "builder",
            ["maps.read", "maps.write", "jobs.read", "jobs.cancel"],
        ))
        .with_service(WriteServices::new(store.clone(), Audit { fail: false }));
        Self {
            registry: Registry::standard().unwrap(),
            ctx,
            store,
            _dir: dir,
        }
    }

    async fn dispatch(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        self.registry
            .dispatch(
                ctx,
                op,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    async fn plan(&self, op: &str, input: Value) -> Call {
        let result = self
            .registry
            .dispatch(
                &self.ctx.fresh(),
                op,
                Call {
                    input: input.clone(),
                    mode: Mode::Plan,
                    plan_id: None,
                },
            )
            .await
            .unwrap();
        let plan: Plan = serde_json::from_value(result).unwrap();
        Call {
            input,
            mode: Mode::Apply,
            plan_id: Some(plan.plan_id),
        }
    }

    async fn apply(&self, op: &str, input: Value) -> Value {
        let call = self.plan(op, input).await;
        let ctx = self.ctx.fresh();
        let result = self.registry.dispatch(&ctx, op, call).await.unwrap();
        assert_eq!(json!(self.audit(&ctx)), result["id"]);
        result
    }

    fn audit(&self, ctx: &Context) -> String {
        self.store
            .read(|tx| tx.get(LOG, &ctx.request_id))
            .unwrap()
            .unwrap()
            .value
    }

    fn publication(&self, ctx: &Context) -> Option<String> {
        self.store
            .read(|tx| tx.get(PUBLICATIONS, &ctx.request_id))
            .unwrap()
            .map(|row| row.value)
    }

    async fn draft(&self) -> Value {
        let map = self
            .apply("map.create", json!({"generator":"void","name":"Arena"}))
            .await;
        let mut edit = self
            .dispatch(
                &self.ctx.fresh(),
                "map.metadata",
                json!({"map":map["id"],"branch":"main"}),
            )
            .await
            .unwrap();
        edit["map"] = map["id"].clone();
        edit["branch"] = json!("main");
        edit["metadata"]["markers"]["gate"] = json!({
            "position":{"dimension":"minecraft:overworld","xyz":[1.5,65.0,-0.5]},
            "label":"Gate","public":true
        });
        edit
    }

    fn upload(&self, files: u8) -> (Value, BlobId) {
        let maps = MapStore::new(self.store.clone());
        let source = tempfile::tempdir().unwrap();
        std::fs::write(
            source.path().join("level.dat"),
            b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\0",
        )
        .unwrap();
        let data = source.path().join("data");
        std::fs::create_dir(&data).unwrap();
        for i in 0..files {
            std::fs::write(
                data.join(format!("{i}.dat")),
                [10, 0, 0, 1, 0, 1, b'x', i, 0],
            )
            .unwrap();
        }
        let staged = maps.stage_directory(source.path()).unwrap();
        let upload = maps.stage_upload("local", &staged).unwrap();
        (json!({"name":"Uploaded","upload":upload}), staged.id())
    }

    async fn job(&self, job: JobRef) -> Job {
        let value = self
            .dispatch(&self.ctx.fresh(), "job.get", json!(job))
            .await
            .unwrap();
        serde_json::from_value(value).unwrap()
    }

    async fn finish(&self, worker: &Context, job: JobRef) -> Job {
        // More than enough leases for these small fixture jobs.
        for _ in 0..100 {
            assert!(
                self.registry
                    .run_job_step(&self.store, |_| Ok(worker.fresh()))
                    .unwrap()
            );
            let status = self.job(job).await;
            if status.state != State::Running {
                return status;
            }
        }
        panic!("map job did not reach a terminal state");
    }
}

#[tokio::test]
async fn scoped_lifecycle_preserves_clones_and_rejects_stale_plans() {
    let f = Fixture::new();
    let input = json!({"generator":"void", "name":"Arena", "category":"games"});
    f.dispatch(&f.ctx.fresh(), "map.create", input.clone())
        .await
        .unwrap();
    let query = f.ctx.fresh();
    assert_eq!(
        f.dispatch(&query, "map.list", json!({})).await.unwrap(),
        json!([])
    );
    assert_eq!(f.audit(&query), "map.list");
    let map = f.apply("map.create", input).await;
    let id = &map["id"];
    let head = &map["branches"]["main"];
    let selected = json!({"map":id, "branch":"main"});
    let metadata = f
        .dispatch(&f.ctx.fresh(), "map.metadata", selected.clone())
        .await
        .unwrap();
    assert_eq!(metadata["revision"], *head);
    assert!(metadata["metadata"]["dimensions"]["minecraft:overworld"].is_object());

    let mut other = f.ctx.fresh();
    other.principal.scope = "second".into();
    assert_eq!(
        f.dispatch(&other.fresh(), "map.list", json!({"include_archived":true}))
            .await
            .unwrap(),
        json!([])
    );
    assert_eq!(
        f.dispatch(&other, "map.metadata", selected)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let mut reader = f.ctx.fresh();
    reader.principal = Principal::new("viewer", ["maps.read"]);
    assert_eq!(
        f.dispatch(&reader, "map.rename", json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );

    let stale = f.plan("map.rename", json!({"map":id,"name":"Old"})).await;
    let branch = f
        .apply(
            "map.branch",
            json!({"map":id, "branch":"main", "name":"test"}),
        )
        .await;
    assert_eq!(branch["branches"]["test"], *head);
    assert_eq!(
        f.registry
            .dispatch(&f.ctx.fresh(), "map.rename", stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let clone = f
        .apply(
            "map.clone",
            json!({"map":id, "branch":"test", "name":"Copy"}),
        )
        .await;
    assert_ne!(clone["id"], *id);
    assert_eq!(clone["branches"], map["branches"]);
    let renamed = f
        .apply("map.rename", json!({"map":id, "name":"Updated"}))
        .await;
    assert_eq!(renamed["category"], "games");
    assert_eq!(renamed["name"], "Updated");
    let maps = MapStore::new(f.store.clone());
    let workspace = maps
        .open_workspace("local", serde_json::from_value(id.clone()).unwrap(), "test")
        .unwrap();
    assert_eq!(
        f.dispatch(
            &f.ctx.fresh(),
            "map.archive",
            json!({"map":id, "archived":true})
        )
        .await
        .unwrap_err()
        .code,
        ErrorCode::Conflict
    );
    maps.close_workspace(&workspace).unwrap();
    f.apply("map.archive", json!({"map":id, "archived":true}))
        .await;
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "map.list", json!({}))
            .await
            .unwrap(),
        json!([clone])
    );
    let restored = f
        .apply("map.archive", json!({"map":id, "archived":false}))
        .await;
    assert_eq!(restored, renamed);

    let copy_id = serde_json::from_value(clone["id"].clone()).unwrap();
    let original = serde_json::from_value(head.clone()).unwrap();
    let mut edited = maps.metadata(original).unwrap();
    edited.players.max += 1;
    let revision = maps
        .update_metadata("local", copy_id, "main", original, &edited)
        .unwrap();
    assert_ne!(revision, original);
    assert!(matches!(
        maps.update_metadata("local", copy_id, "main", original, &edited),
        Err(WorldError::StaleRevision { expected, current })
            if expected == original && current == revision
    ));
    let source = f
        .dispatch(
            &f.ctx.fresh(),
            "map.metadata",
            json!({"map":id, "branch":"test"}),
        )
        .await
        .unwrap();
    assert_eq!(source, metadata);
}

#[tokio::test]
async fn import_consumes_only_this_scopes_upload_with_audit_and_receipt() {
    let f = Fixture::new();
    let maps = MapStore::new(f.store.clone());
    let (input, revision) = f.upload(70);

    let mut other = f.ctx.fresh();
    other.principal.scope = "elsewhere".into();
    assert_eq!(
        f.dispatch(&other, "map.import", input.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let mut call = f.plan("map.import", input.clone()).await;
    let broken = f
        .ctx
        .fresh()
        .with_service(WriteServices::new(f.store.clone(), Audit { fail: true }));
    assert_eq!(
        f.registry
            .dispatch(&broken, "map.import", call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert!(maps.list("local", true).unwrap().is_empty());
    assert_eq!(f.store.read(|tx| tx.outbox_tail()).unwrap(), 0);
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "job.list", json!({}))
            .await
            .unwrap(),
        json!([])
    );

    let ctx = f.ctx.fresh();
    let receipt = f
        .registry
        .dispatch(&ctx, "map.import", call.clone())
        .await
        .unwrap();
    let job: JobRef = serde_json::from_value(receipt.clone()).unwrap();
    assert_eq!(f.audit(&ctx), job.job_id.to_string());
    assert_eq!(f.job(job).await.state, State::Queued);
    assert_eq!(f.publication(&ctx), None);
    assert!(maps.list("local", true).unwrap().is_empty());
    assert_eq!(
        f.dispatch(&other.fresh(), "job.get", receipt.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    call.input["category"] = Value::Null;
    assert_eq!(
        f.registry
            .dispatch(&ctx, "map.import", call.clone())
            .await
            .unwrap(),
        receipt
    );
    // A replacement worker needs only the persisted job and upload.
    assert!(
        Registry::standard()
            .unwrap()
            .run_job_step(&f.store, |_| Ok(f.ctx.fresh()))
            .unwrap()
    );
    let active = f.job(job).await;
    assert_eq!(active.state, State::Running);
    assert!((1..100).contains(&active.progress));
    assert!(maps.list("local", true).unwrap().is_empty());
    let done = f.finish(&f.ctx, job).await;
    assert_eq!(done.state, State::Committed);
    assert_eq!(done.result_ref, Some(format!("blake3:{revision}")));
    assert_eq!(f.publication(&ctx), Some(job.job_id.to_string()));
    let created = f
        .dispatch(&f.ctx.fresh(), "map.list", json!({}))
        .await
        .unwrap();
    assert_eq!(created.as_array().unwrap().len(), 1);
    assert_eq!(created[0]["branches"]["main"], revision.to_string());
    assert_eq!(created[0]["name"], "Uploaded");
    let tail = f.store.read(|tx| tx.outbox_tail()).unwrap();
    assert_eq!(
        f.registry.dispatch(&ctx, "map.import", call).await.unwrap(),
        receipt
    );
    assert_eq!(f.store.read(|tx| tx.outbox_tail()).unwrap(), tail);
    assert!(
        !f.registry
            .run_job_step(&f.store, |_| Ok(f.ctx.fresh()))
            .unwrap()
    );
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "map.import", input)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn an_import_plan_names_the_spawn_over_air() {
    let f = Fixture::new();
    let maps = MapStore::new(f.store.clone());
    let source = tempfile::tempdir().unwrap();
    let mut level = b"\x0a\0\0\x0a\0\x04Data\x03\0\x0bDataVersion\0\0\x14\x15".to_vec();
    level.extend(b"\x0a\0\x05spawn\x0b\0\x03pos\0\0\0\x03");
    for axis in [-17_i32, 83, 34] {
        level.extend(axis.to_be_bytes());
    }
    level.extend([0; 3]);
    std::fs::write(source.path().join("level.dat"), level).unwrap();
    let staged = maps.stage_directory(source.path()).unwrap();
    let upload = maps.stage_upload("local", &staged).unwrap();
    let call = Call {
        input: json!({"name":"Empty", "upload":upload}),
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan = f
        .registry
        .dispatch(&f.ctx.fresh(), "map.import", call)
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(plan).unwrap();
    let warning = plan.impact.warnings.join(" ");
    assert!(
        warning.contains("spawn") && warning.contains("(-17, 83, 34)"),
        "{warning}"
    );
    assert!(warning.contains("build a floor"), "{warning}");
}

#[tokio::test]
async fn a_restricted_import_is_visible_only_to_the_person_who_made_it() {
    let f = &Fixture::new();
    let (mut input, _) = f.upload(0);
    input["restricted"] = json!(true);
    let plan = f
        .registry
        .dispatch(
            &f.ctx.fresh(),
            "map.import",
            Call {
                input: input.clone(),
                mode: Mode::Plan,
                plan_id: None,
            },
        )
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(plan).unwrap();
    let warning = plan.impact.warnings.join(" ");
    for missing in [
        "Access rules",
        "protected regions",
        "starts",
        "objectives",
        "markers",
        "undo history",
        "you may not share it",
        "maps.release",
    ] {
        assert!(warning.contains(missing), "{missing}: {warning}");
    }
    let mut admin = f.ctx.fresh();
    admin.principal = Principal::new("builder", ["maps.read", "maps.write", "maps.release"]);
    let call = Call {
        input: input.clone(),
        mode: Mode::Plan,
        plan_id: None,
    };
    // Only the text for an administrator. The person applies their own plan.
    let shown = f.registry.dispatch(&admin, "map.import", call).await;
    let preview: Plan = serde_json::from_value(shown.unwrap()).unwrap();
    let warning = preview.impact.warnings.join(" ");
    assert!(warning.contains("until you share it"), "{warning}");
    let call = Call {
        input,
        mode: Mode::Apply,
        plan_id: Some(plan.plan_id),
    };
    let receipt = f
        .registry
        .dispatch(&f.ctx.fresh(), "map.import", call)
        .await
        .unwrap();
    let done = f
        .finish(&f.ctx, serde_json::from_value(receipt).unwrap())
        .await;
    assert_eq!(done.state, State::Committed);
    let mut other = f.ctx.fresh();
    other.principal.id = "colleague".into();
    let list = |ctx: Context| async move {
        let maps = f.dispatch(&ctx, "map.list", json!({})).await.unwrap();
        maps.as_array().unwrap().clone()
    };
    let mine = list(f.ctx.fresh()).await;
    assert_eq!(mine[0]["name"], "Uploaded");
    assert!(list(other).await.is_empty());
    // The person can work on the map and, with the grant, share it.
    let map: MapId = serde_json::from_value(mine[0]["id"].clone()).unwrap();
    let maps = MapStore::new(f.store.clone());
    for action in [MapAction::Edit, MapAction::Release, MapAction::Admin] {
        f.store
            .read(|tx| Ok(maps.authorize_branch(tx, "local", map, "main", "builder", action)?))
            .unwrap();
    }
}

#[tokio::test]
async fn cancellation_and_failed_publication_preserve_the_scoped_upload() {
    let f = Fixture::new();
    let (input, _) = f.upload(0);
    let call = f.plan("map.import", input.clone()).await;
    let ctx = f.ctx.fresh();
    let receipt = f.registry.dispatch(&ctx, "map.import", call).await.unwrap();
    let cancel = f.plan("job.cancel", receipt.clone()).await;
    f.registry
        .dispatch(&f.ctx.fresh(), "job.cancel", cancel)
        .await
        .unwrap();
    let cancelled = f.job(serde_json::from_value(receipt).unwrap()).await;
    assert_eq!(cancelled.state, State::Cancelled);
    assert_eq!(f.publication(&ctx), None);
    assert!(
        !f.registry
            .run_job_step(&f.store, |_| Ok(f.ctx.fresh()))
            .unwrap()
    );

    let call = f.plan("map.import", input.clone()).await;
    let ctx = f.ctx.fresh();
    let receipt = f.registry.dispatch(&ctx, "map.import", call).await.unwrap();
    let broken = f
        .ctx
        .fresh()
        .with_service(WriteServices::new(f.store.clone(), Audit { fail: true }));
    let failed = f
        .finish(&broken, serde_json::from_value(receipt).unwrap())
        .await;
    assert_eq!(failed.state, State::Failed);
    assert_eq!(failed.diagnostic.unwrap().code, ErrorCode::Unavailable);
    assert_eq!(failed.result_ref, None);
    assert_eq!(f.publication(&ctx), None);
    assert!(
        MapStore::new(f.store.clone())
            .list("local", true)
            .unwrap()
            .is_empty()
    );
    f.dispatch(&f.ctx.fresh(), "map.import", input)
        .await
        .unwrap();
}

#[tokio::test]
async fn upload_paths_and_invalid_names_never_become_catalog_entries() {
    let f = Fixture::new();
    for (op, input, path) in [
        (
            "map.import",
            json!({"name":"Bad", "upload":"../world"}),
            "upload",
        ),
        (
            "map.create",
            json!({"name":" ", "generator":"void"}),
            "name",
        ),
        (
            "map.create",
            json!({"name":"Valid", "category":" ", "generator":"flat"}),
            "category",
        ),
    ] {
        let error = f.dispatch(&f.ctx.fresh(), op, input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.field_paths(), vec![path]);
    }
    let flat = f
        .apply("map.create", json!({"name":"Flat","generator":"flat"}))
        .await;
    assert_eq!(flat["name"], "Flat");
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "map.list", json!({}))
            .await
            .unwrap(),
        json!([flat])
    );
}

#[tokio::test]
async fn revocation_before_the_audit_transaction_withholds_map_reads() {
    struct Revoked;
    impl Authority for Revoked {
        fn check(&self, _: &Principal, _: &str, tx: Option<&WriteTx>) -> Result<(), ApiError> {
            if tx.is_some() {
                return Err(ApiError::new(ErrorCode::Forbidden, "Access revoked"));
            }
            Ok(())
        }
    }

    let f = Fixture::new();
    let map = f
        .apply("map.create", json!({"name":"Draft","generator":"void"}))
        .await;
    for (name, input) in [
        ("map.list", json!({})),
        ("map.metadata", json!({"map":map["id"], "branch":"main"})),
    ] {
        let mut ctx = f.ctx.fresh();
        ctx.principal = Principal::new("reader", ["maps.read"]).authenticated(
            PrincipalKind::Api,
            TokenId::generate(),
            Revoked,
        );
        assert_eq!(
            f.dispatch(&ctx, name, input).await.unwrap_err().code,
            ErrorCode::Forbidden
        );
        assert_eq!(f.audit(&ctx), name);
    }
}

#[tokio::test]
async fn metadata_and_audit_commit_once_or_both_roll_back() {
    // The registry calls this sink after publishing the world change inside
    // the still-open transaction. Its default access hook keeps failed-attempt
    // logging separate from the successful mutation row under test.
    struct Fault {
        maps: MapStore,
        parent: BlobId,
        after_audit: bool,
    }

    impl AuditSink for Fault {
        fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
            assert_eq!(event.operation, UPDATE);
            let head = self.maps.authorize_branch(
                tx,
                event.scope,
                event.target.parse().unwrap(),
                "main",
                event.actor,
                MapAction::Read,
            )?;
            assert_eq!(self.maps.manifest(head)?.parents, [self.parent]);
            if self.after_audit {
                Audit { fail: false }.record(tx, event)?;
                assert!(tx.get(LOG, &event.request_id)?.is_some());
            }
            Err(ApiError::new(
                ErrorCode::Unavailable,
                "Injected commit failure",
            ))
        }
    }

    let f = Fixture::new();
    let maps = MapStore::new(f.store.clone());
    let edit = f.draft().await;
    let map = serde_json::from_value(edit["map"].clone()).unwrap();
    let parent = serde_json::from_value(edit["revision"].clone()).unwrap();
    let original = maps.metadata(parent).unwrap();
    let call = f.plan(UPDATE, edit.clone()).await;
    let ctx = f.ctx.fresh();
    let head = || maps.get("local", map).unwrap().revision("main").unwrap();
    let tail = || f.store.read(|tx| tx.outbox_tail()).unwrap();
    let before = tail();
    for after_audit in [false, true] {
        let fault = Fault {
            maps: maps.clone(),
            parent,
            after_audit,
        };
        let failing = ctx
            .clone()
            .with_service(WriteServices::new(f.store.clone(), fault));
        let error = f
            .registry
            .dispatch(&failing, UPDATE, call.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(error.message, "Injected commit failure");
        assert_eq!(head(), parent);
        assert!(
            f.store
                .read(|tx| tx.get(LOG, &ctx.request_id))
                .unwrap()
                .is_none()
        );
        assert_eq!(tail(), before);
    }

    // The failed transactions consumed neither the plan nor the retry key.
    let saved = f
        .registry
        .dispatch(&ctx, UPDATE, call.clone())
        .await
        .unwrap();
    assert_eq!(f.audit(&ctx), map.to_string());
    assert_eq!(saved["id"], edit["map"]);
    assert_ne!(head(), parent);
    assert_eq!(saved["revision"], json!(head()));
    assert_eq!(maps.manifest(head()).unwrap().parents, [parent]);
    assert_eq!(json!(maps.metadata(head()).unwrap()), edit["metadata"]);
    assert_eq!(maps.metadata(parent).unwrap(), original);
    let committed = tail();
    assert!(committed > before);
    assert_eq!(
        f.registry.dispatch(&ctx, UPDATE, call).await.unwrap(),
        saved
    );
    assert_eq!(saved["revision"], json!(head()));
    assert_eq!(tail(), committed);
}

#[tokio::test]
async fn stale_metadata_plans_and_applies_report_the_winner_without_overwriting_it() {
    let f = Fixture::new();
    let edit = f.draft().await;
    let mut reader = f.ctx.fresh();
    reader.principal = Principal::new("viewer", ["maps.read"]);
    let denied = f.dispatch(&reader, UPDATE, edit.clone()).await.unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    let mut invalid = edit.clone();
    invalid["metadata"]["fields"]["target"] = json!({"type":"marker","value":"missing"});
    let error = f
        .dispatch(&f.ctx.fresh(), UPDATE, invalid)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.field_paths(), ["/fields/target/value"]);

    let pending = f.plan(UPDATE, edit.clone()).await;
    let mut winner = edit.clone();
    winner["metadata"]["markers"]["gate"]["label"] = json!("North gate");
    let receipt = f.apply(UPDATE, winner.clone()).await;
    let mut writer = f.ctx.fresh();
    writer.principal = Principal::new("editor", ["maps.write"]);
    let hidden = f.dispatch(&writer, UPDATE, edit.clone()).await.unwrap_err();
    assert_eq!(hidden.code, ErrorCode::Conflict);
    assert!(hidden.details["current_revision"].is_null());
    assert!(
        !hidden
            .message
            .contains(receipt["revision"].as_str().unwrap())
    );
    let tail = f.store.read(|tx| tx.outbox_tail()).unwrap();
    let stale_plan = Call {
        input: edit.clone(),
        mode: Mode::Plan,
        plan_id: None,
    };
    for call in [stale_plan, pending] {
        let ctx = f.ctx.fresh();
        let error = f.registry.dispatch(&ctx, UPDATE, call).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(error.details["expected_revision"], edit["revision"]);
        assert_eq!(error.details["current_revision"], receipt["revision"]);
        assert!(
            error
                .message
                .contains(receipt["revision"].as_str().unwrap())
        );
        // A failed attempt records an access entry, never a successful map target.
        assert_eq!(f.audit(&ctx), UPDATE);
        assert_eq!(f.store.read(|tx| tx.outbox_tail()).unwrap(), tail);
    }
    let view = f
        .dispatch(
            &reader.fresh(),
            "map.metadata",
            json!({"map":edit["map"],"branch":"main"}),
        )
        .await
        .unwrap();
    assert_eq!(view["revision"], receipt["revision"]);
    assert_eq!(view["metadata"], winner["metadata"]);
}

#[tokio::test]
async fn metadata_saves_check_revision_world_and_region_in_the_audit_transaction() {
    let mut f = Fixture::new();
    let map = f
        .apply("map.create", json!({"generator":"void","name":"Arena"}))
        .await;
    let id = &map["id"];
    let key = json!({"map":id, "branch":"main"});
    let mut edit = f
        .dispatch(&f.ctx.fresh(), "map.metadata", key.clone())
        .await
        .unwrap();
    edit["map"] = id.clone();
    edit["branch"] = json!("main");
    edit["metadata"]["regions"]["vault"] = json!({
        "dimension":"minecraft:overworld", "priority":1,
        "shape":{"kind":"cuboid","bounds":{"min":[0,0,0],"max":[5,5,5]}}
    });
    edit["metadata"]["markers"]["door"] = json!({
        "position":{"dimension":"minecraft:overworld","xyz":[1,1,1]},
        "label":"Door","public":true
    });
    let update = "map.metadata.update";
    let receipt = f.apply(update, edit.clone()).await;
    assert_ne!(receipt["revision"], edit["revision"]);
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), update, edit.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    edit["revision"] = receipt["revision"].clone();
    let mut broken = edit.clone();
    broken["metadata"]["markers"]["door"]["label"] = json!("");
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), update, broken)
            .await
            .unwrap_err()
            .field_paths(),
        ["/markers/door/label"]
    );
    let mut moved = edit.clone();
    moved["metadata"]["markers"]["door"]["position"]["xyz"] = json!([6, 1, 1]);
    let pending = f.plan(update, moved.clone()).await;
    let policy = json!({
        "map":id, "version":0,
        "policy":{
            "world":{"owner":["admin"],"builder":["read","edit"]},
            "regions":{"vault":{"owner":["admin"],"builder":["read"]}}
        }
    });
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "map.access.set", policy.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let builder = f.ctx.principal.clone();
    f.ctx.principal = Principal::new("owner", ["maps.release"]);
    let saved = f.apply("map.access.set", policy.clone()).await;
    let loaded = f
        .dispatch(&f.ctx.fresh(), "map.access.get", json!({"map":id}))
        .await
        .unwrap();
    assert_eq!(loaded["policy"], policy["policy"]);
    assert_eq!(loaded["version"], saved["version"]);
    assert_eq!(
        f.dispatch(
            &f.ctx.fresh(),
            "map.access.set",
            json!({"map":id,"version":saved["version"]})
        )
        .await
        .unwrap_err()
        .code,
        ErrorCode::InvalidInput
    );
    f.ctx.principal = builder;
    // A render covers the whole branch, including regions the builder can
    // inspect but may no longer edit.
    assert_eq!(
        f.dispatch(
            &f.ctx.fresh(),
            "map.render",
            json!({"map":id, "branch":"main", "revision":receipt["revision"]}),
        )
        .await
        .unwrap_err()
        .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        f.registry
            .dispatch(&f.ctx.fresh(), update, pending)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), update, moved)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let mut deleted = edit.clone();
    deleted["metadata"]["regions"] = json!({});
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), update, deleted)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let view = f
        .dispatch(&f.ctx.fresh(), "map.metadata", key.clone())
        .await
        .unwrap();
    assert_eq!(view["revision"], receipt["revision"]);
    edit["metadata"]["markers"]["outside"] = json!({
        "position":{"dimension":"minecraft:overworld","xyz":[-0.1,1,1]},
        "label":"Entrance","public":false
    });
    f.apply(update, edit).await;
    // A readable copy inherits the source restrictions.
    f.apply(
        "map.clone",
        json!({"map":id, "branch":"main", "name":"Restricted copy"}),
    )
    .await;
    f.ctx.principal = Principal::new("other", ["maps.write", "maps.read", "maps.release"]);
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "map.list", json!({}))
            .await
            .unwrap(),
        json!([])
    );
    for (name, input) in [
        ("map.metadata", key),
        ("map.access.get", json!({"map":id})),
        ("map.clone", json!({"map":id,"branch":"main","name":"Copy"})),
        ("map.archive", json!({"map":id,"archived":true})),
    ] {
        assert_eq!(
            f.dispatch(&f.ctx.fresh(), name, input)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
    }
}

#[tokio::test]
async fn unsaved_documents_get_release_diagnostics_without_moving_the_head() {
    let f = Fixture::new();
    let map = f
        .apply("map.create", json!({"generator":"void","name":"Arena"}))
        .await;
    let id = serde_json::from_value(map["id"].clone()).unwrap();
    let key = json!({"map":id,"branch":"main"});
    let maps = MapStore::new(f.store.clone());
    let runtime = f.store.blobs().put(b"runtime").unwrap();
    let profile = atoll_world::ValidationProfile::vanilla(runtime);
    f.store
        .write(|tx| {
            maps.configure(tx, "local", "operator", id, None, &profile)?
                .commit(tx)?;
            Ok(())
        })
        .unwrap();
    let view = f
        .dispatch(&f.ctx.fresh(), "map.metadata", key.clone())
        .await
        .unwrap();
    let mut edit = view.clone();
    edit["map"] = json!(id);
    edit["branch"] = json!("main");
    let check = "map.metadata.validate";
    let missing = f
        .dispatch(&f.ctx.fresh(), check, edit.clone())
        .await
        .unwrap_err();
    assert_eq!(missing.field_paths(), ["/spawns"]);
    edit["metadata"]["spawns"]["start"] = json!({
        "position":{"dimension":"minecraft:overworld","xyz":[-0.5,65,0.5]},
        "purpose":"start","yaw":120,"pitch":-45,"team":null
    });
    let missing = f.dispatch(&f.ctx.fresh(), check, edit).await.unwrap_err();
    assert_eq!(missing.field_paths(), ["minecraft:overworld/region[-1,0]"]);
    let after = f
        .dispatch(&f.ctx.fresh(), "map.metadata", key)
        .await
        .unwrap();
    assert_eq!(after, view);
}

#[tokio::test]
async fn rendering_pauses_cancels_and_publishes_only_scoped_immutable_outputs() {
    use atoll_mapgen::RenderConfig;
    use atoll_ops::{RenderService, mark_render_roots};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::{fs, time::Duration};

    // One uncompressed chunk with one solid, uniform section at Y=0.
    let mut f = Fixture::new();
    let source = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("level.dat"),
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\0",
    )
    .unwrap();
    let chunk = b"\x0a\0\0\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\0\
        \x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01\
        \x08\0\x04Name\0\x0fminecraft:stone\0\0\0\0";
    let mut region = vec![0; 8192];
    region[..4].copy_from_slice(&[0, 0, 2, 1]);
    region.extend((chunk.len() as u32 + 1).to_be_bytes());
    region.push(3);
    region.extend(chunk);
    region.resize(12288, 0);
    fs::create_dir(source.path().join("region")).unwrap();
    fs::write(source.path().join("region/r.0.0.mca"), region).unwrap();
    let maps = MapStore::new(f.store.clone());
    let prepared = maps.stage_directory(source.path()).unwrap();
    let map = f
        .store
        .write(|tx| Ok(maps.create(tx, "local", "Preview", None, &prepared)?))
        .unwrap();
    let input = json!({"map":map.id,"branch":"main","revision":prepared.id()});
    let selection = json!({"map":map.id,"revision":prepared.id()});
    let mut foreign = f.ctx.fresh();
    foreign.principal.scope = "second".into();
    assert_eq!(
        f.dispatch(&foreign, "map.render", input.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound,
    );
    let mut stale = input.clone();
    stale["revision"] = json!(BlobId::digest(b"unrelated"));
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "map.render", stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let mut injected = input.clone();
    injected["vanilla"] = json!({"source":"mojang","accept_minecraft_eula":true});
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "map.render", injected)
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let disabled = f.ctx.fresh().with_service(RenderService::new(RenderConfig {
        vanilla: atoll_mapgen::VanillaSource::Mojang {
            accept_minecraft_eula: false,
        },
        ..RenderConfig::default()
    }));
    let refusal = f
        .dispatch(&disabled, "map.render", input.clone())
        .await
        .unwrap_err();
    assert!(refusal.message.contains("EULA"));

    let service = RenderService::default();
    service.set_pressure(true);
    f.ctx = f.ctx.clone().with_service(service.clone());
    let call = f.plan("map.render", input.clone()).await;
    let receipt = f
        .registry
        .dispatch(&f.ctx.fresh(), "map.render", call)
        .await
        .unwrap();
    let job = serde_json::from_value(receipt.clone()).unwrap();
    assert!(
        f.registry
            .run_job_step(&f.store, |_| Ok(f.ctx.fresh()))
            .unwrap()
    );
    assert_eq!(f.job(job).await.state, State::Running);
    assert_eq!(f.job(job).await.progress, 0);
    assert!(matches!(
        maps.collect(Duration::ZERO, |tx, live| mark_render_roots(
            &f.store, tx, live
        )),
        Err(WorldError::Conflict)
    ));
    let cancel = f.plan("job.cancel", receipt).await;
    f.registry
        .dispatch(&f.ctx.fresh(), "job.cancel", cancel)
        .await
        .unwrap();
    assert_eq!(f.job(job).await.state, State::Cancelled);
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "tiles.status", selection.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );

    let original = f.ctx.clone();
    let tiny = RenderConfig {
        memory_bytes: 1,
        ..RenderConfig::default()
    };
    f.ctx = f.ctx.clone().with_service(RenderService::new(tiny));
    let call = f.plan("map.render", input.clone()).await;
    let receipt = f
        .registry
        .dispatch(&f.ctx.fresh(), "map.render", call)
        .await
        .unwrap();
    let failed = f
        .finish(&f.ctx, serde_json::from_value(receipt).unwrap())
        .await;
    assert_eq!(failed.state, State::Failed);
    assert_eq!(failed.diagnostic.unwrap().code, ErrorCode::RateLimited);

    service.set_pressure(false);
    f.ctx = original;
    let call = f.plan("map.render", input.clone()).await;
    let receipt = f
        .registry
        .dispatch(&f.ctx.fresh(), "map.render", call)
        .await
        .unwrap();
    let job = serde_json::from_value(receipt).unwrap();
    assert!(
        Registry::standard()
            .unwrap()
            .run_job_step(&f.store, |_| Ok(f.ctx.fresh()))
            .unwrap()
    );
    let current = f.job(job).await;
    assert_eq!(current.state, State::Running);
    let done = f.finish(&f.ctx, job).await;
    assert_eq!(done.state, State::Committed);
    maps.collect(Duration::ZERO, |tx, live| {
        mark_render_roots(&f.store, tx, live)
    })
    .unwrap();
    let status = f
        .dispatch(&f.ctx.fresh(), "tiles.status", selection.clone())
        .await
        .unwrap();
    assert_eq!(
        done.result_ref,
        Some(format!("blake3:{}", status["report"].as_str().unwrap()))
    );
    assert_eq!(status["revision"], prepared.id().to_string());
    assert_eq!(status["tiles"][0]["coverage"]["occupied"], 256);
    let mut query = selection.clone();
    query["report"] = status["report"].clone();
    let thumbnail = f
        .dispatch(&f.ctx.fresh(), "tiles.thumbnail", query.clone())
        .await
        .unwrap();
    let bytes = STANDARD
        .decode(thumbnail["data_base64"].as_str().unwrap())
        .unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(status["thumbnail"], BlobId::digest(&bytes).to_string());
    let mut iso = query.clone();
    iso["preset"] = json!("isometric");
    let angled = f
        .dispatch(&f.ctx.fresh(), "tiles.thumbnail", iso)
        .await
        .unwrap();
    let png = STANDARD
        .decode(angled["data_base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(status["isometric"], BlobId::digest(&png).to_string());
    assert_ne!(thumbnail["key"], angled["key"]);
    assert_ne!(bytes, png);
    query["key"] = status["tiles"][0]["key"].clone();
    let tile = f
        .dispatch(&f.ctx.fresh(), "tiles.get", query.clone())
        .await
        .unwrap();
    let bytes = STANDARD
        .decode(tile["data_base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(tile["key"], query["key"]);
    assert_eq!(tile["digest"], BlobId::digest(&bytes).to_string());
    assert_eq!(tile["digest"], status["tiles"][0]["blob"]);
    assert_eq!(
        f.dispatch(&foreign.fresh(), "tiles.get", query.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let valid_tile = query.clone();
    query["key"] = json!(prepared.id());
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "tiles.get", query)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );

    // Revoke access after one published preview and a second job's admission.
    let call = f.plan("map.render", input.clone()).await;
    let admitted = f
        .registry
        .dispatch(&f.ctx.fresh(), "map.render", call)
        .await
        .unwrap();
    let builder = f.ctx.principal.clone();
    f.ctx.principal = Principal::new("owner", ["maps.release"]);
    f.apply(
        "map.access.set",
        json!({
            "map":map.id, "version":0, "policy":{"world":{"owner":["admin"]}}
        }),
    )
    .await;
    f.ctx.principal = builder;
    let revoked = f
        .finish(&f.ctx, serde_json::from_value(admitted).unwrap())
        .await;
    assert_eq!(revoked.state, State::Failed);
    assert_eq!(revoked.diagnostic.unwrap().code, ErrorCode::Forbidden);
    for (op, request) in [
        ("map.render", input),
        ("tiles.status", selection.clone()),
        ("tiles.thumbnail", selection),
        ("tiles.get", valid_tile),
    ] {
        assert_eq!(
            f.dispatch(&f.ctx.fresh(), op, request)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden,
            "{op}"
        );
    }
}

#[tokio::test]
async fn revision_pins_gate_comparisons_and_private_review_mutations() {
    let mut f = Fixture::new();
    let edit = f.draft().await;
    let saved = f.apply(UPDATE, edit.clone()).await;
    let target = json!({"map":edit["map"],"branch":"main","revision":saved["revision"]});
    let parent = json!({"map":edit["map"],"branch":"main","revision":edit["revision"]});
    let compare = json!({"target":target});
    let diff = f
        .dispatch(&f.ctx.fresh(), "map.compare", compare.clone())
        .await
        .unwrap();
    assert_eq!(diff["base"], parent["revision"]);
    assert_eq!(diff["metadata"], true);
    assert_eq!(diff["pack"], false);
    assert_eq!(diff["chunks"], json!([]));
    let maps = MapStore::new(f.store.clone());
    let id: MapId = serde_json::from_value(edit["map"].clone()).unwrap();
    let revision: BlobId = serde_json::from_value(saved["revision"].clone()).unwrap();
    let original = maps.manifest(revision).unwrap();
    let mut invalid = parent.clone();
    invalid["revision"] = json!(original.metadata);
    assert_eq!(
        f.dispatch(
            &f.ctx.fresh(),
            "map.compare",
            json!({"target":target,"base":invalid})
        )
        .await
        .unwrap_err()
        .code,
        ErrorCode::NotFound
    );
    let start = json!({"target":target,"change":{"action":"start","dimension":"minecraft:overworld","position":[-1,64,5],"text":"Move this gate?"}});
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "map.comment", start.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    f.ctx.principal = Principal::new("reviewer", ["maps.read", "maps.release"]);
    let mut no_read = f.ctx.fresh();
    no_read.principal = Principal::new("reviewer", ["maps.release"]);
    let dry = Call {
        mode: Mode::DryRun,
        input: start.clone(),
        plan_id: None,
    };
    assert_eq!(
        f.registry
            .dispatch(&no_read, "map.comment", dry)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let opened = f.apply("map.comment", start).await;
    let reply = json!({"target":target,"change":{"action":"reply","thread":opened["thread"],"text":"Keep the spawn clear."}});
    f.apply("map.comment", reply.clone()).await;
    let stale = f.plan("map.comment", reply).await;
    f.apply(
        "map.comment",
        json!({"target":target,"change":{"action":"resolve","thread":opened["thread"]}}),
    )
    .await;
    assert_eq!(
        f.registry
            .dispatch(&f.ctx.fresh(), "map.comment", stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let threads = f
        .dispatch(&f.ctx.fresh(), "map.comments", target.clone())
        .await
        .unwrap();
    assert_eq!(threads[0]["resolved"][0], "reviewer");
    assert_eq!(threads[0]["notes"][1]["text"], "Keep the spawn clear.");
    assert_eq!(threads[0]["position"], json!([-1, 64, 5]));
    assert_eq!(
        f.dispatch(&f.ctx.fresh(), "map.comments", parent)
            .await
            .unwrap(),
        json!([])
    );
    assert_eq!(
        maps.get("local", id).unwrap().revision("main").unwrap(),
        revision
    );
    assert_eq!(maps.manifest(revision).unwrap(), original);
    let mut foreign = f.ctx.fresh();
    foreign.principal.scope = "elsewhere".into();
    assert_eq!(
        f.dispatch(&foreign, "map.comments", target.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    f.ctx.principal = Principal::new("owner", ["maps.release"]);
    f.apply(
        "map.access.set",
        json!({"map":id,"version":0,"policy":{"world":{"owner":["admin"]},"regions":{}}}),
    )
    .await;
    f.ctx.principal = Principal::new("reviewer", ["maps.read", "maps.release"]);
    for (op, input) in [("map.comments", target), ("map.compare", compare)] {
        assert_eq!(
            f.dispatch(&f.ctx.fresh(), op, input)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
    }
}
