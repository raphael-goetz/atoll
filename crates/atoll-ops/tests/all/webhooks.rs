//! Webhook lifecycle through the same dispatch, confirmation, audit and
//! one-time receipt paths used by the control host.
#![cfg(test)]

use atoll_auth::Authenticator;
use atoll_ops::{Authority, Call, Context, Mode, Plan, Principal, PrincipalKind, Registry};
use atoll_store::{Store, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, TokenId};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

struct Live;

impl Authority for Live {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Host {
    registry: Registry,
    auth: Authenticator,
    scope: String,
    dir: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        Self {
            registry: atoll_auth::registry().unwrap(),
            auth: Authenticator::new(store),
            scope: format!("network:{}", NetworkId::generate()),
            dir,
        }
    }

    fn client(&self, kind: PrincipalKind, grants: &[&str]) -> Context {
        let mut principal =
            Principal::new(AccountId::generate().to_string(), grants.iter().copied())
                .authenticated(kind, TokenId::generate(), Live);
        principal.scope.clone_from(&self.scope);
        self.auth.context(principal)
    }

    fn owner(&self) -> Context {
        self.client(
            PrincipalKind::Staff,
            &[
                "webhooks.read",
                "webhooks.manage",
                "webhooks.private",
                "ops.production",
            ],
        )
    }

