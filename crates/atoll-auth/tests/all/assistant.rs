//! Tern is reachable through the built-in roles alone: nothing here grants a
//! capability by hand, so a role table that forgets the assistant fails.
#![cfg(test)]

use atoll_auth::{Authenticator, Scope, registry};
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_store::Store;
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, OperationId};
use serde_json::{Value, json};

async fn change(registry: &Registry, ctx: &Context, name: &str, input: Value) -> Value {
    let mut call = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan = serde_json::from_value(
        registry
            .dispatch(&ctx.fresh(), name, call.clone())
            .await
            .unwrap(),
    )
    .unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    registry
        .dispatch(
            &ctx.fresh().with_approval(&plan, &ctx.principal),
            name,
            call,
        )
        .await
        .unwrap()
}

async fn call(
    registry: &Registry,
    ctx: &Context,
    name: &str,
    mode: Mode,
) -> Result<Value, ApiError> {
    let call = Call {
        input: json!({}),
        mode,
        plan_id: None,
    };
    registry.dispatch(&ctx.fresh(), name, call).await
}

#[tokio::test]
async fn built_in_roles_decide_who_may_use_and_configure_tern() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Authenticator::new(Store::open(dir.path()).unwrap());
    let registry = registry().unwrap();
    let network = NetworkId::generate();
    let scope = Scope::Network(network);
    let sign_in = |handle: &str, password: &str, scope: Option<Scope>| {
        let session = auth.login(handle, password, "test").unwrap();
        let principal = auth
            .authenticate(&session.token, PrincipalKind::Staff, scope)
            .unwrap();
        auth.context(principal)
    };

    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    // Account administration is installation-wide; Tern runs in a network.
    let global = sign_in("owner", &password, None);
    let owner = sign_in("owner", &password, Some(scope.clone()));

    // The bootstrap owner works with the assistant in a selected network.
    call(&registry, &owner, "assistant.status", Mode::DryRun)
        .await
        .expect("owner may inspect Tern");
    call(&registry, &owner, "assistant.configure", Mode::Plan)
        .await
        .expect("owner may configure Tern");

    let mut staff = Vec::new();
    for role in ["viewer", "builder", "developer", "admin"] {
        let password = OperationId::generate().to_string();
        let id: AccountId = serde_json::from_value(
            change(
                &registry,
                &global,
                "account.create",
                json!({"handle": role, "display_name": role, "password": password}),
            )
            .await,
        )
        .unwrap();
        auth.reset_password(role, &password).unwrap();
        change(
            &registry,
            &global,
            "role.assign",
            json!({"account_id": id, "scope": scope, "role": role}),
        )
        .await;
        staff.push((role, sign_in(role, &password, Some(scope.clone()))));
    }

    for (role, ctx) in &staff {
        let status = call(&registry, ctx, "assistant.status", Mode::DryRun).await;
        let configure = call(&registry, ctx, "assistant.configure", Mode::Plan).await;
        let may_use = *role != "viewer";
        let may_manage = *role == "admin";
        match status {
            Ok(_) => assert!(may_use, "{role} must not use Tern"),
            Err(e) => assert!(!may_use && e.code == ErrorCode::Forbidden, "{role}: {e:?}"),
        }
        match configure {
            Ok(_) => assert!(may_manage, "{role} must not configure Tern"),
            Err(e) => assert!(
                !may_manage && e.code == ErrorCode::Forbidden,
                "{role}: {e:?}"
            ),
        }
    }

    // A loopback or private provider is reserved to an owner of the whole
    // installation: neither a network admin nor a network's owner may save one.
    let password = OperationId::generate().to_string();
    let id = change(
        &registry,
        &global,
        "account.create",
        json!({"handle": "localowner", "display_name": "Local", "password": password}),
    )
    .await;
    change(
        &registry,
        &global,
        "role.assign",
        json!({"account_id": id, "scope": scope, "role": "owner"}),
    )
    .await;
    auth.reset_password("localowner", &password).unwrap();
    staff.push(("owner", sign_in("localowner", &password, Some(scope))));
    let private =
        json!({"provider": {"kind": "local", "endpoint": "http://127.0.0.1:9/v1", "model": "m"}});
    let plan = async |ctx: &Context| {
        registry
            .dispatch(
                &ctx.fresh(),
                "assistant.configure",
                Call {
                    input: private.clone(),
                    mode: Mode::Plan,
                    plan_id: None,
                },
            )
            .await
    };
    for (role, ctx) in &staff {
        if matches!(*role, "admin" | "owner") {
            let refused = plan(ctx).await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::Forbidden, "{role}");
        }
    }
    plan(&owner)
        .await
        .expect("the installation's owner may use a private address");
}
