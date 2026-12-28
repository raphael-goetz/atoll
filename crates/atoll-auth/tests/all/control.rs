//! A scoped MCP agent proposes a real production change. A second account
//! reviews it in a staff session before the agent can commit it.
#![cfg(test)]

use std::time::Duration;

use atoll_auth::{Authenticator, Scope, registry};
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_store::{Storage, Store};
use atoll_types::{ErrorCode, GroupId, NetworkId, OperationId, Timestamp, TokenId};
use serde_json::{Value, json};

fn staff(auth: &Authenticator, handle: &str, password: &str, scope: Option<Scope>) -> Context {
    let session = auth.login(handle, password, "test").unwrap();
    auth.context(
        auth.authenticate(&session.token, PrincipalKind::Staff, scope)
            .unwrap(),
    )
}

fn call(mode: Mode, input: Value) -> Call {
    Call {
        mode,
        input,
        plan_id: None,
    }
}

fn apply(plan: &Plan, input: Value) -> Call {
    Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    }
}

async fn plan(ops: &Registry, ctx: &Context, name: &str, input: &Value) -> Plan {
    let call = call(Mode::Plan, input.clone());
    let result = ops.dispatch(&ctx.fresh(), name, call).await.unwrap();
    serde_json::from_value(result).unwrap()
}

async fn confirmed(ops: &Registry, staff: &Context, name: &str, input: Value) -> Value {
    let plan = plan(ops, staff, name, &input).await;
    let ctx = staff.fresh().with_approval(&plan, &staff.principal);
    ops.dispatch(&ctx, name, apply(&plan, input)).await.unwrap()
}

async fn production(ops: &Registry, owner: &Context, store: &Store) -> (NetworkId, GroupId) {
    let change = |name: &'static str, input| confirmed(ops, owner, name, input);
    let capacity = json!({"cpu_millis":1000,"memory_mib":1024});
    let network = change("network.create", json!({"name":"test","budget":capacity})).await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    change(
        "environment.create",
        json!({"network_id":network,"name":"production"}),
    )
    .await;
    change(
        "node.register",
        json!({
            "network_id":network,"name":"local","credential_id":TokenId::generate(),
            "capacity":capacity,"ports":[{"first":27000,"last":27001}]
        }),
    )
    .await;
    let template = change(
        "template.create",
        json!({"network_id":network,"name":"hub"}),
    )
    .await;
    change(
        "template.publish",
        json!({
            "network_id":network, "template_id":template["id"],
            "manifest":{
                "runtime_digest":store.blobs().put(b"runtime").unwrap(),
                "configuration":store.blobs().put(b"config").unwrap(),
                "protocol":779,"distro":"lobby","capacity":{"players":20},
                "resources":{"steady":capacity,"startup":capacity}
            }
        }),
    )
    .await;
    let group = change(
        "group.create",
        json!({
            "network_id":network,"name":"hub","environment":"production","kind":"lobby",
            "template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":0}}
        }),
    )
    .await;
    (
        network,
        serde_json::from_value(group["id"].clone()).unwrap(),
    )
}