    async fn inspect(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        self.registry
            .dispatch(
                &ctx.fresh(),
                op,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    async fn plan(&self, ctx: &Context, op: &str, input: Value) -> Result<(Plan, Call), ApiError> {
        let request = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let plan: Plan =
            serde_json::from_value(self.registry.dispatch(&ctx.fresh(), op, request).await?)
                .unwrap();
        let apply = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(plan.plan_id),
        };
        Ok((plan, apply))
    }

    async fn change(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        let (plan, apply) = self.plan(ctx, op, input).await?;
        let confirmed = ctx.fresh().with_approval(&plan, &ctx.principal);
        self.registry.dispatch(&confirmed, op, apply).await
    }

    async fn issue_once(&self, ctx: &Context, op: &str, input: Value) -> Value {
        let (plan, apply) = self.plan(ctx, op, input).await.unwrap();
        let confirmed = ctx.fresh().with_approval(&plan, &ctx.principal);
        let result = self
            .registry
            .dispatch(&confirmed, op, apply.clone())
            .await
            .unwrap();
        assert!(result["secret"].is_string());
        rejected(
            self.registry.dispatch(&confirmed, op, apply).await,
            ErrorCode::Conflict,
        );
        result
    }
}

fn rejected(result: Result<Value, ApiError>, expected: ErrorCode) {
    // An unexpected success might contain a one-time credential.
    assert_eq!(result.err().map(|error| error.code), Some(expected));
}

fn create() -> Value {
    json!({
        "url":"https://receiver.invalid/events", "description":"Release notifications",
        "events":["webhook.test"], "environments":[],
        "allow_private":false, "development_http":false,
    })
}

#[tokio::test]
async fn discovery_and_dispatch_require_exact_grants_and_mcp_never_issues_keys() {
    let host = Host::new();
    let unprivileged = host.client(PrincipalKind::Staff, &["system.read"]);
    for (capability, names) in [
        ("webhooks.read", &["list", "get", "history"][..]),
        (
            "webhooks.manage",
            &[
                "create", "update", "disable", "resume", "delete", "rotate", "test",
            ],
        ),
        ("webhooks.replay", &["replay", "replay_failed"]),
    ] {
        let authorized = host.client(PrincipalKind::Staff, &[capability]);
        for suffix in names {
            let name = format!("webhook.{suffix}");
            assert!(
                host.registry
                    .descriptors(&authorized.principal)
                    .any(|d| d.name == name)
            );
            assert!(
                !host
                    .registry
                    .descriptors(&unprivileged.principal)
                    .any(|d| d.name == name)
            );
            assert_eq!(
                host.registry.mcp_allowed(&name),
                !matches!(*suffix, "create" | "rotate")
            );
            // Deliberately invalid input also proves authorization precedes decoding.
            rejected(
                host.inspect(&unprivileged, &name, Value::Null).await,
                ErrorCode::Forbidden,
            );
        }
    }
    let agent = host.client(PrincipalKind::Agent, &["webhooks.manage"]);
    rejected(
        host.change(&agent, "webhook.create", create()).await,
        ErrorCode::Forbidden,
    );
    let created = host
        .change(&host.owner(), "webhook.create", create())
        .await
        .unwrap();
    rejected(
        host.change(&agent, "webhook.rotate", json!({"id":created["id"]}))
            .await,
        ErrorCode::Forbidden,
    );
}

#[tokio::test]
async fn credential_retries_conflict_and_no_key_reaches_reads_audit_or_database() {
    let host = Host::new();
    let owner = host.owner();
    let created = host.issue_once(&owner, "webhook.create", create()).await;
    let target = json!({"id":created["id"]});
    let rotated = host
        .issue_once(&owner, "webhook.rotate", target.clone())
        .await;
    assert_eq!(created["id"], rotated["id"]);
    assert!(created["secret"] != rotated["secret"]);
    assert!(rotated["overlap_until"].is_string());
    rejected(
        host.change(&owner, "webhook.rotate", target.clone()).await,
        ErrorCode::Conflict,
    );

    let view = host
        .inspect(&owner, "webhook.get", target.clone())
        .await
        .unwrap();
    assert_eq!(view["overlap_until"], rotated["overlap_until"]);
    assert!(view.get("secret").is_none());
    let list = host
        .inspect(&owner, "webhook.list", json!({}))
        .await
        .unwrap();
    let history = host
        .inspect(&owner, "webhook.history", target)
        .await
        .unwrap();
    let mut auditor = host.client(PrincipalKind::Staff, &["audit.export"]);
    auditor.principal.scope = "local".into();
    let audit = host
        .inspect(&auditor, "audit.export", json!({}))
        .await
        .unwrap();
    for op in ["webhook.create", "webhook.rotate"] {
        let successes = audit["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["operation"] == op && row["outcome"] == "success")
            .count();
        assert_eq!(successes, 1);
    }
    let visible = json!([view, list, history, audit]).to_string();
    let database = std::fs::read(host.dir.path().join("atoll.redb")).unwrap();
    for issued in [created, rotated] {
        let encoded = issued["secret"].as_str().unwrap();
        assert!(!visible.contains(encoded));
        let raw = URL_SAFE_NO_PAD.decode(encoded).unwrap();
        assert_eq!(raw.len(), 32);
        let serialized = serde_json::to_vec(&raw).unwrap();
        for bytes in [encoded.as_bytes(), raw.as_slice(), serialized.as_slice()] {
            assert!(!database.windows(bytes.len()).any(|window| window == bytes));
        }
    }
}

#[tokio::test]
async fn lifecycle_is_scope_bound_and_delete_requires_confirmation() {
    let host = Host::new();
    let owner = host.owner();
    let created = host
        .change(&owner, "webhook.create", create())
        .await
        .unwrap();
    let target = json!({"id":created["id"]});
    let mut other = owner.fresh();
    other.principal.scope = format!("network:{}", NetworkId::generate());
    assert_eq!(
        host.inspect(&other, "webhook.list", json!({}))
            .await
            .unwrap(),
        json!([])
    );
    for op in [
        "webhook.get",
        "webhook.history",
        "webhook.disable",
        "webhook.test",
    ] {
        rejected(
            host.inspect(&other, op, target.clone()).await,
            ErrorCode::NotFound,
        );
    }

    let update = json!({
        "id":created["id"], "url":"https://receiver.invalid/changed",
        "description":"Development", "events":["kraken.release.published"], "environments":["dev"],
    });
    host.change(&owner, "webhook.update", update.clone())
        .await
        .unwrap();
    let view = host
        .inspect(&owner, "webhook.get", target.clone())
        .await
        .unwrap();
    for field in ["description", "events", "environments"] {
        assert_eq!(view[field], update[field]);
    }
    assert_eq!(view["url"], "https://receiver.invalid/…");
    assert_eq!(view["owner"], owner.principal.id);
    assert_eq!(view["state"], "active");
    let list = host
        .inspect(&owner, "webhook.list", json!({}))
        .await
        .unwrap();
    assert_eq!(list[0]["id"], created["id"]);
    host.change(&owner, "webhook.test", target.clone())
        .await
        .unwrap();
    for (op, state) in [
        ("webhook.disable", "disabled"),
        ("webhook.resume", "active"),
    ] {
        host.change(&owner, op, target.clone()).await.unwrap();
        let view = host
            .inspect(&owner, "webhook.get", target.clone())
            .await
            .unwrap();
        assert_eq!(view["state"], state);
    }
    let (plan, apply) = host
        .plan(&owner, "webhook.delete", target.clone())
        .await
        .unwrap();
    rejected(
        host.registry
            .dispatch(&owner.fresh(), "webhook.delete", apply.clone())
            .await,
        ErrorCode::Forbidden,
    );
    let confirmed = owner.fresh().with_approval(&plan, &owner.principal);
    host.registry
        .dispatch(&confirmed, "webhook.delete", apply)
        .await
        .unwrap();
    rejected(
        host.inspect(&owner, "webhook.get", target).await,
        ErrorCode::NotFound,
    );
}

#[tokio::test]
async fn private_allowance_is_reserved_to_owner_sessions_and_cannot_be_added_by_update() {
    let host = Host::new();
    let mut local = host.client(PrincipalKind::Staff, &["auth.admin"]);
    local.principal.scope = "local".into();
    let roles = host.inspect(&local, "role.list", json!({})).await.unwrap();
    let private_roles = roles
        .as_array()
        .unwrap()
        .iter()
        .filter(|role| {
            role["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|grant| grant == "webhooks.private")
        })
        .map(|role| role["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(private_roles, ["owner"]);
    rejected(
        host.inspect(
            &local,
            "role.create",
            json!({
                "name":"hooks","capabilities":["webhooks.private"]
            }),
        )
        .await,
        ErrorCode::InvalidInput,
    );

    let manager = host.client(PrincipalKind::Staff, &["webhooks.manage"]);
    let token = host.client(PrincipalKind::Api, &["webhooks.manage", "webhooks.private"]);
    let mut private = create();
    private["url"] = json!("https://localhost/send");
    private["allow_private"] = json!(true);
    for caller in [&manager, &token] {
        rejected(
            host.change(caller, "webhook.create", private.clone()).await,
            ErrorCode::Forbidden,
        );
    }
    let owner = host.owner();
    let allowed = host
        .change(&owner, "webhook.create", private.clone())
        .await
        .unwrap();
    let mut update = json!({
        "id":allowed["id"], "url":"https://localhost/changed",
        "description":"Local", "events":["webhook.test"], "environments":[],
    });
    rejected(
        host.change(&manager, "webhook.update", update.clone())
            .await,
        ErrorCode::Forbidden,
    );
    // In another scope the same destination does not exist.
    let mut outside = manager.fresh();
    outside.principal.scope = format!("network:{}", NetworkId::generate());
    rejected(
        host.change(&outside, "webhook.update", update.clone())
            .await,
        ErrorCode::NotFound,
    );
    host.change(&owner, "webhook.update", update.clone())
        .await
        .unwrap();
    let public = host
        .change(&manager, "webhook.create", create())
        .await
        .unwrap();
    update["id"] = public["id"].clone();
    rejected(
        host.change(&owner, "webhook.update", update.clone()).await,
        ErrorCode::InvalidInput,
    );
    update["allow_private"] = json!(true);
    rejected(
        host.change(&owner, "webhook.update", update).await,
        ErrorCode::InvalidInput,
    );
}
