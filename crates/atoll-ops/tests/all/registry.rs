//! Registry contract exercised through the same JSON boundary as all adapters.
#![cfg(test)]

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_ops::{
    AuditEvent, AuditSink, Call, Context, Impact, Mode, Mutation, Operation, Plan, Preview,
    Principal, ReadOperation, RegistrationError, Registry, Risk, SystemInfoOutput, WriteServices,
};
use atoll_store::{EventStream, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

const CAPACITY: Table<str, u32> = Table::new("test.capacity", 1);
const AUDIT: Table<str, Value> = Table::new("test.audit", 1);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScaleInput {
    replicas: u32,
}

struct Resize<const LIVE: bool>;
type Scale = Resize<false>;

impl<const LIVE: bool> Operation for Resize<LIVE> {
    type Input = ScaleInput;
    type Output = u32;
    const NAME: &'static str = if LIVE { "live.scale" } else { "group.scale" };
    const SUMMARY: &'static str = "Scale a test group";
    const DESCRIPTION: &'static str = "Set the desired replica count for a test group.";
    const RISK: Risk = if LIVE { Risk::Production } else { Risk::Write };
    const CAPABILITY: &'static str = "network.scale";
    const IDEMPOTENT: bool = true;
}

impl<const LIVE: bool> Mutation for Resize<LIVE> {
    fn related_grants(_: &ScaleInput, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec!["system.read".into()])
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ScaleInput,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        ctx.service::<Arc<AtomicUsize>>()?
            .fetch_add(1, Ordering::SeqCst);
        let row = state.get(CAPACITY, "test")?;
        Ok(Preview {
            observed: json!({"revision": row.as_ref().map(|r| r.version)}),
            impact: Impact {
                changes: json!({"before": row.map(|r| r.value), "after": input.replicas}),
                resources: vec!["test".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, _: &Context, input: ScaleInput, tx: &mut WriteTx) -> Result<u32, ApiError> {
        tx.put(CAPACITY, "test", &input.replicas, None)?;
        Ok(input.replicas)
    }
}

struct Audit {
    fail: bool,
}

impl AuditSink for Audit {
    fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        tx.put(AUDIT, "event", &json!(event), Some(0))?;
        if self.fail {
            return Err(ApiError::new(ErrorCode::Unavailable, "Audit unavailable"));
        }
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
        let mut registry = Registry::standard().unwrap();
        registry.register_mutation(Resize::<false>).unwrap();
        let ctx = Context::new(Principal::new(
            "operator",
            ["system.read", Scale::CAPABILITY],
        ))
        .with_service(Arc::new(AtomicUsize::new(0)))
        .with_service(WriteServices::new(store.clone(), Audit { fail: false }));
        Self {
            registry,
            ctx,
            store,
            _dir: dir,
        }
    }

    async fn plan(&self) -> Plan {
        let result = self
            .registry
            .dispatch(&self.ctx, Scale::NAME, call(Mode::Plan))
            .await
            .unwrap();
        assert!(result.get("observed").is_none());
        serde_json::from_value(result).unwrap()
    }

    fn assert_unchanged(&self) {
        self.store
            .read(|tx| {
                assert!(tx.get(CAPACITY, "test")?.is_none());
                assert!(tx.get(AUDIT, "event")?.is_none());
                Ok(())
            })
            .unwrap();
    }
}

fn call(mode: Mode) -> Call {
    Call {
        input: json!({"replicas": 3}),
        mode,
        plan_id: None,
    }
}

fn apply(plan: &Plan) -> Call {
    Call {
        plan_id: Some(plan.plan_id),
        ..call(Mode::Apply)
    }
}

#[tokio::test]
async fn schemas_and_discovery_come_from_the_registered_types() {
    let f = Fixture::new();
    let catalog = f.registry.export(&f.ctx.principal).unwrap();
    let scale = &catalog[0];
    assert_eq!(scale["name"], "group.scale");
    assert_eq!(scale["version"], 1);
    assert_eq!(scale["risk"], "write");
    assert_eq!(scale["supports_plan"], true);
    assert_eq!(
        scale["input_schema"]["properties"]["replicas"]["type"],
        "integer"
    );
    assert_eq!(scale["output_schema"]["type"], "integer");
    let visible = f.registry.export(&Context::local().principal).unwrap();
    assert_eq!(visible, json!([catalog[1]]));
    assert_eq!(visible[0]["supports_plan"], false);
    assert_eq!(
        visible[0]["output_schema"]["properties"]["version"]["type"],
        "string"
    );
    let info: SystemInfoOutput = serde_json::from_value(
        f.registry
            .dispatch(&f.ctx, "system.info", Call::default())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(info.operation_count, 2);
    assert!(!info.build.is_empty());
    f.assert_unchanged();
}

#[tokio::test]
async fn rejects_positional_structs_and_redacts_unknown_keys() {
    let registry = Registry::standard().unwrap();
    for input in [json!([]), json!({"private-marker": true})] {
        let call = Call {
            input,
            ..Call::default()
        };
        let error = registry
            .dispatch(&Context::local(), "system.info", call)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], ".");
        assert!(!json!(error).to_string().contains("private-marker"));
    }
}

#[tokio::test]
async fn authorization_precedes_input_validation_and_handler_invocation() {
    let f = Fixture::new();
    let mut guest = f.ctx.fresh();
    guest.principal = Context::local().principal;
    let invalid = Call {
        input: json!({"replicas": "private-marker"}),
        ..Call::default()
    };
    for request in [invalid.clone(), call(Mode::Plan)] {
        let error = f
            .registry
            .dispatch(&guest, Scale::NAME, request)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
    let error = f
        .registry
        .dispatch(&f.ctx, Scale::NAME, invalid)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["path"], "replicas");
    assert_eq!(error.details["trace_id"], json!(f.ctx.request_id));
    assert!(!json!(error).to_string().contains("private-marker"));
    assert_eq!(
        f.ctx
            .service::<Arc<AtomicUsize>>()
            .unwrap()
            .load(Ordering::SeqCst),
        0
    );
    f.assert_unchanged();
}

#[tokio::test]
async fn dev_previews_require_related_grants_before_resolving_inputs() {
    let f = Fixture::new();
    let mut limited = f.ctx.fresh();
    limited.principal = Principal::new("operator", [Scale::CAPABILITY]);
    for mode in [Mode::DryRun, Mode::Plan] {
        let error = f
            .registry
            .dispatch(&limited, Scale::NAME, call(mode))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(error.guidance().unwrap().contains("system.read"));
    }
    assert_eq!(
        f.ctx
            .service::<Arc<AtomicUsize>>()
            .unwrap()
            .load(Ordering::SeqCst),
        0
    );
    f.assert_unchanged();

    // A role can lose the grant between plan and apply.
    let plan = f.plan().await;
    let error = f
        .registry
        .dispatch(&limited, Scale::NAME, apply(&plan))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.guidance().unwrap().contains("system.read"));
    f.assert_unchanged();
}

#[tokio::test]
async fn dry_run_and_plan_are_previews_and_only_a_committed_write_is_audited() {
    let f = Fixture::new();
    let dry = f
        .registry
        .dispatch(&f.ctx, Scale::NAME, call(Mode::DryRun))
        .await
        .unwrap();
    let plan = f.plan().await;
    assert_eq!(dry, json!(plan.impact));
    assert_eq!(dry["changes"]["after"], 3);
    assert_eq!(plan.digest.len(), 64);
    assert!(plan.expires_at > Timestamp::now());
    f.assert_unchanged();

    let ctx = f.ctx.fresh();
    let dispatch = || f.registry.dispatch(&ctx, Scale::NAME, apply(&plan));
    let (a, b) = tokio::join!(dispatch(), dispatch());
    assert_eq!(a.unwrap(), 3);
    assert_eq!(b.unwrap(), 3);
    let mut changed = apply(&plan);
    changed.input["replicas"] = json!(5);
    for (actor, request) in [(&ctx, changed), (&f.ctx, apply(&plan))] {
        assert_eq!(
            f.registry
                .dispatch(actor, Scale::NAME, request)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
    }
    f.store
        .read(|tx| {
            assert_eq!(tx.get(CAPACITY, "test")?.unwrap().value, 3);
            let record = tx.get(AUDIT, "event")?.unwrap().value;
            assert_eq!(record["digest"], plan.digest);
            assert_eq!(record["request_id"], json!(ctx.request_id));
            assert_eq!(record["operation"], Scale::NAME);
            assert!(record.get("input").is_none());
            Ok(())
        })
        .unwrap();
    let event = f.store.subscribe_from(0).recv().await.unwrap().unwrap();
    assert_eq!(event.topic, "operation.applied");
    let change: atoll_ops::Applied = serde_json::from_value(event.payload).unwrap();
    assert_eq!(change.operation, Scale::NAME);
    assert_eq!(change.scope, ctx.principal.scope);
    assert_eq!(change.request_id, ctx.request_id);
}

#[tokio::test]
async fn changed_revision_conflicts_even_when_values_match() {
    let f = Fixture::new();
    let touch = || {
        f.store
            .write(|tx| tx.put(CAPACITY, "test", &2, None))
            .unwrap()
    };
    touch();
    let plan = f.plan().await;
    touch();
    let error = f
        .registry
        .dispatch(&f.ctx, Scale::NAME, apply(&plan))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    f.store
        .read(|tx| {
            assert_eq!(tx.get(CAPACITY, "test")?.unwrap().value, 2);
            assert!(tx.get(AUDIT, "event")?.is_none());
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn plans_are_bound_to_actor_scope_input_and_current_grants() {
    let f = Fixture::new();
    let plan = f.plan().await;
    let mut other = f.ctx.fresh();
    other.principal.id = "other".into();
    let mut outside = f.ctx.fresh();
    outside.principal.scope = "outside".into();
    let mut revoked = f.ctx.fresh();
    revoked.principal = Principal::new("operator", ["system.read"]);
    let mut changed = apply(&plan);
    changed.input = json!({"replicas": 4});
    for (actor, request, code) in [
        (&other, apply(&plan), ErrorCode::Conflict),
        (&outside, apply(&plan), ErrorCode::Conflict),
        (&f.ctx, changed, ErrorCode::Conflict),
        (&revoked, apply(&plan), ErrorCode::Forbidden),
        (&f.ctx, call(Mode::Apply), ErrorCode::InvalidInput),
        (
            &f.ctx,
            Call {
                mode: Mode::DryRun,
                ..apply(&plan)
            },
            ErrorCode::InvalidInput,
        ),
    ] {
        let error = f
            .registry
            .dispatch(actor, Scale::NAME, request)
            .await
            .unwrap_err();
        assert_eq!(error.code, code);
    }
    f.assert_unchanged();
}

#[tokio::test]
async fn production_plans_disclose_the_gate_and_cannot_self_approve() {
    let mut f = Fixture::new();
    f.registry.register_mutation(Resize::<true>).unwrap();
    let name = Resize::<true>::NAME;
    let output = f
        .registry
        .dispatch(&f.ctx, name, call(Mode::Plan))
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(output).unwrap();
    assert!(!plan.impact.approvals.is_empty());
    let denied = f
        .registry
        .dispatch(&f.ctx, name, apply(&plan))
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    f.assert_unchanged();
}

#[tokio::test]
async fn deadline_and_plan_expiry_fail_before_commit() {
    let mut f = Fixture::new();
    let mut services = WriteServices::new(f.store.clone(), Audit { fail: false });
    services.plan_ttl = Duration::ZERO;
    f.ctx = f.ctx.with_service(services);
    let plan = f.plan().await;
    let error = f
        .registry
        .dispatch(&f.ctx, Scale::NAME, apply(&plan))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    f.ctx.deadline = Instant::now();
    let error = f
        .registry
        .dispatch(&f.ctx, Scale::NAME, call(Mode::Plan))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(error.retryable);
    f.assert_unchanged();
}

#[tokio::test]
async fn failed_audit_rolls_back_state_and_preserves_the_plan_for_retry() {
    let f = Fixture::new();
    let plan = f.plan().await;
    let failure = f
        .ctx
        .clone()
        .with_service(WriteServices::new(f.store.clone(), Audit { fail: true }));
    let error = f
        .registry
        .dispatch(&failure, Scale::NAME, apply(&plan))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    f.assert_unchanged();
    assert_eq!(
        f.registry
            .dispatch(&f.ctx, Scale::NAME, apply(&plan))
            .await
            .unwrap(),
        3
    );
}

struct Query<const N: u8>;

impl<const N: u8> Operation for Query<N> {
    type Input = Value;
    type Output = Value;
    const NAME: &'static str = if N == 1 { "a.b_c" } else { "a_b.c" };
    const SUMMARY: &'static str = if N == 2 { " " } else { "Test" };
    const DESCRIPTION: &'static str = "Test registration";
    const RISK: Risk = if N == 3 { Risk::Write } else { Risk::Read };
    const CAPABILITY: &'static str = "system.read";
    const IDEMPOTENT: bool = true;
}

impl<const N: u8> ReadOperation for Query<N> {
    async fn execute(&self, _: &Context, input: Value) -> Result<Value, ApiError> {
        Ok(input)
    }
}

#[test]
fn rejects_missing_metadata_misclassified_reads_and_ambiguous_names() {
    let mut registry = Registry::new();
    registry.register_read(Query::<0>).unwrap();
    assert_eq!(
        registry.register_read(Query::<0>),
        Err(RegistrationError::Duplicate("a_b.c"))
    );
    assert_eq!(
        registry.register_read(Query::<1>),
        Err(RegistrationError::Duplicate("a.b_c"))
    );
    assert_eq!(
        registry.register_read(Query::<2>),
        Err(RegistrationError::InvalidMetadata("a_b.c"))
    );
    assert_eq!(
        registry.register_read(Query::<3>),
        Err(RegistrationError::WrongRisk("a_b.c"))
    );
}

/// Checks single rows of an output that has none.
struct Rowless;

impl Operation for Rowless {
    type Input = Value;
    type Output = Value;
    const NAME: &'static str = "test.rowless";
    const SUMMARY: &'static str = "Test";
    const DESCRIPTION: &'static str = "Test registration";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "system.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Rowless {
    const CHECKS_ROWS: bool = true;

    async fn execute(&self, _: &Context, input: Value) -> Result<Value, ApiError> {
        Ok(input)
    }
}

#[test]
fn a_check_of_rows_needs_a_list_to_take_them_from() {
    assert_eq!(
        Registry::new().register_read(Rowless),
        Err(RegistrationError::NoRows("test.rowless"))
    );
}
