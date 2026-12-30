use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
};

use atoll_store::{EventStream, Store};
use atoll_types::{Mode, Plan};
use serde_json::Value;

use super::*;
use crate::{
    AuditEvent, AuditSink, Call, Principal, PrincipalKind,
    build::{Effect, ExportedArea},
    uploads::{UploadKind, Uploads},
};

const SCOPE: &str = "network:01ARZ3NDEKTSV4RRFFQ69G5FAV";
const ALL: [&str; 4] = ["maps.read", "maps.write", "content.read", "content.write"];

#[derive(Default)]
struct Fake {
    revision: AtomicU64,
    refuse: AtomicBool,
    prepared: Mutex<Vec<(OperationId, BuildAction)>>,
    cancelled: Mutex<Vec<OperationId>>,
    file: Mutex<Vec<u8>>,
    lost: Mutex<Option<LostSession>>,
    open: Mutex<Option<u64>>,
    stopping: AtomicBool,
}

impl BuildHost for Fake {
    fn prepare(
        &self,
        _: &Principal,
        _: &ProjectRef,
        action: BuildAction,
        admit: bool,
    ) -> Result<PreparedRun, ApiError> {
        if self.refuse.load(SeqCst) {
            return Err(ApiError::new(ErrorCode::Forbidden, "Region is protected"));
        }
        let run = OperationId::generate();
        self.prepared.lock().unwrap().push((run, action));
        Ok(PreparedRun {
            run: admit.then_some(run),
            revision: self.revision.load(SeqCst).to_string(),
            effect: Effect {
                area: Some([[0; 3], [1; 3]]),
                volume: 8,
                blocks: 8,
                displays: 0,
                chunks: 1,
                notes: vec!["One note".into()],
            },
        })
    }

    fn export(
        &self,
        _: &Principal,
        _: &ProjectRef,
        _: Area,
        _: [i32; 3],
    ) -> Result<ExportedArea, ApiError> {
        Ok(ExportedArea {
            bytes: self.file.lock().unwrap().clone(),
            notes: Vec::new(),
        })
    }

    fn unsaved(&self, _: &Principal, _: &ProjectRef) -> Result<LostSession, ApiError> {
        self.lost
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Nothing is lost"))
    }

    fn history(&self, _: &Principal, _: &ProjectRef) -> Result<Vec<HistoryEntry>, ApiError> {
        Ok(vec![HistoryEntry {
            number: 7,
            at: atoll_types::Timestamp::now(),
            blocks: 8,
            displays: 0,
            undone: false,
        }])
    }

    fn open_generation(&self, _: &str, _: &ProjectRef) -> Result<Option<u64>, ApiError> {
        Ok(*self.open.lock().unwrap())
    }

    fn waits(&self, _: OperationId) -> bool {
        !self.stopping.load(SeqCst)
    }

    fn run(&self, _: &Principal, run: OperationId) -> Result<RunState, ApiError> {
        if self.cancelled.lock().unwrap().contains(&run) {
            return Ok(RunState::Cancelled);
        }
        Ok(RunState::Running {
            done: self.revision.fetch_add(1, SeqCst),
            total: 100,
        })
    }

    fn cancel(&self, _: &Principal, run: OperationId) -> Result<(), ApiError> {
        self.cancelled.lock().unwrap().push(run);
        Ok(())
    }
}

struct Audit(Arc<AtomicBool>);

impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        if self.0.load(SeqCst) {
            return Err(ApiError::new(ErrorCode::Unavailable, "Audit failed"));
        }
        Ok(())
    }
}

