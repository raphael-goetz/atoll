//! A delegated MCP client proposes changes. Only staff can release them.
#![cfg(test)]

use std::{sync::Arc, time::Duration};

use atoll_auth::{Authenticator, Scope, registry};
use atoll_kraken::{
    Kraken,
    builtin::{BindingCatalog, MESSAGE, VERSION},
    distribution::{ConsumerKind, EntryRule, Grant},
};
use atoll_mcp::OperationServer;
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_store::Store;
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId, OperationId, ReleaseId, Timestamp};
use rmcp::{RoleClient, ServiceExt, model::CallToolRequestParams, service::RunningService};
use serde_json::{Value, json};

type Client = RunningService<RoleClient, ()>;

async fn tool(client: &Client, name: &'static str, args: Value) -> Result<Value, ApiError> {
    let request =
        CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone());
    let result = client.call_tool(request).await.unwrap();
    if result.is_error == Some(true) {
        Err(result.into_typed().unwrap())
    } else {
        Ok(result.structured_content.unwrap())
    }
}

async fn edit(client: &Client, name: &'static str, mut input: Value) -> Value {
    let impact = tool(client, name, input.clone()).await.unwrap();
    input["mode"] = json!("plan");
    let plan = tool(client, name, input.clone()).await.unwrap();
    assert_eq!(plan["impact"], impact);
    input["mode"] = json!("apply");
    input["plan_id"] = plan["plan_id"].clone();
    // Applying without the plan's approval token never commits.
    let denied = tool(client, name, input.clone()).await.unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    input["approval_token"] = plan["approval_token"].clone();
    let receipt = tool(client, name, input.clone()).await.unwrap();
    // Both calls must return the same committed edit, even after its version advanced.
    assert_eq!(tool(client, name, input).await.unwrap(), receipt);
    receipt
}

async fn plan_change(ops: &Registry, staff: &Context, name: &str, input: Value) -> (Plan, Call) {
    let call = Call {
        input: input.clone(),
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan =
        serde_json::from_value(ops.dispatch(&staff.fresh(), name, call).await.unwrap()).unwrap();
    let apply = Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    };
    (plan, apply)
}

async fn staff_change(ops: &Registry, staff: &Context, name: &str, input: Value) -> Value {
    let (plan, apply) = plan_change(ops, staff, name, input).await;
    if name.starts_with("kraken.") {
        // Development has a content review gate, with no production confirmation.
        assert!(plan.impact.approvals.is_empty());
    }
    let confirmed = staff.fresh().with_approval(&plan, &staff.principal);
    ops.dispatch(&confirmed, name, apply).await.unwrap()
}

async fn production_change(ops: &Registry, staff: &Context, name: &str, input: Value) -> Value {
    let (plan, apply) = plan_change(ops, staff, name, input).await;
    assert!(plan.impact.approvals.iter().any(|g| g == "ops.production"));
    let wrong = staff
        .fresh()
        .with_confirmation(plan.plan_id, "wrong", &staff.principal);
    for rejected in [staff.fresh(), wrong] {
        let denied = ops
            .dispatch(&rejected, name, apply.clone())
            .await
            .unwrap_err();
        assert_eq!(denied.code, ErrorCode::Forbidden);
    }
    let confirmed = staff.fresh().with_approval(&plan, &staff.principal);
    ops.dispatch(&confirmed, name, apply).await.unwrap()
}

