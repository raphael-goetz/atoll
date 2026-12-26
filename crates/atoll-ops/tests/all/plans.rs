//! Exercise review, input normalization and batch ordering through registry calls.
#![cfg(test)]

use atoll_ops::{
    AuditEvent, AuditSink, Call, Context, Impact, Mode, Mutation, Operation, Plan, Preview,
    Principal, Registry, Risk, WriteServices,
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const HEADS: Table<str, u32> = Table::new("test.heads", 1);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    target: String,
    #[serde(default)]
    value: u32,
}

struct Set;

impl Operation for Set {
    type Input = Input;
    type Output = u32;
    const NAME: &'static str = "fixture.set";
    const SUMMARY: &'static str = "Set a value";
    const DESCRIPTION: &'static str = "Publish one reviewed value.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "fixture.write";
    const IDEMPOTENT: bool = true;
}

impl Mutation for Set {
    fn normalized_input(input: &Input, _: &Value) -> Result<Value, ApiError> {
        Ok(json!(input))
    }

    fn preview(
        &self,
        _: &Context,
        input: &Input,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let version = |key| tx.get(HEADS, key).map(|row| row.map(|r| r.version));
        Ok(Preview {
            observed: json!({
                "revision":version(&input.target)?, "policy":version("policy")?,
                "dependency":version("dependency")?, "evidence":version("evidence")?,
                "artifact":version("artifact")?,
            }),
            impact: Impact {
                changes: json!({"value":input.value}),
                resources: vec![input.target.clone()],
                recovery: vec!["Restore the previous revision.".into()],
                ..Default::default()
            },
        })
    }

    fn apply(&self, _: &Context, input: Input, tx: &mut WriteTx) -> Result<u32, ApiError> {
        tx.put(HEADS, &input.target, &input.value, None)?;
        Ok(input.value)
    }
}

struct Sink;

impl AuditSink for Sink {
    fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        tx.append("fixture.audit", event)?;
        Ok(())
    }
}

fn setup(dir: &tempfile::TempDir) -> (Registry, Context, Store) {
    let store = Store::open(dir.path()).unwrap();
    let mut registry = Registry::standard().unwrap();
    registry.register_mutation(Set).unwrap();
    let ctx = Context::new(Principal::new(
        "builder",
        [Set::CAPABILITY, "plans.batch", "plans.read"],
    ))
    .with_service(WriteServices::new(store.clone(), Sink));
    (registry, ctx, store)
}

async fn plan(registry: &Registry, ctx: &Context, name: &str, input: Value) -> Plan {
    let call = Call {
        mode: Mode::Plan,
        input,
        plan_id: None,
    };
    serde_json::from_value(registry.dispatch(&ctx.fresh(), name, call).await.unwrap()).unwrap()
}

fn apply(plan: &Plan, input: Value) -> Call {
    Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    }
}

