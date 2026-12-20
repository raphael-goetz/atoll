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
use atoll_world::{MapId, MapStore, WorldError};
use serde_json::{Value, json};

const LOG: Table<OperationId, String> = Table::new("test.map_audit", 1);
const PUBLICATIONS: Table<OperationId, String> = Table::new("test.map_publications", 1);

struct Audit {
    fail: bool,
}

impl AuditSink for Audit {
    fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        // Admission and publication share the initiating request ID.
        let log = match event.operation {
            "map.import" | "job.publish" => {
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
        // Each checkpoint must advance at least one percentage point.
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
        panic!("import did not reach a terminal state");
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
        Err(WorldError::Conflict)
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
