use std::{
    collections::BTreeSet,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use atoll_store::{EventStream, Store, Table, WriteTransaction};
use atoll_types::{AccountId, TokenId};

use super::*;
use crate::{
    AuditEvent, AuditSink, Authority, Impact, Mode, Plan, Principal, PrincipalKind,
    auth::PartAuthority,
    uploads::{UploadKind, Uploads},
};

const READ: &str = "trail.participation";
pub(super) const CHANGE: &str = "trail.archive";
pub(super) const EFFECT: Table<(), bool> = Table::new("testing.part_effect", 1);

struct Audit;
impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Staff(Arc<AtomicBool>);
impl Authority for Staff {
    fn check(&self, _: &Principal, right: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        if matches!(right, "trail.progress.read" | "trail.completed.read")
            && !self.0.load(Ordering::SeqCst)
        {
            return Err(ApiError::new(ErrorCode::Forbidden, "Right withdrawn"));
        }
        Ok(())
    }
}

struct Issuer(BTreeSet<String>);
impl PartAuthority for Issuer {
    fn grants(&self, _: &WriteTx, _: &str, _: NetworkId) -> Result<BTreeSet<String>, ApiError> {
        Ok(self.0.clone())
    }

    fn withdraw(
        &self,
        _: &mut WriteTx,
        _: NetworkId,
        _: &BTreeSet<String>,
    ) -> Result<(), ApiError> {
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Service {
    bad_result: Arc<AtomicBool>,
}

impl PartRuntime for Service {
    fn read(&self, _: &Context, call: PartCall<'_>, input: &Value, _: View<'_>) -> Response {
        assert_eq!(call.operation.uses, "trail.quests.participation");
        assert_eq!(input["quest"], "beacon");
        Ok(
            json!({"active":1, "completed":0, "steps":[{"step":"lighthouse", "waiting":1, "abandoned":0}], "next_cursor":null}),
        )
    }

    fn preview(
        &self,
        _: &Context,
        _: PartCall<'_>,
        _: &Value,
        _: View<'_>,
    ) -> Result<Preview, ApiError> {
        Ok(Preview {
            observed: json!(1),
            impact: Impact {
                changes: json!({"archive":true}),
                ..Default::default()
            },
        })
    }

    fn apply(&self, _: &Context, call: PartCall<'_>, _: &Value, tx: &mut WriteTx) -> Response {
        assert_eq!(call.operation.uses, "trail.quests.archive");
        tx.put(EFFECT, &(), &true, Some(0))?;
        if self.bad_result.load(Ordering::SeqCst) {
            return Ok(json!({"private":"never release this"}));
        }
        Ok(json!({"archived":true}))
    }
}

pub(super) struct Host {
    pub(super) registry: Registry,
    pub(super) ctx: Context,
    service: Service,
    right: Arc<AtomicBool>,
}

impl Host {
    pub(super) fn new(store: &Store) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
        let mut rights = atoll_part::check(&path).unwrap().manifest.rights.clone();
        rights.extend([
            "parts.manage".into(),
            "parts.read".into(),
            "ops.production".into(),
            "webhooks.manage".into(),
            "webhooks.read".into(),
        ]);
        let right = Arc::new(AtomicBool::new(true));
        let mut principal = Principal::new(AccountId::generate().to_string(), rights.clone())
            .authenticated(
                PrincipalKind::Staff,
                TokenId::generate(),
                Staff(right.clone()),
            );
        principal.scope = format!("network:{}", NetworkId::generate());
        let ctx = Context::new(principal)
            .with_service(WriteServices::new(store.clone(), Audit))
            .with_service(Arc::new(Issuer(rights)) as Arc<dyn PartAuthority>);
        let service = Service::default();
        let registry = Registry::standard()
            .unwrap()
            .with_part_runtime(service.clone());
        Self {
            registry,
            ctx,
            service,
            right,
        }
    }

    pub(super) async fn plan(&self, name: &str, input: Value) -> (Context, Call) {
        let mut call = Call {
            input,
            mode: Mode::Plan,
            plan_id: None,
        };
        let result = self
            .registry
            .dispatch(&self.ctx.fresh(), name, call.clone())
            .await
            .unwrap();
        let plan: Plan = serde_json::from_value(result).unwrap();
        call.mode = Mode::Apply;
        call.plan_id = Some(plan.plan_id);
        (
            self.ctx.fresh().with_approval(&plan, &self.ctx.principal),
            call,
        )
    }

    async fn change(&self, name: &str, input: Value) {
        let (ctx, call) = self.plan(name, input).await;
        self.registry.dispatch(&ctx, name, call).await.unwrap();
    }

    pub(super) async fn install(&self, store: &Store) {
        let mut files = atoll_part::read_folder(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests"),
        )
        .unwrap();
        files.remove("part.lock");
        let header = std::str::from_utf8(&files["part.toml"]).unwrap()
            .replacen("provide = [", "provide = [\n{kind='operation',id='trail.archive',file='archive.json'},", 1)
            .replacen("functions={", "functions={\narchive={inputs={quest='trail.quest'}, outputs={archived='atoll.boolean'}},", 1);
        files.insert("part.toml".into(), header.into_bytes());
        files.insert("archive.json".into(), serde_json::to_vec(&json!({
            "version":1,"summary":"Archive a quest","uses":"trail.quests.archive","risk":"destructive",
            "right":"trail.progress.read",
            "input":{"type":"object","properties":{"quest":{"type":"string","x-atoll-type":"trail.quest"}},"required":["quest"],"additionalProperties":false},
            "output":{"type":"object","properties":{"archived":{"type":"boolean"}},"required":["archived"],"additionalProperties":false}
        })).unwrap());
        let bytes = atoll_part::encode_folder(&files).unwrap();
        let receipt = Uploads::default()
            .receive(
                store,
                &self.ctx.principal,
                UploadKind::Part,
                None,
                bytes.as_slice(),
            )
            .unwrap();
        self.change("part.install", json!({"upload":receipt.upload.unwrap()}))
            .await;
    }

    fn visible(&self, name: &str) -> bool {
        self.registry
            .catalog(&self.ctx)
            .unwrap()
            .descriptors()
            .iter()
            .any(|op| op.name == name)
    }
}

#[tokio::test]
async fn installation_and_revocation_change_the_live_catalogue_and_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    assert!(!host.visible(READ));
    host.install(&store).await;
    let catalog = host.registry.catalog(&host.ctx).unwrap();
    let op = catalog.part_tool("trail_participation").unwrap();
    assert_eq!(
        (op.name, op.capability, op.risk),
        (READ, "trail.progress.read", Risk::Read)
    );
    assert_eq!(op.input_schema["required"], json!(["quest"]));
    let origin = "An operation of the part trail.beacon_quests. Count one page";
    assert!(op.description.starts_with(origin), "{}", op.description);
    assert!(host.visible(CHANGE));
    let read = Call {
        input: json!({"quest":"beacon"}),
        ..Default::default()
    };
    let result = host
        .registry
        .dispatch(&host.ctx.fresh(), READ, read.clone())
        .await
        .unwrap();
    assert_eq!(result["steps"][0]["waiting"], 1);
    let invalid = host
        .registry
        .dispatch(&host.ctx.fresh(), READ, Call::default())
        .await
        .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::InvalidInput);
    host.right.store(false, Ordering::SeqCst);
    assert!(!host.visible(READ));
    assert_eq!(
        host.registry
            .dispatch(&host.ctx.fresh(), READ, read)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    host.right.store(true, Ordering::SeqCst);
    host.change("part.disable", json!({"id":"trail.beacon_quests"}))
        .await;
    assert!(!host.visible(READ));
    assert_eq!(op.name, READ);
}

#[tokio::test]
async fn lists_and_listeners_check_rights_without_a_commit() {
    const EVENT: &str = "trail.completed";
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    host.install(&store).await;
    let events = || host.registry.public_events(&host.ctx).unwrap();
    let event = events().remove(EVENT).unwrap();
    let on_disk = || std::fs::read(dir.path().join(atoll_store::DATABASE)).unwrap();
    let before = on_disk();
    for _ in 0..3 {
        event.check(&host.ctx).unwrap();
        assert!(events().contains_key(EVENT));
        assert!(host.visible(READ));
    }
    assert!(on_disk() == before, "a check has written to the disk");
    // Even an empty commit would show.
    store.write(|_| Ok(())).unwrap();
    assert!(on_disk() != before);
}

#[tokio::test]
async fn part_writes_recheck_grants_confirmation_and_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    host.install(&store).await;
    let invalid = host
        .registry
        .dispatch(
            &host.ctx.fresh(),
            CHANGE,
            Call {
                input: json!({"quest":42}),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::InvalidInput);
    let (ctx, call) = host.plan(CHANGE, json!({"quest":"beacon"})).await;
    let apply = || host.registry.dispatch(&ctx, CHANGE, call.clone());
    assert_eq!(
        host.registry
            .dispatch(&host.ctx.fresh(), CHANGE, call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    host.right.store(false, Ordering::SeqCst);
    assert_eq!(apply().await.unwrap_err().code, ErrorCode::Forbidden);
    host.right.store(true, Ordering::SeqCst);
    host.service.bad_result.store(true, Ordering::SeqCst);
    assert_eq!(apply().await.unwrap_err().code, ErrorCode::Internal);
    assert!(store.read(|tx| tx.get(EFFECT, &())).unwrap().is_none());
    host.service.bad_result.store(false, Ordering::SeqCst);
    assert_eq!(apply().await.unwrap(), json!({"archived":true}));
    assert_eq!(apply().await.unwrap(), json!({"archived":true}));
    // A receipt answers only while its caller may still run the operation.
    host.right.store(false, Ordering::SeqCst);
    assert_eq!(apply().await.unwrap_err().code, ErrorCode::Forbidden);
}

#[tokio::test]
async fn an_operation_name_of_this_host_costs_the_part_only_its_own_operations() {
    struct Taken;
    impl crate::Operation for Taken {
        type Input = Value;
        type Output = Value;
        const NAME: &'static str = READ;
        const SUMMARY: &'static str = "Read the host's own report";
        const DESCRIPTION: &'static str = "Read the host's own report.";
        const CAPABILITY: &'static str = "webhooks.read";
        const RISK: Risk = Risk::Read;
        const IDEMPOTENT: bool = true;
    }
    impl crate::ReadOperation for Taken {
        async fn execute(&self, _: &Context, _: Value) -> Response {
            Ok(json!("host"))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut host = Host::new(&store);
    host.registry.register_read(Taken).unwrap();
    host.install(&store).await;
    let read = async |name: &str, input: Value| {
        let call = Call {
            input,
            ..Default::default()
        };
        let result = host.registry.dispatch(&host.ctx.fresh(), name, call).await;
        result.unwrap()
    };
    assert_eq!(read(READ, json!({})).await, json!("host"));
    let catalog = host.registry.catalog(&host.ctx).unwrap();
    assert!(
        catalog
            .descriptors()
            .iter()
            .any(|op| op.name == "part.list")
    );
    assert!(catalog.part_tool("trail_archive").is_none());
    let list = read("part.list", json!({})).await;
    let problem = list["items"][0]["problem"].as_str().unwrap();
    assert!(problem.contains(READ), "{problem}");
}

#[tokio::test]
async fn public_event_resume_uses_the_committed_cursor_and_the_live_right() {
    const NAME: &str = "trail.completed";
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    host.install(&store).await;
    let network = kraken::network(&host.ctx).unwrap();
    let active = parts::active(&store, network).unwrap();
    let catalog = host.registry.public_events(&host.ctx).unwrap();
    let event = &catalog[NAME];
    assert_eq!(event.version(), 1);
    assert_eq!(event.right(), "trail.completed.read");
    assert_eq!(event.schema()["additionalProperties"], false);
    assert!(catalog.contains_key("case.opened"));
    assert!(!catalog.contains_key("webhook.test"));
    let (ctx, call) = host
        .plan(
            "webhook.create",
            json!({
                "url":"https://example.org/hook", "description":"Completions", "events":[NAME]
            }),
        )
        .await;
    let webhook = host
        .registry
        .dispatch(&ctx, "webhook.create", call)
        .await
        .unwrap();
    let publish = |body: Value| {
        store.write(|tx| {
            Ok(crate::publish_event(
                &host.ctx,
                tx,
                network,
                &active,
                "trail.beacon_quests",
                NAME,
                body,
            )?)
        })
    };
    let before = store.read(ReadTransaction::outbox_tail).unwrap();
    assert!(publish(json!({"outcome":"completed","evidence":"private"})).is_err());
    assert_eq!(store.read(ReadTransaction::outbox_tail).unwrap(), before);
    let public = json!({"outcome":"completed"});
    let first = publish(public.clone()).unwrap();
    let second = publish(public.clone()).unwrap();
    let mut resumed = store.subscribe_from(first.envelope.cursor);
    let next = tokio::time::timeout(std::time::Duration::from_secs(5), resumed.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let received = event.delivery(&host.ctx, &next).unwrap().unwrap();
    assert_eq!(received.envelope.id, second.envelope.id);
    assert_eq!(received.envelope.cursor, second.envelope.cursor);
    assert_eq!(received.body, public);
    crate::hooks::ingest_for_test(&store).await.unwrap();
    crate::hooks::ingest_for_test(&store).await.unwrap();
    let history = || {
        host.registry.dispatch(
            &host.ctx,
            "webhook.history",
            Call {
                input: json!({"id":webhook["id"]}),
                ..Default::default()
            },
        )
    };
    let rows = history().await.unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["event"]["payload"], public);
    assert_eq!(rows[0]["event"]["id"], json!(second.envelope.id));
    assert!(rows[0].get("pin").is_none());
    host.right.store(false, Ordering::SeqCst);
    assert!(
        !host
            .registry
            .public_events(&host.ctx)
            .unwrap()
            .contains_key(NAME)
    );
    assert_eq!(
        event.delivery(&host.ctx, &next).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(history().await.unwrap_err().code, ErrorCode::Forbidden);
    let outage = crate::hooks::claim_for_test(&store, &|_| Err(unavailable()), &Audit).unwrap_err();
    assert_eq!(outage.code, ErrorCode::Unavailable);
    let listener = host.ctx.clone();
    let restore = move |_: &crate::jobs::JobOwner| Ok(listener.clone());
    assert!(!crate::hooks::claim_for_test(&store, &restore, &Audit).unwrap());
    let paused = host
        .registry
        .dispatch(
            &host.ctx.fresh(),
            "webhook.get",
            Call {
                input: json!({"id":webhook["id"]}),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(paused["state"], "paused");
    host.right.store(true, Ordering::SeqCst);
    host.change("part.disable", json!({"id":"trail.beacon_quests"}))
        .await;
    assert!(
        !host
            .registry
            .public_events(&host.ctx)
            .unwrap()
            .contains_key(NAME)
    );
    assert!(event.check(&host.ctx).is_err());
}

#[tokio::test]
async fn restoring_the_same_operation_does_not_restore_an_old_approval() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    host.install(&store).await;
    let (ctx, call) = host.plan(CHANGE, json!({"quest":"beacon"})).await;
    for op in ["part.disable", "part.enable"] {
        host.change(op, json!({"id":"trail.beacon_quests"})).await;
    }
    assert!(host.visible(CHANGE));
    let failure = host
        .registry
        .dispatch_with_input(&ctx, CHANGE, call, |_, _| {
            panic!("a new service must never interpret an old plan")
        })
        .await
        .unwrap_err();
    assert!(crate::is_stale_plan(&failure));
    assert!(failure.message.contains("active parts changed"));
    assert!(store.read(|tx| tx.get(EFFECT, &())).unwrap().is_none());
}
