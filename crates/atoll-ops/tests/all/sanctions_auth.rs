//! A delegated proposal, staff confirmation and independent reversal against live auth.
#![cfg(test)]

use std::time::Duration;

use atoll_auth::{Authenticator, Scope, players::Subject};
use atoll_moderation::decisions::{NetworkPolicy, RoleLimits, configure};
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_store::{Storage, Store};
use atoll_types::{
    ApiError, CaseId, ErrorCode, InstanceId, NetworkId, OperationId, Timestamp,
    moderation::Explanation,
    players::{Destination, PlayerRef, Profile},
};
use serde_json::{Value, json};

async fn plan(
    registry: &Registry,
    actor: &Context,
    operation: &str,
    input: &Value,
) -> Result<Plan, ApiError> {
    let call = Call {
        mode: Mode::Plan,
        input: input.clone(),
        plan_id: None,
    };
    Ok(serde_json::from_value(registry.dispatch(&actor.fresh(), operation, call).await?).unwrap())
}

fn apply(plan: &Plan, input: Value) -> Call {
    Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    }
}

async fn confirmed(
    registry: &Registry,
    actor: &Context,
    operation: &str,
    input: Value,
) -> Result<Value, ApiError> {
    let plan = plan(registry, actor, operation, &input).await?;
    let approved = actor.fresh().with_approval(&plan, &actor.principal);
    registry
        .dispatch(&approved, operation, apply(&plan, input))
        .await
}

async fn read(registry: &Registry, actor: &Context, operation: &str, input: Value) -> Value {
    registry
        .dispatch(
            &actor.fresh(),
            operation,
            Call {
                input,
                ..Call::default()
            },
        )
        .await
        .unwrap()
}

async fn moderator(
    registry: &Registry,
    auth: &Authenticator,
    owner: &Context,
    scope: &Scope,
    handle: &str,
) -> Context {
    let password = OperationId::generate().to_string();
    let id = confirmed(
        registry,
        owner,
        "account.create",
        json!({"handle":handle, "display_name":"Staff", "password":password}),
    )
    .await
    .unwrap();
    confirmed(
        registry,
        owner,
        "role.assign",
        json!({"account_id":id, "scope":scope, "role":"moderator"}),
    )
    .await
    .unwrap();
    auth.reset_password(handle, &password).unwrap();
    let session = auth.login(handle, &password, "fixture").unwrap();
    auth.context(
        auth.authenticate(&session.token, PrincipalKind::Staff, Some(scope.clone()))
            .unwrap(),
    )
}