struct Fixture {
    registry: Registry,
    store: Store,
    fake: Arc<Fake>,
    fail_audit: Arc<AtomicBool>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            registry: Registry::standard().unwrap(),
            store: Store::open(dir.path()).unwrap(),
            fake: Arc::default(),
            fail_audit: Arc::default(),
            _dir: dir,
        }
    }

    fn ctx(&self, scope: &str, grants: &[&str]) -> Context {
        let mut principal = Principal::new("builder", grants.iter().copied());
        principal.scope = scope.into();
        Context::new(principal)
            .with_service(WriteServices::new(
                self.store.clone(),
                Audit(self.fail_audit.clone()),
            ))
            .with_service(Builds(self.fake.clone()))
    }

    fn user(&self) -> Context {
        self.ctx(SCOPE, &ALL)
    }

    async fn plan(&self, ctx: &Context, name: &str, input: &Value) -> Result<Call, ApiError> {
        let mut call = Call {
            input: input.clone(),
            mode: Mode::Plan,
            plan_id: None,
        };
        let plan = self.registry.dispatch(ctx, name, call.clone()).await?;
        let plan: Plan = serde_json::from_value(plan).unwrap();
        call.mode = Mode::Apply;
        call.plan_id = Some(plan.plan_id);
        Ok(call)
    }

    async fn change(&self, ctx: &Context, name: &str, input: &Value) -> Result<Value, ApiError> {
        let call = self.plan(ctx, name, input).await?;
        self.registry.dispatch(ctx, name, call).await
    }

    /// Every run that was asked to start so far.
    async fn started(&self) -> Vec<OperationId> {
        let mut events = self.store.subscribe_from(0);
        let end = self.store.write(|tx| tx.append("test.end", ())).unwrap();
        let mut runs = Vec::new();
        while let Some(event) = events.recv().await.unwrap() {
            if event.topic == RUN_TOPIC {
                runs.push(
                    serde_json::from_value::<RunRequest>(event.payload)
                        .unwrap()
                        .run,
                );
            }
            if event.seq == end {
                break;
            }
        }
        runs
    }
}

fn fill() -> Value {
    json!({
        "map": MapId::generate(),
        "edit": {
            "action": "fill",
            "area": {"from": [0, 0, 0], "to": [1, 1, 1]},
            "pattern": "stone",
        },
    })
}

/// A gzip stream with one stored block around a schematic without blocks.
fn schem(width: u16) -> Vec<u8> {
    fn tag(doc: &mut Vec<u8>, kind: u8, name: &str) {
        doc.push(kind);
        doc.extend((name.len() as u16).to_be_bytes());
        doc.extend(name.as_bytes());
    }
    let mut doc = vec![10, 0, 0];
    tag(&mut doc, 10, "Schematic");
    for (name, value) in [
        ("Version", 3_i32),
        ("DataVersion", atoll_world::DATA_VERSION),
    ] {
        tag(&mut doc, 3, name);
        doc.extend(value.to_be_bytes());
    }
    for (name, value) in [("Width", width), ("Height", 2), ("Length", 3)] {
        tag(&mut doc, 2, name);
        doc.extend(value.to_be_bytes());
    }
    doc.extend([0, 0]);

    let mut crc = u32::MAX;
    for byte in &doc {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    let len = doc.len() as u16;
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255, 1];
    out.extend(len.to_le_bytes());
    out.extend((!len).to_le_bytes());
    out.extend(&doc);
    out.extend((!crc).to_le_bytes());
    out.extend(u32::from(len).to_le_bytes());
    out
}

#[tokio::test]
async fn an_applied_plan_starts_one_run_and_a_replay_returns_its_receipt() {
    let f = Fixture::new();
    let user = f.user();
    let call = f.plan(&user, "build.edit", &fill()).await.unwrap();
    assert!(f.started().await.is_empty(), "a plan starts nothing");

    let output = f
        .registry
        .dispatch(&user, "build.edit", call.clone())
        .await
        .unwrap();
    let run: OperationId = serde_json::from_value(output["run"].clone()).unwrap();
    assert_eq!(f.started().await, [run]);
    assert_eq!(f.fake.prepared.lock().unwrap().last().unwrap().0, run);

    // A replay can also reserve a run. Only that extra reservation is dropped.
    let again = f.registry.dispatch(&user, "build.edit", call.clone()).await;
    assert_eq!(again.unwrap(), output);
    let extra = f.fake.prepared.lock().unwrap().last().unwrap().0;
    assert_ne!(extra, run);
    assert_eq!(*f.fake.cancelled.lock().unwrap(), [extra]);

    // The host refuses by now. The request still finds what it did.
    f.fake.refuse.store(true, SeqCst);
    let again = f.registry.dispatch(&user, "build.edit", call).await;
    assert_eq!(again.unwrap(), output);
    assert_eq!(f.started().await, [run]);
}