#[tokio::test]
async fn normalized_actions_and_each_precondition_are_bound_to_the_requester() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, ctx, store) = setup(&dir);
    let input = json!({"target":"head"});
    let pending = plan(&registry, &ctx, Set::NAME, input.clone()).await;
    for changed in [
        json!({"target":"other"}),
        json!({"target":"head","value":1}),
    ] {
        let error = registry
            .dispatch(&ctx.fresh(), Set::NAME, apply(&pending, changed))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
    }
    for (actor, scope) in [("builder", "other"), ("other", "local")] {
        let mut foreign = ctx.fresh();
        foreign.principal.id = actor.to_string();
        foreign.principal.scope = scope.to_string();
        let read = Call {
            input: json!({"plan_id":pending.plan_id}),
            ..Default::default()
        };
        assert_eq!(
            registry
                .dispatch(&foreign, "plan.get", read)
                .await
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
        assert_eq!(
            registry
                .dispatch(&foreign, Set::NAME, apply(&pending, input.clone()))
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
    }
    // A missing default and an explicit default are the same typed action.
    let equivalent = json!({"value":0,"target":"head"});
    assert_eq!(
        registry
            .dispatch(&ctx.fresh(), Set::NAME, apply(&pending, equivalent))
            .await
            .unwrap(),
        0
    );
    for changed in ["head", "policy", "dependency", "evidence", "artifact"] {
        let pending = plan(&registry, &ctx, Set::NAME, input.clone()).await;
        store.write(|tx| tx.put(HEADS, changed, &0, None)).unwrap();
        let error = registry
            .dispatch(&ctx.fresh(), Set::NAME, apply(&pending, input.clone()))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
    }
}

#[tokio::test]
async fn a_batch_preserves_order_and_reports_partial_commits_and_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, ctx, store) = setup(&dir);
    let a = json!({"target":"first","value":1});
    let b = json!({"target":"second","value":2});
    let first = plan(&registry, &ctx, Set::NAME, a.clone()).await;
    let second = plan(&registry, &ctx, Set::NAME, b.clone()).await;
    let input = json!({"plans":[first.plan_id,second.plan_id]});
    let batch = plan(&registry, &ctx, "plan.batch", input.clone()).await;
    assert_eq!(batch.impact.changes["atomic_boundary"], "per_step");
    assert_eq!(
        batch.impact.changes["steps"][1]["depends_on"],
        json!(first.plan_id)
    );
    let reversed = json!({"plans":[second.plan_id,first.plan_id]});
    assert_eq!(
        registry
            .dispatch(&ctx.fresh(), "plan.batch", apply(&batch, reversed))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let mut restricted = ctx.fresh();
    restricted.principal = Principal::new("builder", ["plans.batch", "plans.read"]);
    let dry = |plans: Value| Call {
        input: json!({"plans":plans}),
        ..Default::default()
    };
    // A plan without its grant looks like an unknown one. A batch with too few
    // plans is invalid, whoever may see them.
    for (plans, code) in [
        (json!([first.plan_id, second.plan_id]), ErrorCode::NotFound),
        (json!([first.plan_id]), ErrorCode::InvalidInput),
    ] {
        let error = registry
            .dispatch(&restricted.fresh(), "plan.batch", dry(plans))
            .await
            .unwrap_err();
        assert_eq!(error.code, code);
    }
    let read = Call {
        input: json!({"plan_id":batch.plan_id}),
        ..Default::default()
    };
    assert_eq!(
        registry
            .dispatch(&restricted, "plan.get", read)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let seal = ctx.fresh();
    registry
        .dispatch(&seal, "plan.batch", apply(&batch, input.clone()))
        .await
        .unwrap();
    restricted.request_id = seal.request_id;
    assert_eq!(
        registry
            .dispatch(&restricted, "plan.batch", apply(&batch, input))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let out_of_order = registry
        .dispatch(&ctx.fresh(), Set::NAME, apply(&second, b.clone()))
        .await;
    assert!(matches!(out_of_order, Err(e) if e.code == ErrorCode::Conflict));
    let request = ctx.fresh();
    registry
        .dispatch(&request, Set::NAME, apply(&first, a))
        .await
        .unwrap();
    store.write(|tx| tx.put(HEADS, "second", &3, None)).unwrap();
    let stale = registry
        .dispatch(&ctx.fresh(), Set::NAME, apply(&second, b))
        .await;
    assert!(matches!(stale, Err(e) if e.code == ErrorCode::Conflict));
    let status = Call {
        input: json!({"batch_id":batch.plan_id}),
        ..Default::default()
    };
    let result = registry
        .dispatch(&ctx.fresh(), "batch.get", status.clone())
        .await
        .unwrap();
    assert_eq!(result["steps"][0]["receipt"], json!(request.request_id));
    assert!(result["steps"][0]["recovery"][0].is_string());
    assert!(result["steps"][1]["receipt"].is_null());
    assert_eq!(
        registry
            .dispatch(&restricted, "batch.get", status)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    assert_eq!(
        store
            .read(|tx| tx.get(HEADS, "first"))
            .unwrap()
            .unwrap()
            .value,
        1
    );
    assert_eq!(
        store
            .read(|tx| tx.get(HEADS, "second"))
            .unwrap()
            .unwrap()
            .value,
        3
    );
}