#[tokio::test]
async fn scoped_agent_can_change_production_only_after_staff_approves_each_exact_plan() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ops = registry().unwrap();
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let owner = staff(&auth, "owner", &password, None);
    let change = |name: &'static str, input| confirmed(&ops, &owner, name, input);
    let (network, group) = production(&ops, &owner, &store).await;
    let scope = Scope::Group(group);

    let password = OperationId::generate().to_string();
    let reviewer_id = change(
        "account.create",
        json!({
            "handle":"reviewer","display_name":"Reviewer","password":password
        }),
    )
    .await;
    change(
        "role.assign",
        json!({"account_id":reviewer_id,"role":"owner","scope":scope}),
    )
    .await;
    auth.reset_password("reviewer", &password).unwrap();
    let reviewer = staff(&auth, "reviewer", &password, Some(scope.clone()));

    let grants = ["network.scale", "network.read"];
    change(
        "agent.policy.set",
        json!({"scope":scope,"rules":{"allow":grants}}),
    )
    .await;
    let issued = change(
        "token.create",
        json!({
            "kind":"agent","label":"workflow","scope":scope,"capabilities":grants,
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(600)).unwrap()
        }),
    )
    .await;
    let secret = issued["token"].as_str().unwrap();
    assert!(
        auth.authenticate_agent(secret, Scope::Network(network))
            .is_err()
    );
    let agent = auth.context(auth.authenticate_agent(secret, scope.clone()).unwrap());
    assert!(!agent.principal.allows("network.write"));
    assert!(ops.mcp_allowed("group.scale"));
    assert!(!ops.mcp_allowed("plan.approve"));

    let input = json!({"network_id":network,"group_id":group,"replicas":1});
    let mut other = input.clone();
    other["group_id"] = json!(GroupId::generate());
    let scale = async |call| ops.dispatch(&agent.fresh(), "group.scale", call).await;
    let denied = scale(call(Mode::DryRun, other)).await.unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);

    let dry = scale(call(Mode::DryRun, input.clone())).await.unwrap();
    let proposal = plan(&ops, &agent, "group.scale", &input).await;
    assert_eq!(dry, json!(proposal.impact));
    assert_eq!(dry["approvals"], json!(["ops.production"]));
    assert_eq!(dry["changes"]["actions"][0]["action"], "start");
    let review = json!({"plan_id":proposal.plan_id,"digest":proposal.digest});
    let self_approval = ops
        .dispatch(
            &agent.fresh(),
            "plan.approve",
            call(Mode::Plan, review.clone()),
        )
        .await;
    assert_eq!(self_approval.unwrap_err().code, ErrorCode::Forbidden);
    let request = apply(&proposal, input.clone());
    let unapproved = scale(request.clone()).await.unwrap_err();
    assert_eq!(unapproved.code, ErrorCode::Forbidden);
    let instances = call(Mode::DryRun, json!({"network_id":network,"group_id":group}));
    assert_eq!(
        ops.dispatch(&agent.fresh(), "instance.list", instances.clone())
            .await
            .unwrap(),
        json!([])
    );

    confirmed(&ops, &reviewer, "plan.approve", review).await;
    let receipt = scale(request).await.unwrap();
    assert_eq!(receipt["policy"]["fixed"]["replicas"], 1);
    let placed = ops
        .dispatch(&agent.fresh(), "instance.list", instances)
        .await
        .unwrap();
    assert_eq!(placed[0]["id"], dry["changes"]["actions"][0]["id"]);
    let query = call(
        Mode::DryRun,
        json!({"operation":"group.scale","outcome":"success"}),
    );
    let audit = ops
        .dispatch(&owner.fresh(), "audit.query", query)
        .await
        .unwrap();
    let row = &audit["items"][0];
    assert_eq!(row["metadata"]["approved_by"], reviewer_id);
    assert_eq!(row["metadata"]["digest"], proposal.digest);
    assert_eq!(row["delegation"], issued["id"]);

    let target = json!({
        "network_id":network,"group_id":group,
        "instance_id":placed[0]["id"],"generation":placed[0]["generation"]
    });
    for (name, intent) in [("instance.drain", "drain"), ("instance.stop", "stop")] {
        let proposal = plan(&ops, &agent, name, &target).await;
        assert_eq!(proposal.impact.approvals, ["ops.production"]);
        let request = apply(&proposal, target.clone());
        let rejected = ops.dispatch(&agent.fresh(), name, request.clone()).await;
        assert_eq!(rejected.unwrap_err().code, ErrorCode::Forbidden);
        let view = ops
            .dispatch(
                &reviewer.fresh(),
                "plan.get",
                call(Mode::DryRun, json!({"plan_id":proposal.plan_id})),
            )
            .await
            .unwrap();
        assert_eq!(view["operation"], name);
        assert_eq!(view["digest"], proposal.digest);
        assert_eq!(view["impact"], json!(proposal.impact));
        let consent = json!({"plan_id":proposal.plan_id,"digest":view["digest"]});
        confirmed(&ops, &reviewer, "plan.approve", consent).await;
        let output = ops.dispatch(&agent.fresh(), name, request).await.unwrap();
        assert_eq!(output["intent"], intent);
    }

    change(
        "agent.policy.set",
        json!({"scope":scope,"rules":{"allow":["network.read"]}}),
    )
    .await;
    assert_eq!(
        scale(call(Mode::Plan, input)).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
}
