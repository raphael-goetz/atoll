//! Exercise the real credential, plan, worker and reconciliation boundaries.
#![cfg(test)]

use std::{fs, path::Path, time::Duration};

use atoll_auth::{Authenticator, Scope};
use atoll_import::octopus::Profiles;
use atoll_kraken::{DraftStatus, Kraken, Schema, history::Reason};
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_store::Store;
use atoll_types::{ApiError, ErrorCode, NetworkId, OperationId, Timestamp};
use serde_json::{Value, json};

const PREVIEW: &str = "kraken.import.octopus.plan";
const APPLY: &str = "kraken.import.octopus.apply";
const REPORT: &str = "kraken.import.octopus.report";

fn export(path: &Path, api_version: u32, text: &str) {
    let source = json!({
        "api_version": api_version,
        "collections": {"notices": [{
            "key": "notices.00000000-0000-0000-0000-000000000001",
            "version": 1, "revision": 1, "data": {"text": text}
        }]}
    });
    fs::write(path, source.to_string()).unwrap();
}

async fn read(ops: &Registry, ctx: &Context, name: &str, input: Value) -> Result<Value, ApiError> {
    ops.dispatch(
        &ctx.fresh(),
        name,
        Call {
            input,
            ..Call::default()
        },
    )
    .await
}

async fn prepare(ops: &Registry, ctx: &Context, name: &str, input: Value) -> (Plan, Call) {
    let call = Call {
        mode: Mode::Plan,
        input,
        plan_id: None,
    };
    let value = ops
        .dispatch(&ctx.fresh(), name, call.clone())
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(value).unwrap();
    let apply = Call {
        mode: Mode::Apply,
        plan_id: Some(plan.plan_id),
        ..call
    };
    (plan, apply)
}

async fn confirmed(ops: &Registry, staff: &Context, name: &str, input: Value) -> Value {
    let (plan, call) = prepare(ops, staff, name, input).await;
    let ctx = staff.fresh().with_approval(&plan, &staff.principal);
    ops.dispatch(&ctx, name, call).await.unwrap()
}

struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
    profiles: Profiles,
    cms: Kraken,
    auth: Authenticator,
    ops: Registry,
    network: NetworkId,
    admin: Context,
    staff: Context,
    other: Context,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        cms.register_schema(Schema::new("notice", 1, json!({"type":"object"})))
            .unwrap();
        let file = dir.path().join("export.json");
        export(&file, 1, "First notice");
        let profiles: Profiles = serde_json::from_value(json!({"profiles":{"demo":{
            "network": network,
            "source": {"export": file},
            "mappings": [{"prefix":"notices.","schema":"notice","version":1,"target":"notice:{uuid}"}]
        }}})).unwrap();
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let session = auth.login("owner", &password, "fixture").unwrap();
        let context = |scope| {
            let principal = auth
                .authenticate(&session.token, PrincipalKind::Staff, scope)
                .unwrap();
            auth.context(principal).with_service(profiles.clone())
        };
        let admin = context(None);
        let staff = context(Some(Scope::Network(network)));
        let other = context(Some(Scope::Network(NetworkId::generate())));
        Self {
            dir,
            store,
            profiles,
            cms,
            auth,
            ops: atoll_auth::registry().unwrap(),
            network,
            admin,
            staff,
            other,
        }
    }

    async fn agent(&self, capabilities: &[&str]) -> Context {
        let scope = Scope::Network(self.network);
        let delegated = confirmed(
            &self.ops,
            &self.admin,
            "token.create",
            json!({
                "kind":"agent", "label":"test", "scope":scope, "capabilities":capabilities,
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(3600)).unwrap()
            }),
        )
        .await;
        let principal = self
            .auth
            .authenticate_agent(delegated["token"].as_str().unwrap(), scope)
            .unwrap();
        self.auth
            .context(principal)
            .with_service(self.profiles.clone())
    }

    fn step(&self) {
        // Recreate the registry and restore the exact owner on each turn.
        let ops = atoll_auth::registry().unwrap();
        assert!(
            ops.run_job_step(&self.store, |owner| {
                Ok(self
                    .auth
                    .job_context(owner)?
                    .with_service(self.profiles.clone()))
            })
            .unwrap()
        );
    }

    async fn scan(&self, ctx: &Context) -> Value {
        read(&self.ops, ctx, PREVIEW, json!({"profile":"demo"}))
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn read_only_preview_requires_both_grants_and_cannot_override_the_source() {
    let f = Fixture::new();
    let db = f.dir.path().join("atoll.redb");
    let file = f.dir.path().join("export.json");
    let before = blake3::hash(&fs::read(&db).unwrap());
    let original = fs::read(&file).unwrap();
    let plan = f.scan(&f.staff).await;
    assert_eq!(plan["summary"]["create"], 1);
    assert!(!plan.to_string().contains("First notice"));
    assert_eq!(fs::read(&file).unwrap(), original);
    export(&file, 99, "Unsupported");
    for input in [
        json!({"profile":"demo"}),
        json!({"profile":"demo","export":"other"}),
    ] {
        assert_eq!(
            read(&f.ops, &f.staff, PREVIEW, input)
                .await
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
    assert_eq!(blake3::hash(&fs::read(&db).unwrap()), before);
    for capabilities in [["content.read"], ["content.import"]] {
        let limited = f.agent(&capabilities).await;
        for op in [PREVIEW, APPLY, REPORT] {
            let input = match op {
                PREVIEW => json!({"profile":"demo"}),
                APPLY => plan["summary"].clone(),
                _ => json!({"result_ref":"invalid"}),
            };
            assert_eq!(
                read(&f.ops, &limited, op, input).await.unwrap_err().code,
                ErrorCode::Forbidden
            );
        }
    }
    let denials = read(
        &f.ops,
        &f.admin,
        "audit.query",
        json!({"operation":PREVIEW, "outcome":"denied"}),
    )
    .await
    .unwrap();
    assert_eq!(denials["items"].as_array().unwrap().len(), 2);
    assert_eq!(
        read(&f.ops, &f.other, PREVIEW, json!({"profile":"demo"}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    for name in [PREVIEW, APPLY, REPORT] {
        let descriptor = f.ops.descriptor(name).unwrap();
        assert_eq!(descriptor.capability, "content.import");
        assert_eq!(descriptor.supports_plan, name == APPLY);
        assert!(f.ops.mcp_allowed(name));
        assert_eq!(
            f.ops
                .descriptor_by_tool(&descriptor.tool_name())
                .unwrap()
                .name,
            name
        );
    }
}

#[tokio::test]
async fn staff_reviewed_job_resumes_and_publishes_only_a_scoped_draft_receipt() {
    let f = Fixture::new();
    let agent = f
        .agent(&["content.read", "content.import", "jobs.read"])
        .await;
    let scan = f.scan(&agent).await;
    let summary = scan["summary"].clone();
    let (plan, apply) = prepare(&f.ops, &agent, APPLY, summary.clone()).await;
    assert_eq!(plan.impact.approvals, ["Human confirmation"]);
    assert_eq!(plan.impact.changes, summary);
    for ctx in [
        agent.fresh(),
        agent.fresh().with_approval(&plan, &agent.principal),
    ] {
        assert_eq!(
            f.ops
                .dispatch(&ctx, APPLY, apply.clone())
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
    }
    confirmed(
        &f.ops,
        &f.staff,
        "plan.approve",
        json!({"plan_id":plan.plan_id,"digest":plan.digest}),
    )
    .await;
    let ctx = agent.fresh();
    let receipt = f.ops.dispatch(&ctx, APPLY, apply.clone()).await.unwrap();
    assert_eq!(f.ops.dispatch(&ctx, APPLY, apply).await.unwrap(), receipt);
    let status = || read(&f.ops, &agent, "job.get", receipt.clone());
    let before = f.cms.environments().unwrap();
    f.step();
    assert_eq!(status().await.unwrap()["progress"], 50);
    assert_eq!(f.scan(&agent).await, scan);
    f.step();
    let done = status().await.unwrap();
    assert_eq!(done["state"], "committed");
    let lookup = json!({"result_ref":done["result_ref"]});
    let report = read(&f.ops, &agent, REPORT, lookup.clone()).await.unwrap();
    assert_eq!(report["plan"], scan);
    assert_eq!(
        read(&f.ops, &f.other, REPORT, lookup)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let draft = f
        .cms
        .draft(serde_json::from_value(report["draft_id"].clone()).unwrap())
        .unwrap();
    assert_eq!(draft.environment, "dev");
    assert_eq!(draft.status, DraftStatus::Editing);
    assert_eq!(draft.agent, agent.principal.credential());
    assert_eq!(f.cms.environments().unwrap(), before);
    let event = &f.cms.mutation_history(1, None).unwrap().items[0];
    assert_eq!(event.reason, Reason::Plan(plan.plan_id));
    assert_eq!(event.delegation, agent.principal.credential());
    assert_eq!(
        event.approvals,
        [f.staff.principal.id.parse().unwrap()].into()
    );

    // A fresh job against an unchanged source reuses the original receipt.
    let unchanged = f.scan(&agent).await;
    assert_eq!(unchanged["summary"]["unchanged"], 1);
    let (review, call) = prepare(&f.ops, &agent, APPLY, unchanged["summary"].clone()).await;
    let approved = agent.fresh().with_approval(&review, &f.staff.principal);
    let retry = f.ops.dispatch(&approved, APPLY, call).await.unwrap();
    f.step();
    f.step();
    let repeated = read(&f.ops, &agent, "job.get", retry).await.unwrap();
    assert_eq!(repeated["result_ref"], done["result_ref"]);
    assert_eq!(f.cms.draft(draft.id).unwrap(), draft);
    assert_eq!(&f.cms.mutation_history(1, None).unwrap().items[0], event);
}

#[tokio::test]
async fn changed_source_or_revoked_approval_fails_before_any_draft_or_report() {
    let f = Fixture::new();
    let agent = f
        .agent(&["content.read", "content.import", "jobs.read"])
        .await;
    let scan = f.scan(&agent).await;
    let before = f.cms.mutation_history(10, None).unwrap().items;
    for revoke in [false, true] {
        let (plan, call) = prepare(&f.ops, &agent, APPLY, scan["summary"].clone()).await;
        let ctx = agent.fresh().with_approval(&plan, &f.staff.principal);
        let receipt = f.ops.dispatch(&ctx, APPLY, call).await.unwrap();
        f.step();
        let path = f.dir.path().join("export.json");
        if revoke {
            confirmed(&f.ops, &f.staff, "auth.logout", json!({})).await;
        } else {
            export(&path, 1, "Changed");
        }
        f.step();
        let job = read(&f.ops, &agent, "job.get", receipt).await.unwrap();
        assert_eq!(job["state"], "failed");
        assert!(job["result_ref"].is_null());
        assert_eq!(f.cms.mutation_history(10, None).unwrap().items, before);
        export(&path, 1, "First notice");
        assert_eq!(f.scan(&agent).await, scan);
    }
}
