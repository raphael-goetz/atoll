//! A token proposes an installation. Only the person confirming it can
//! authorize a recipe to receive a verified round result.
#![cfg(test)]

use std::{collections::BTreeMap, time::Duration};

use atoll_auth::Scope;
use atoll_ops::{
    Call, Context, Mode, Plan, parts,
    uploads::{UploadKind, Uploads},
};
use atoll_store::Storage;
use atoll_types::{ErrorCode, NetworkId, Timestamp};
use serde_json::{Value, json};

use super::registry::{Fixture, apply_call, staff};

fn upload(f: &Fixture, agent: &Context) -> Value {
    let manifest = br#"
        format = 1
        id = "demo.results"
        version = "1.0.0"
        host = "^1"
        rights = ["players.read", "messages.send"]
        [[provide]]
        kind = "recipe"
        id = "demo.greeting"
        file = "greeting.json"
    "#;
    let recipe = br#"{
        "version":1,"on":{"event":"atoll.round.confirmed","version":1},
        "inputs":{},"outputs":{},"connections":[],
        "steps":[{"id":"show","uses":"atoll.notify","constants":{"message":"Good round!"}}]
    }"#;
    let bytes = parts::encode_folder(&BTreeMap::from([
        ("part.toml".into(), manifest.to_vec()),
        ("greeting.json".into(), recipe.to_vec()),
    ]))
    .unwrap();
    let receipt = Uploads::default()
        .receive(
            &f.store,
            &agent.principal,
            UploadKind::Part,
            None,
            bytes.as_slice(),
        )
        .unwrap();
    json!({"upload":receipt.upload.unwrap()})
}

async fn confirm(f: &Fixture, agent: &Context, reviewer: &Context) -> (Context, Call) {
    let input = upload(f, agent);
    let proposal = f
        .registry
        .dispatch(
            &agent.fresh(),
            "part.install",
            Call {
                input: input.clone(),
                mode: Mode::Plan,
                plan_id: None,
            },
        )
        .await
        .unwrap();
    let apply = agent
        .fresh()
        .with_approval_token(proposal["approval_token"].as_str().unwrap());
    let plan: Plan = serde_json::from_value(proposal).unwrap();
    let approve = json!({"plan_id": plan.plan_id, "digest": plan.digest});
    assert_eq!(
        f.plan(agent, "plan.approve", &approve)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    f.change(reviewer, "plan.approve", approve).await.unwrap();
    (apply, apply_call(&plan, input))
}

#[tokio::test]
async fn agent_installs_only_with_live_staff_grants_and_cannot_keep_a_revoked_right() {
    let f = Fixture::new();
    let network = NetworkId::generate();
    let scope = Scope::Network(network);
    let (reviewer_id, password) = f.account("installer").await;
    let role = |role: &str, remove: bool| json!({"account_id":reviewer_id,"role":role,"scope":scope,"remove":remove});
    for grant in ["admin", "owner"] {
        f.change(&f.owner, "role.assign", role(grant, false))
            .await
            .unwrap();
    }
    let reviewer = staff(&f.auth, "installer", &password, Some(scope.clone()));
    let issued = f
        .change(
            &f.owner,
            "token.create",
            json!({
                "kind":"agent","label":"workflow","scope":scope,
                "capabilities":["parts.read","parts.manage","plans.read","messages.send"],
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(3600)).unwrap()
            }),
        )
        .await
        .unwrap();
    let agent = f
        .auth
        .context(
            f.auth
                .authenticate_agent(issued["token"].as_str().unwrap(), scope.clone())
                .unwrap(),
        )
        .with_agent_surface("mcp");
    assert!(!agent.principal.allows("players.read"));
    let (apply, call) = confirm(&f, &agent, &reviewer).await;
    f.change(&f.owner, "role.assign", role("owner", true))
        .await
        .unwrap();
    assert!(reviewer.principal.allows("parts.manage"));
    assert!(!reviewer.principal.allows("players.read"));
    let error = f
        .registry
        .dispatch(&apply, "part.install", call)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let list = f
        .registry
        .dispatch(&agent.fresh(), "part.list", Call::default())
        .await
        .unwrap();
    assert_eq!(list["items"], json!([]));

    f.change(&f.owner, "role.assign", role("owner", false))
        .await
        .unwrap();
    let (apply, call) = confirm(&f, &agent, &reviewer).await;
    f.registry
        .dispatch(&apply, "part.install", call)
        .await
        .unwrap();
    let list = f
        .registry
        .dispatch(&agent.fresh(), "part.list", Call::default())
        .await
        .unwrap();
    assert_eq!(list["items"][0]["id"], "demo.results");
    let generation = list["generation"].as_u64().unwrap();
    let allowed = |right: &str| {
        f.store
            .write(|tx| {
                Ok(
                    parts::authorize(&agent, tx, network, generation, "demo.results", right)
                        .is_ok(),
                )
            })
            .unwrap()
    };
    assert!(allowed("players.read"));
    assert!(!agent.principal.allows("players.read"));
    assert!(!allowed("events.publish"));
    f.change(&reviewer, "auth.logout", json!({})).await.unwrap();
    assert!(allowed("players.read"));
    f.change(&f.owner, "role.assign", role("owner", true))
        .await
        .unwrap();
    assert!(!allowed("players.read"));
    assert!(allowed("messages.send"));

    // A different operator can switch the part off, but cannot take over
    // the installation's grants through a routine toggle.
    let (operator_id, password) = f.account("operator").await;
    f.change(
        &f.owner,
        "role.assign",
        json!({
            "account_id":operator_id,"role":"owner","scope":scope
        }),
    )
    .await
    .unwrap();
    let operator = staff(&f.auth, "operator", &password, Some(scope));
    let target = json!({"id":"demo.results"});
    f.change(&operator, "part.disable", target.clone())
        .await
        .unwrap();
    assert_eq!(
        f.change(&operator, "part.enable", target)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert!(
        parts::active(&f.store, network)
            .unwrap()
            .part("demo.results")
            .is_none()
    );
}