async fn identities(
    ops: &Registry,
    auth: &Authenticator,
    scope: Scope,
) -> (Context, Context, Context) {
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "test").unwrap();
    let owner = |scope| {
        auth.context(
            auth.authenticate(&session.token, PrincipalKind::Staff, scope)
                .unwrap(),
        )
    };
    let global = owner(None);
    let password = OperationId::generate().to_string();
    let reviewer = staff_change(
        ops,
        &global,
        "account.create",
        json!({
            "handle":"reviewer", "display_name":"Reviewer", "password":password
        }),
    )
    .await;
    staff_change(
        ops,
        &global,
        "role.assign",
        json!({
            "account_id":reviewer, "role":"owner", "scope":scope
        }),
    )
    .await;
    auth.reset_password("reviewer", &password).unwrap();
    let session = auth.login("reviewer", &password, "test").unwrap();
    let reviewer = auth.context(
        auth.authenticate(&session.token, PrincipalKind::Staff, Some(scope.clone()))
            .unwrap(),
    );
    // Delegate review and publication grants too, so denials exercise the
    // domain gate even when all operation capabilities are present.
    let issued = staff_change(
        ops,
        &global,
        "token.create",
        json!({
            "kind":"agent", "label":"translations", "scope":scope,
            "capabilities":["content.read","cms.write","cms.review","content.publish"],
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(600)).unwrap()
        }),
    )
    .await;
    let agent = auth.context(
        auth.authenticate_agent(issued["token"].as_str().unwrap(), scope.clone())
            .unwrap(),
    );
    assert!(agent.principal.allows("cms.review"));
    assert!(agent.principal.allows("content.publish"));
    (agent, owner(Some(scope)), reviewer)
}

async fn search_pages(client: &Client) {
    let mut args = json!({"input":{"schema":MESSAGE,"text":"Hello","limit":1}});
    let first = tool(client, "kraken_entry_search", args.clone())
        .await
        .unwrap();
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert!(first["next_cursor"].is_string());
    args["cursor"] = first["next_cursor"].clone();
    let second = tool(client, "kraken_entry_search", args.clone())
        .await
        .unwrap();
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_ne!(first["items"][0]["id"], second["items"][0]["id"]);
    assert!(second["next_cursor"].is_null());
    args["input"]["text"] = json!("different");
    let denied = tool(client, "kraken_entry_search", args).await.unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
}

async fn restricted_reads(
    ops: &Registry,
    staff: &Context,
    id: ContentId,
    draft_id: &Value,
    dev: ReleaseId,
    live: ReleaseId,
) {
    let grant = Grant::new("translator", ConsumerKind::Server, "dev").allow(EntryRule {
        schema: MESSAGE.into(),
        namespace: Some("hub".into()),
        fields: ["/text/translations/de".to_owned()].into(),
        ..EntryRule::default()
    });
    let scoped = staff.fresh().with_service(grant.clone());
    let query = async |name: &str, input| {
        ops.dispatch(
            &scoped.fresh(),
            name,
            Call {
                input,
                ..Call::default()
            },
        )
        .await
    };
    let row = query("kraken.entry.get", json!({"id":id})).await.unwrap();
    assert_eq!(
        row["payload"],
        json!({
            "text":{"translations":{"de":"Willkommen <bold><player></bold>"}}
        })
    );
    for (text, count) in [("Hello", 0), ("Willkommen", 1)] {
        let hits = query(
            "kraken.entry.search",
            json!({"schema":MESSAGE, "text":text}),
        )
        .await
        .unwrap();
        assert_eq!(hits["items"].as_array().unwrap().len(), count);
    }
    let manifest = query("kraken.release.get", json!({"release_id":dev}))
        .await
        .unwrap();
    assert_eq!(manifest["release"], json!(dev));
    assert_eq!(manifest["content"][id.to_string()]["digest"], row["digest"]);
    for (name, args) in [
        ("kraken.release.get", json!({"release_id":live})),
        ("kraken.entry.history", json!({"id":id})),
        ("kraken.draft.get", json!({"draft_id":draft_id})),
        (
            "kraken.draft.preview",
            json!({"draft_id":draft_id,"id":id,"locale":"en","bindings":{"player":"Sailor"}}),
        ),
        (
            "kraken.draft.create",
            json!({"environment":"dev","name":"Blocked"}),
        ),
    ] {
        let error = query(name, args).await.unwrap_err();
        assert!(matches!(
            error.code,
            ErrorCode::Forbidden | ErrorCode::NotFound
        ));
    }
    grant.revoke();
    let revoked = query("kraken.entry.get", json!({"id":id}))
        .await
        .unwrap_err();
    assert_eq!(revoked.code, ErrorCode::Forbidden);
}