#[tokio::test]
async fn a_changed_world_or_a_failed_commit_starts_nothing() {
    let f = Fixture::new();
    let user = f.user();
    let call = f.plan(&user, "build.edit", &fill()).await.unwrap();
    f.fake.revision.store(1, SeqCst);
    let error = f
        .registry
        .dispatch(&user, "build.edit", call)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);

    let call = f.plan(&user, "build.edit", &fill()).await.unwrap();
    f.fake.refuse.store(true, SeqCst);
    let error = f
        .registry
        .dispatch(&user, "build.edit", call)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    f.fake.refuse.store(false, SeqCst);

    let call = f.plan(&user, "build.edit", &fill()).await.unwrap();
    f.fail_audit.store(true, SeqCst);
    let result = f.registry.dispatch(&user, "build.edit", call).await;
    assert!(result.is_err());
    f.fail_audit.store(false, SeqCst);
    assert!(f.started().await.is_empty());
    // The failed ones make room at the host.
    let rejected = f.fake.prepared.lock().unwrap().last().unwrap().0;
    assert!(f.fake.cancelled.lock().unwrap().contains(&rejected));
}

#[tokio::test]
async fn a_cancel_with_a_failed_audit_leaves_the_run_in_progress() {
    let f = Fixture::new();
    let ctx = f.user();
    let run = OperationId::generate();
    let call = f
        .plan(&ctx, "build.cancel", &json!({"run": run}))
        .await
        .unwrap();
    f.fail_audit.store(true, SeqCst);
    let error = f
        .registry
        .dispatch(&ctx, "build.cancel", call.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(matches!(
        f.fake.run(&ctx.principal, run).unwrap(),
        RunState::Running { .. }
    ));
    f.fail_audit.store(false, SeqCst);
    f.registry
        .dispatch(&ctx, "build.cancel", call.clone())
        .await
        .unwrap();
    f.registry
        .dispatch(&ctx, "build.cancel", call)
        .await
        .unwrap();
    assert_eq!(*f.fake.cancelled.lock().unwrap(), [run]);
}

#[tokio::test]
async fn undo_redo_history_and_cancel_reach_the_host() {
    let f = Fixture::new();
    let user = f.user();
    let map = MapId::generate();
    for (name, action) in [
        ("build.undo", BuildAction::Undo(7)),
        ("build.redo", BuildAction::Redo(7)),
    ] {
        f.change(&user.fresh(), name, &json!({"map": map, "number": 7}))
            .await
            .unwrap();
        assert_eq!(f.fake.prepared.lock().unwrap().last().unwrap().1, action);
    }
    let runs = f.started().await;
    assert_eq!(runs.len(), 2);

    let read = async |name: &str, input: Value| {
        f.registry
            .dispatch(
                &user.fresh(),
                name,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
            .unwrap()
    };
    assert_eq!(
        read("build.history", json!({"map": map})).await[0]["number"],
        7
    );
    let run = json!({"run": runs[0]});
    assert_eq!(read("build.run", run.clone()).await["state"], "running");
    // The progress moves between the plan and the apply.
    f.change(&user.fresh(), "build.cancel", &run).await.unwrap();
    assert_eq!(read("build.run", run.clone()).await["state"], "cancelled");
    let error = f
        .change(&user.fresh(), "build.cancel", &run)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
}

#[tokio::test]
async fn an_edit_that_a_stopping_host_dropped_gets_no_record() {
    let f = Fixture::new();
    let user = f.user();
    let call = f.plan(&user, "build.edit", &fill()).await.unwrap();
    f.fake.stopping.store(true, SeqCst);
    let error = f
        .registry
        .dispatch(&user, "build.edit", call)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(f.started().await.is_empty());
}

#[tokio::test]
async fn the_index_of_edits_follows_the_last_revision_or_the_open_world() {
    use atoll_store::edits::{EditKind, EditRow, EditState, EditSwitch};
    let f = Fixture::new();
    let maps = MapStore::new(f.store.clone());
    let first = maps.stage_new(atoll_world::Generator::Void).unwrap();
    let map = f
        .store
        .write(|tx| Ok(maps.create(tx, SCOPE, "Castle", None, &first)?.id))
        .unwrap();
    let branch = (SCOPE.to_owned(), map.to_string(), "main".to_owned());
    let row = |generation, published, switched| EditRow {
        id: OperationId::generate(),
        actor: "mason".into(),
        at: atoll_types::Timestamp::now(),
        generation,
        published,
        switched,
        kind: EditKind::Edit,
        state: if switched.is_some() {
            EditState::Undone
        } else {
            EditState::Done
        },
        plan: json!({"blocks": 3}),
        total: 0,
        batches: Vec::new(),
        skipped: None,
        bytes: 0,
    };
    // Both happened in the world of generation 2, which was never saved.
    let undone = EditSwitch {
        generation: 2,
        before: EditState::Done,
        pending_skipped: None,
    };
    f.store
        .write(|tx| {
            edits::start(tx, &branch, first.id(), &row(1, true, Some(undone)))?;
            edits::start(tx, &branch, first.id(), &row(2, false, None))
        })
        .unwrap();
    let read = async || {
        let ctx = f.ctx(SCOPE, &[MAPS_AUDIT]);
        let call = Call {
            input: json!({"map": map}),
            mode: Mode::Apply,
            plan_id: None,
        };
        let rows = f
            .registry
            .dispatch(&ctx, "build.edits", call)
            .await
            .unwrap();
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["number"].clone(),
                    row["undone"].clone(),
                    row["saved"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let entry = |number, undone, saved| (json!(number), json!(undone), json!(saved));
    *f.fake.open.lock().unwrap() = Some(2);
    assert_eq!(read().await, [entry(1, true, true), entry(2, false, false)]);
    // The host was killed: the undo and the second edit did not happen.
    *f.fake.open.lock().unwrap() = None;
    assert_eq!(read().await, [entry(1, false, true)]);
    // No map is found without its network, so the answer asks for that.
    let call = Call {
        input: json!({"map": map}),
        mode: Mode::Apply,
        plan_id: None,
    };
    let global = f.ctx("local", &[MAPS_AUDIT]);
    let error = f.registry.dispatch(&global, "build.edits", call).await;
    let error = error.unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.message.contains("Select the network"), "{error:?}");
}

#[tokio::test]
async fn grants_and_a_network_are_required() {
    let f = Fixture::new();
    let area = json!({"from": [0, 0, 0], "to": [1, 1, 1]});
    let export = json!({
        "map": MapId::generate(), "area": area, "asset": "demo:schematics/a.schem",
    });
    *f.fake.file.lock().unwrap() = schem(1);
    for (ctx, name, input) in [
        (f.ctx(SCOPE, &["maps.read"]), "build.edit", fill()),
        (f.ctx("local", &ALL), "build.edit", fill()),
        (f.ctx("local", &ALL), "build.export", export.clone()),
        (
            f.ctx(SCOPE, &["maps.read", "maps.write"]),
            "build.export",
            export,
        ),
        (
            f.ctx(SCOPE, &["maps.read", "maps.write", "content.write"]),
            "build.edit",
            json!({
                "map": MapId::generate(),
                "edit": {"action": "schematic", "asset": "demo:schematics/a.schem",
                    "to": [0, 64, 0]},
            }),
        ),
        (
            f.ctx(SCOPE, &["maps.read", "maps.write", "audit.read"]),
            "build.edits",
            json!({"map": MapId::generate()}),
        ),
    ] {
        let error = f.plan(&ctx, name, &input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{name}");
    }
    assert!(f.fake.prepared.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_export_enters_the_library_and_can_be_pasted() {
    let f = Fixture::new();
    let user = f.user();
    let path = "demo:schematics/tower.schem";
    *f.fake.file.lock().unwrap() = schem(4);
    let mut input = json!({
        "map": MapId::generate(),
        "area": {"from": [0, 0, 0], "to": [3, 1, 2]},
        "asset": path,
    });
    let entry = f
        .change(&user.fresh(), "build.export", &input)
        .await
        .unwrap();
    assert_eq!(entry["kind"], "schematic");
    assert_eq!(entry["metadata"]["schematic"]["size"], json!([4, 2, 3]));
    let (hash, bytes) = assets::schematic(&f.store, SCOPE, path).unwrap();
    assert_eq!(bytes, schem(4));
    assert_eq!(entry["hash"], hash.to_string());
    assert!(assets::schematic(&f.store, "network:other", path).is_err());
    // It is no input of a resource pack.
    assert!(
        f.store
            .read(|tx| assets::bindings(tx, SCOPE))
            .unwrap()
            .is_empty()
    );

    let taken = f.plan(&user.fresh(), "build.export", &input).await;
    assert_eq!(taken.unwrap_err().code, ErrorCode::Conflict);
    input["replace"] = json!(true);
    *f.fake.file.lock().unwrap() = schem(5);
    f.change(&user.fresh(), "build.export", &input)
        .await
        .unwrap();
    assert_eq!(
        assets::schematic(&f.store, SCOPE, path).unwrap().1,
        schem(5)
    );

    let mut paste = fill();
    paste["edit"] = json!({"action": "schematic", "asset": path, "to": [0, 64, 0]});
    // A caller who sees only selected entries has no access to the library.
    use atoll_kraken::distribution::{ConsumerKind, Grant};
    let reader = user
        .fresh()
        .with_service(Grant::new("translator", ConsumerKind::Studio, "dev"));
    let refused = f.plan(&reader, "build.edit", &paste).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    f.change(&user.fresh(), "build.edit", &paste).await.unwrap();
    let last = f.fake.prepared.lock().unwrap().last().cloned().unwrap().1;
    assert!(
        matches!(last, BuildAction::Edit { file: Some(file), .. } if *file == schem(5)),
        "the host gets the bytes of the library"
    );
}

#[tokio::test]
async fn an_uploaded_schematic_is_checked_before_it_enters_the_library() {
    let f = Fixture::new();
    let user = f.user();
    let mut damaged = schem(2);
    damaged.truncate(40);
    for (bytes, valid) in [(damaged, false), (schem(2), true)] {
        let receipt = Uploads::default()
            .receive(
                &f.store,
                &user.principal,
                UploadKind::Asset,
                Some("a.schem".into()),
                bytes.as_slice(),
            )
            .unwrap();
        let input = json!({
            "upload": receipt.upload,
            "path": "demo:schematics/a.schem",
            "used_as": "schematic",
        });
        let result = f.change(&user.fresh(), "asset.register", &input).await;
        assert_eq!(result.is_ok(), valid, "{result:?}");
        assert_eq!(
            assets::schematic(&f.store, SCOPE, "demo:schematics/a.schem").is_ok(),
            valid
        );
    }
}

#[tokio::test]
async fn an_export_that_is_refused_stores_no_bytes() {
    let f = Fixture::new();
    let user = f.user();
    *f.fake.file.lock().unwrap() = schem(3);
    let input = json!({
        "map": MapId::generate(),
        "area": {"from": [0, 0, 0], "to": [2, 1, 2]},
        "asset": "demo:schematics/a.schem",
    });
    let invented = Call {
        input: input.clone(),
        mode: Mode::Apply,
        plan_id: Some(atoll_types::PlanId::generate()),
    };
    let result = f.registry.dispatch(&user, "build.export", invented).await;
    assert!(result.is_err());
    let hash = BlobId::digest(&schem(3));
    assert!(!f.store.blobs().contains(hash), "the bytes were stored");
    f.change(&user.fresh(), "build.export", &input)
        .await
        .unwrap();
    assert!(f.store.blobs().contains(hash));
}

struct Reviewer;

impl crate::Authority for Reviewer {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

#[tokio::test]
async fn a_lost_session_is_given_up_and_the_branch_is_free_again() {
    let f = Fixture::new();
    let user = f.user();
    let maps = MapStore::new(f.store.clone());
    let initial = maps.stage_new(atoll_world::Generator::Void).unwrap();
    let map = f
        .store
        .write(|tx| Ok(maps.create(tx, SCOPE, "Castle", None, &initial)?.id))
        .unwrap();
    let input = json!({"map": map});
    let refused = f.plan(&user.fresh(), "build.abandon", &input).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::NotFound);

    let workspace = maps.open_workspace(SCOPE, map, "main").unwrap();
    maps.begin_close(&workspace, "build-1").unwrap();
    // A copy made now lacks what was built in the session.
    let clone = json!({"map": map, "branch": "main", "name": "Copy"});
    let call = Call {
        input: clone,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan = f.registry.dispatch(&user, "map.clone", call).await.unwrap();
    assert!(plan.to_string().contains("last saved revision"), "{plan}");

    let mut lost = LostSession {
        generation: workspace.generation(),
        folder: "build/build-1".into(),
        kept: false,
        at: atoll_types::Timestamp::now(),
    };
    // After a restore the folder does not exist, and nobody is sent there.
    *f.fake.lost.lock().unwrap() = Some(lost.clone());
    let call = Call {
        input: input.clone(),
        mode: Mode::DryRun,
        plan_id: None,
    };
    let impact = f
        .registry
        .dispatch(&user.fresh(), "build.abandon", call)
        .await
        .unwrap();
    assert_eq!(impact["changes"]["files_kept"], false);
    let text = impact.to_string();
    assert!(text.contains("files of this session are gone"), "{text}");
    assert!(!text.contains("instance/world"), "{text}");
    lost.kept = true;
    *f.fake.lost.lock().unwrap() = Some(lost);
    // It gives up somebody's work, so it needs the confirmation of a person
    // who may do that.
    let call = f
        .plan(&user.fresh(), "build.abandon", &input)
        .await
        .unwrap();
    let refused = f.registry.dispatch(&user, "build.abandon", call).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
    let grants: Vec<_> = ALL.into_iter().chain(["ops.production"]).collect();
    let operator = f.ctx(SCOPE, &grants);
    let mut call = Call {
        input: input.clone(),
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan = f
        .registry
        .dispatch(&operator, "build.abandon", call.clone())
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(plan).unwrap();
    let advice = plan.impact.recovery.join(" ");
    assert!(
        advice.contains("atoll ops import-world --from-build build/build-1/instance/world"),
        "{advice}"
    );
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    let reviewer = operator.principal.clone().authenticated(
        PrincipalKind::Staff,
        atoll_types::TokenId::generate(),
        Reviewer,
    );
    let approved = operator.fresh().with_approval(&plan, &reviewer);
    let output = f
        .registry
        .dispatch(&approved, "build.abandon", call)
        .await
        .unwrap();
    assert_eq!(output["folder"], "build/build-1");
    assert_eq!(output["files_kept"], true);
    assert_eq!(maps.writer_generation(SCOPE, map, "main").unwrap(), None);
}