#[tokio::test]
async fn delegated_issue_requires_human_consent_and_an_independent_reversal() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let registry = atoll_auth::registry().unwrap();
    let network = NetworkId::generate();
    let scope = Scope::Network(network);
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "fixture").unwrap();
    let staff = |scope| {
        auth.context(
            auth.authenticate(&session.token, PrincipalKind::Staff, scope)
                .unwrap(),
        )
    };
    let admin = staff(None);
    let delegator = staff(Some(scope.clone()));
    let issuer = moderator(&registry, &auth, &admin, &scope, "issuer").await;
    let reviewer = moderator(&registry, &auth, &admin, &scope, "reviewer").await;
    let policy = NetworkPolicy {
        staff: [&delegator, &issuer, &reviewer]
            .into_iter()
            .map(|ctx| {
                (
                    ctx.principal.id.parse().unwrap(),
                    RoleLimits::network(1, 3600),
                )
            })
            .collect(),
        bindings: Default::default(),
    };
    store
        .write(|tx| Ok(configure(tx, network, &policy, 0)?))
        .unwrap();

    let raw: u128 = OperationId::generate().into_ulid().into();
    let player = format!("{raw:032x}").parse().unwrap();
    let login = auth
        .player_login(
            Subject { network, player },
            Profile {
                name: "Synthetic".into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "lobby".into(),
            },
        )
        .unwrap();
    let subject: PlayerRef = auth
        .player_context(&login)
        .unwrap()
        .principal
        .id
        .parse()
        .unwrap();
    let delegation = confirmed(
        &registry,
        &admin,
        "token.create",
        json!({
            "kind":"agent", "label":"proposal", "scope":scope,
            "capabilities":["plans.read","moderation.sanction"],
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(3600)).unwrap()
        }),
    )
    .await
    .unwrap();
    let agent = auth.context(
        auth.authenticate_agent(delegation["token"].as_str().unwrap(), scope)
            .unwrap(),
    );
    let opened = confirmed(
        &registry,
        &issuer,
        "moderation.case.open",
        json!({"subject":subject, "reason":"Staff report"}),
    )
    .await
    .unwrap();
    let case: CaseId = serde_json::from_value(opened["case_id"].clone()).unwrap();
    let now = Timestamp::now();
    let reason = OperationId::generate().to_string();
    let message = "Access temporarily suspended";
    let input = json!({
        "subject":subject, "case_id":case, "expected_revision":0,
        "kind":"ban", "scope":"network", "reason":reason, "starts_at":now,
        "expires_at":now.checked_add(Duration::from_secs(300)).unwrap(),
        "explanation":Explanation::plain(message)
    });
    let proposal = plan(&registry, &agent, "sanction.issue", &input)
        .await
        .unwrap();
    let lookup = json!({"plan_id":proposal.plan_id});
    let pending = read(&registry, &issuer, "plan.get", lookup.clone()).await;
    assert_eq!(pending["approval"], "pending");
    assert_eq!(pending["digest"], proposal.digest);
    let issue = apply(&proposal, input);
    for unauthorized in [
        agent.fresh(),
        agent.fresh().with_approval(&proposal, &agent.principal),
    ] {
        let error = registry
            .dispatch(&unauthorized, "sanction.issue", issue.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
    let review = json!({"plan_id":proposal.plan_id, "digest":proposal.digest});
    let error = confirmed(&registry, &agent, "plan.approve", review.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    confirmed(&registry, &issuer, "plan.approve", review)
        .await
        .unwrap();
    assert_eq!(
        read(&registry, &agent, "plan.get", lookup).await["approval"],
        "confirmed"
    );
    let request = agent.fresh();
    let issued = registry
        .dispatch(&request, "sanction.issue", issue.clone())
        .await
        .unwrap();
    assert_eq!(issued["revision"], 1);
    assert_eq!(
        registry
            .dispatch(&request, "sanction.issue", issue)
            .await
            .unwrap(),
        issued
    );
    let rows = read(
        &registry,
        &admin,
        "audit.query",
        json!({"operation":"sanction.issue", "outcome":"success"}),
    )
    .await;
    assert_eq!(rows["items"].as_array().unwrap().len(), 1);
    let row = &rows["items"][0];
    assert_eq!(row["actor"], delegator.principal.id);
    assert_eq!(row["delegation"], delegation["id"]);
    assert_eq!(row["request_id"], json!(request.request_id));
    assert_eq!(row["metadata"]["approved_by"], issuer.principal.id);
    assert_eq!(row["metadata"]["digest"], proposal.digest);
    let audit = rows.to_string();
    assert!(!audit.contains(&reason));
    assert!(!audit.contains(message));
    assert!(!audit.contains(&player.to_string()));

    // Both successful and denied searches leave the same opaque case target.
    let search = json!({"case_id":proposal.impact.changes["proposal"]["case_id"]});
    let found = read(&registry, &issuer, "sanction.search", search.clone()).await;
    assert_eq!(found["items"][0]["original"]["id"], issued["id"]);
    let query = Call {
        input: search.clone(),
        ..Call::default()
    };
    let denied = registry
        .dispatch(&agent.fresh(), "sanction.search", query)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    let rows = read(
        &registry,
        &admin,
        "audit.query",
        json!({"operation":"sanction.search"}),
    )
    .await;
    let events = rows["items"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["outcome"], "denied");
    assert_eq!(events[1]["outcome"], "success");
    assert_eq!(events[0]["target"], events[1]["target"]);
    assert_eq!(events[0]["target"].as_str().unwrap().len(), 64);
    assert!(
        !rows
            .to_string()
            .contains(search["case_id"].as_str().unwrap())
    );
    assert!(!rows.to_string().contains(&reason));

    let input = json!({
        "subject":subject, "id":issued["id"], "expected_revision":1,
        "reason":"Review complete"
    });
    let reversal = plan(&registry, &delegator, "sanction.revoke", &input)
        .await
        .unwrap();
    let revoke = apply(&reversal, input);
    let review = json!({"plan_id":reversal.plan_id, "digest":reversal.digest});
    let error = confirmed(&registry, &issuer, "plan.approve", review)
        .await
        .unwrap_err();
    assert!(matches!(
        error.code,
        ErrorCode::Forbidden | ErrorCode::NotFound
    ));
    // The delegator is an owner here, who may take back a decision of their
    // own. `moderation_team` covers that. Whoever confirmed it still may not.
    let attempt = delegator
        .fresh()
        .with_approval(&reversal, &issuer.principal);
    let error = registry
        .dispatch(&attempt, "sanction.revoke", revoke.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let approved = delegator
        .fresh()
        .with_approval(&reversal, &reviewer.principal);
    let revoked = registry
        .dispatch(&approved, "sanction.revoke", revoke)
        .await
        .unwrap();
    assert_eq!(revoked["revision"], 2);
    let rows = read(
        &registry,
        &admin,
        "audit.query",
        json!({"operation":"sanction.revoke", "outcome":"success"}),
    )
    .await;
    assert_eq!(rows["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        rows["items"][0]["metadata"]["approved_by"],
        reviewer.principal.id
    );
}