#[tokio::test]
async fn agent_drafts_and_staff_review_publish_promote_and_restore() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let ops = Arc::new(registry().unwrap());
    let auth = Authenticator::new(store.clone());
    let (agent, owner, reviewer) = identities(&ops, &auth, Scope::Network(network)).await;
    let cms = Kraken::new(store, network);
    let install = "kraken.schema.install_builtins";
    let installed = staff_change(&ops, &owner, install, json!({})).await;
    let types = BindingCatalog::default().schemas();
    let types: Vec<_> = types.iter().map(|schema| &schema.id).collect();
    assert_eq!(installed["added"], json!(types));
    let repeated = staff_change(&ops, &owner, install, json!({})).await;
    assert_eq!(repeated["added"], json!([]));
    let payload = json!({
        "locales":{"network_default":"en","required":["en","de"]},
        "placeholders":{"player":"text"},
        "text":{"translations":{"en":"Hello <player>", "de":"Hallo <player>"}, "packaged":"Hello <player>"}
    });
    let seed = |key: &str| {
        cms.create(key.parse().unwrap(), MESSAGE, VERSION, payload.clone())
            .unwrap()
    };
    let original = seed("hub:greeting");
    let id = original.id;
    seed("hub:second");

    let server = OperationServer::new(ops.clone(), agent.clone());
    let (a, b) = tokio::io::duplex(8192);
    let (server, client) = tokio::join!(server.serve(a), ().serve(b));
    let (server, client) = (server.unwrap(), client.unwrap());
    search_pages(&client).await;

    let create = json!({"environment":"dev","name":"Greeting"});
    let draft = edit(&client, "kraken_draft_create", create.clone()).await;
    assert_eq!(draft["author"], agent.principal.id);
    assert_eq!(draft["agent"], json!(agent.principal.credential().unwrap()));
    assert_eq!(draft["edit_version"], 0);
    let draft_id = &draft["draft_id"];
    let mut patch = json!({
        "draft_id":draft_id, "expected":0, "id":id,
        "edits":[{"path":"/text/translations/de","value":"Willkommen <player:int>"}]
    });
    let error = tool(&client, "kraken_draft_patch", patch.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["path"], "/text/translations/de");
    patch["edits"][0]["value"] = json!("Willkommen <bold><player></bold>");
    let saved = edit(&client, "kraken_draft_patch", patch).await;
    assert_eq!(saved["edit_version"], 1);
    for (locale, plain) in [("en", "Hello Sailor"), ("de", "Willkommen Sailor")] {
        let args =
            json!({"draft_id":draft_id, "id":id, "locale":locale, "bindings":{"player":"Sailor"}});
        let rendered = tool(&client, "kraken_draft_preview", args).await.unwrap();
        assert_eq!(rendered["preview"]["plain"], plain);
    }
    let request = json!({"draft_id":draft_id, "expected":1});
    tool(&client, "kraken_draft_validate", request.clone())
        .await
        .unwrap();
    let submitted = edit(&client, "kraken_review_request", request).await;
    assert_eq!(submitted["status"], "in_review");
    let decision = json!({"draft_id":draft_id,"candidate":submitted["candidate"]});
    for name in ["kraken_review_approve", "kraken_release_publish"] {
        let denied = tool(&client, name, decision.clone()).await.unwrap_err();
        assert_eq!(denied.code, ErrorCode::Forbidden);
    }
    assert_eq!(cms.get(id, None).unwrap(), Some(original.clone()));
    assert!(cms.active_release("dev").unwrap().is_none());
    let unapproved = ops
        .dispatch(
            &owner.fresh(),
            "kraken.release.publish",
            Call {
                input: decision.clone(),
                ..Call::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(unapproved.code, ErrorCode::Conflict);
    staff_change(&ops, &reviewer, "kraken.review.approve", decision.clone()).await;
    let denied = tool(&client, "kraken_release_publish", decision.clone())
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    // A second edit invalidates the vote and an already prepared publication.
    let (_, stale) = plan_change(&ops, &owner, "kraken.release.publish", decision).await;
    let revised = edit(
        &client,
        "kraken_draft_patch",
        json!({
            "draft_id":draft_id, "expected":1, "id":id,
            "edits":[{"path":"/text/translations/en","value":"Welcome <player>"}]
        }),
    )
    .await;
    assert_eq!(revised["status"], "editing");
    assert!(revised["candidate"].is_null());
    let stale = ops
        .dispatch(&owner.fresh(), "kraken.release.publish", stale)
        .await
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::Conflict);
    assert!(cms.active_release("dev").unwrap().is_none());
    let revised = edit(
        &client,
        "kraken_review_request",
        json!({"draft_id":draft_id,"expected":2}),
    )
    .await;
    assert_eq!(revised["status"], "in_review");
    assert_ne!(revised["candidate"], submitted["candidate"]);
    let decision = json!({"draft_id":draft_id, "candidate":revised["candidate"]});
    staff_change(&ops, &reviewer, "kraken.review.approve", decision.clone()).await;
    let dev = staff_change(&ops, &owner, "kraken.release.publish", decision).await;
    let published = cms.active_release("dev").unwrap().unwrap();
    assert_eq!(published.content[&id].revision, 2);
    assert_eq!(dev["release_id"], json!(published.release));
    let audit = cms.release_audit(published.release).unwrap();
    assert_eq!(audit.author.to_string(), agent.principal.id);
    assert_eq!(audit.approvers.len(), 1);
    assert!(
        audit
            .approvers
            .contains(&reviewer.principal.id.parse().unwrap())
    );
    assert_eq!(audit.publisher.to_string(), owner.principal.id);

    let promote = json!({"release_id":dev["release_id"],"environment":"production"});
    let denied = tool(&client, "kraken_release_promote", promote.clone())
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    let proposal = production_change(&ops, &owner, "kraken.release.promote", promote).await;
    assert!(cms.active_release("production").unwrap().is_none());
    let decision = json!({"draft_id":proposal["draft_id"],"candidate":proposal["candidate"]});
    staff_change(&ops, &reviewer, "kraken.review.approve", decision.clone()).await;
    production_change(&ops, &owner, "kraken.release.publish", decision).await;
    let live = cms.active_release("production").unwrap().unwrap();
    assert_eq!(live.digest, published.digest);
    restricted_reads(&ops, &owner, id, draft_id, published.release, live.release).await;

    let restore = edit(&client, "kraken_draft_create", create).await;
    let draft_id = &restore["draft_id"];
    edit(
        &client,
        "kraken_entry_restore",
        json!({
            "draft_id":draft_id, "expected":0, "id":id, "revision":1
        }),
    )
    .await;
    assert_eq!(cms.get(id, None).unwrap().unwrap().revision, 2);
    let submitted = edit(
        &client,
        "kraken_review_request",
        json!({"draft_id":draft_id,"expected":1}),
    )
    .await;
    let decision = json!({"draft_id":draft_id, "candidate":submitted["candidate"]});
    staff_change(&ops, &reviewer, "kraken.review.approve", decision.clone()).await;
    staff_change(&ops, &owner, "kraken.release.publish", decision).await;
    let restored = cms.get(id, None).unwrap().unwrap();
    assert_eq!(restored.parent, Some(2));
    assert_eq!(restored.revision, 3);
    assert_eq!(restored.digest, original.digest);
    assert_eq!(cms.active_release("dev").unwrap().unwrap().generation, 2);
    assert_eq!(
        cms.active_release("production").unwrap().unwrap().digest,
        published.digest
    );
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}
