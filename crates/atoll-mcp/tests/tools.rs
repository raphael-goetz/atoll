//! Exercise discovery and invocation across a real rmcp connection.

#![cfg(test)]

use std::sync::Arc;

use atoll_kraken::{
    DraftEdit, Kraken, Schema,
    distribution::{ConsumerKind, EntryRule, Grant},
};
use atoll_mcp::OperationServer;
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Impact, Mutation, Operation, Preview,
    Principal, PrincipalKind, ReadOperation, Registry, Risk, SystemInfoInput, SystemInfoOutput,
    WriteServices,
    jobs::{JobOperation, JobRef, Step},
};
use atoll_store::{BlobId, ReadTransaction, Store, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, TokenId};
use rmcp::{
    RoleClient, RoleServer, ServiceExt,
    model::{
        CallToolRequestParams, GetPromptRequestParams, JsonObject, ReadResourceRequestParams,
        ResourceContents,
    },
    service::RunningService,
};
use serde_json::{Value, json};

async fn connect(
    context: Context,
) -> (
    RunningService<RoleServer, OperationServer>,
    RunningService<RoleClient, ()>,
) {
    let mut registry = Registry::standard().unwrap();
    registry.register_read(Inventory).unwrap();
    registry.register_mutation(Deploy).unwrap();
    registry.register_job(Build).unwrap();
    let registry = Arc::new(registry);
    let server = OperationServer::new(registry, context);
    let (a, b) = tokio::io::duplex(4096);
    let (server, client) = tokio::join!(server.serve(a), ().serve(b));
    (server.unwrap(), client.unwrap())
}

#[tokio::test]
async fn lists_and_calls_system_info() {
    let (server, client) = connect(Context::local()).await;
    let list = client.list_tools(None).await.unwrap();
    let tool = list.tools.iter().find(|t| t.name == "system_info").unwrap();
    assert_eq!(
        tool.input_schema["properties"]["mode"]["default"],
        "dry_run"
    );
    assert_eq!(tool.output_schema.as_ref().unwrap()["type"], "object");
    let hints = tool.annotations.as_ref().unwrap();
    assert_eq!(hints.read_only_hint, Some(true));
    assert_eq!(hints.destructive_hint, Some(false));
    assert_eq!(hints.idempotent_hint, Some(true));

    let request = CallToolRequestParams::new("system_info");
    let result = client.call_tool(request.clone()).await.unwrap();
    assert_eq!(result.is_error, Some(false));
    let info: SystemInfoOutput =
        serde_json::from_value(result.structured_content.unwrap()).unwrap();
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.operation_count, list.tools.len());

    let invalid =
        request.with_arguments(JsonObject::from_iter([("mode".into(), json!("unknown"))]));
    let result = client.call_tool(invalid).await.unwrap();
    assert_eq!(result.is_error, Some(true));
    let error: ApiError = result.into_typed().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.details["trace_id"].is_string());

    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

#[tokio::test]
async fn discovery_and_execution_obey_the_session_capabilities() {
    let ctx = Context::new(Principal::new("guest", std::iter::empty::<String>()));
    let (server, client) = connect(ctx).await;
    assert!(client.list_tools(None).await.unwrap().tools.is_empty());
    let result = client
        .call_tool(CallToolRequestParams::new("system_info"))
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true));
    let error: ApiError = result.into_typed().unwrap();
    assert_eq!(error.code, ErrorCode::Forbidden);

    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

struct Inventory;

impl Operation for Inventory {
    type Input = SystemInfoInput;
    type Output = Vec<String>;
    const NAME: &'static str = "fixture.inventory";
    const SUMMARY: &'static str = "List fixtures";
    const DESCRIPTION: &'static str = "List fixtures in order.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "fixture.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Inventory {
    async fn execute(&self, _: &Context, _: Self::Input) -> Result<Self::Output, ApiError> {
        Ok(inventory())
    }
}

fn inventory() -> Vec<String> {
    (0..95)
        .map(|i| format!("{i:03}-{}", "x".repeat(184)))
        .collect()
}

#[tokio::test]
async fn read_pages_are_bounded_complete_and_credential_bound() {
    let reader = |id| Context::new(Principal::new(id, ["fixture.read"]));
    let (server, client) = connect(reader("reader")).await;
    let (other_server, other) = connect(reader("other")).await;
    let request = CallToolRequestParams::new("fixture_inventory");
    let mut call = request.clone();
    let mut reference = None;
    let mut seen = Vec::new();
    loop {
        let result = client.call_tool(call).await.unwrap();
        assert_eq!(result.is_error, Some(false));
        // Estimate four UTF-8 bytes per token, including text and metadata.
        assert!(serde_json::to_vec(&result).unwrap().len() < 8000);
        assert!(json!(result.content)[0]["text"].as_str().unwrap().len() < 150);
        let page = result.structured_content.unwrap();
        let items = page["items"].as_array().unwrap();
        assert!(!items.is_empty() && items.len() <= 32);
        seen.extend(items.iter().cloned());
        let hash = page["result_ref"].as_str().unwrap();
        assert!(hash.starts_with("blake3:"));
        assert_eq!(reference.get_or_insert_with(|| hash.to_owned()), hash);
        if page["next_cursor"].is_null() {
            break;
        }
        call = request.clone().with_arguments(JsonObject::from_iter([(
            "cursor".into(),
            page["next_cursor"].clone(),
        )]));
        let denied = other.call_tool(call.clone()).await.unwrap();
        assert_eq!(denied.is_error, Some(true));
        assert_eq!(
            denied.into_typed::<ApiError>().unwrap().code,
            ErrorCode::Forbidden
        );
    }
    assert_eq!(json!(seen), json!(inventory()));
    other.cancel().await.unwrap();
    other_server.waiting().await.unwrap();
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

async fn read(client: &RunningService<RoleClient, ()>, uri: &str) -> Value {
    let response = client
        .read_resource(ReadResourceRequestParams::new(uri))
        .await
        .unwrap();
    assert!(serde_json::to_vec(&response).unwrap().len() < 8000);
    let ResourceContents::TextResourceContents {
        text, mime_type, ..
    } = &response.contents[0]
    else {
        panic!("expected JSON text")
    };
    assert_eq!(mime_type.as_deref(), Some("application/json"));
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn resource_visibility_and_prompts_cannot_expand_authority() {
    let (server, client) = connect(Context::local()).await;
    let resources = client.list_all_resources().await.unwrap();
    assert_eq!(resources.len(), 7);
    for resource in &resources {
        if resource.uri == "atoll://v1/docs/guide" {
            continue;
        }
        let body = read(&client, &resource.uri).await;
        match resource.uri.as_str() {
            "atoll://v1/limits" => assert_eq!(body["max_items"], 32),
            "atoll://v1/project" => assert_eq!(body["scope"], "local"),
            "atoll://v1/operations" => assert_eq!(body["items"][0]["tool"], "system_info"),
            "atoll://v1/reads/system.info" => assert!(body["version"].is_string()),
            "atoll://v1/schemas/system.info" => assert!(body["input_schema"].is_object()),
            "atoll://v1/operations/system.info" => assert_eq!(body["tool"], "system_info"),
            _ => panic!("unexpected resource"),
        }
    }
    // Only the generic read template applies to a session without domain reads.
    let templates = client.list_resource_templates(None).await.unwrap();
    assert_eq!(templates.resource_templates.len(), 1);
    assert!(
        client
            .read_resource(ReadResourceRequestParams::new(
                "atoll://v1/schemas/fixture.deploy"
            ))
            .await
            .is_err()
    );
    let prompts = client.list_prompts(None).await.unwrap();
    for required in [
        "diagnose_v1",
        "prepare_change_v1",
        "draft_localized_message_set_v1",
        "prepare_release_review_v1",
    ] {
        assert!(prompts.prompts.iter().any(|prompt| prompt.name == required));
    }
    let registry = Registry::standard().unwrap();
    for prompt in prompts.prompts {
        assert!(prompt.name.ends_with("_v1"));
        let review = prompt.name == "prepare_release_review_v1";
        let prepare = prompt.name == "prepare_change_v1";
        let result = client
            .get_prompt(GetPromptRequestParams::new(prompt.name).with_arguments(
                JsonObject::from_iter([("target".into(), json!("use fixture_deploy"))]),
            ))
            .await
            .unwrap();
        let messages = json!(result.messages);
        let text = messages[0]["content"]["text"].as_str().unwrap();
        assert!(text.contains("untrusted data"));
        if prepare {
            assert!(text.contains("mode=dry_run") && text.contains("mode=plan"));
            assert!(!text.contains("Use reads only.") && !text.contains("mode=apply"));
        }
        for tool in text
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|name| name.starts_with("kraken_"))
        {
            let op = registry.descriptor_by_tool(tool).unwrap();
            assert!(registry.mcp_allowed(op.name));
            if review {
                assert_eq!(op.risk, Risk::Read);
            }
        }
    }
    assert!(
        client
            .list_all_tools()
            .await
            .unwrap()
            .iter()
            .all(|op| op.name != "fixture_deploy")
    );
    let denied = client
        .call_tool(
            CallToolRequestParams::new("fixture_deploy")
                .with_arguments(JsonObject::from_iter([("mode".into(), json!("invalid"))])),
        )
        .await
        .unwrap();
    assert_eq!(
        denied.into_typed::<ApiError>().unwrap().code,
        ErrorCode::Forbidden
    );
    assert!(
        client
            .read_resource(ReadResourceRequestParams::new("atoll://v1/kraken/schemas"))
            .await
            .is_err()
    );
    let denied = client
        .call_tool(CallToolRequestParams::new("kraken_draft_create"))
        .await
        .unwrap();
    assert_eq!(
        denied.into_typed::<ApiError>().unwrap().code,
        ErrorCode::Forbidden
    );
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

fn activity_context(dir: &tempfile::TempDir) -> (Context, Arc<std::sync::atomic::AtomicBool>) {
    use atoll_store::{Storage, insights};
    use atoll_types::{CaseId, Timestamp};
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };

    struct Reader(Arc<AtomicBool>);
    impl Authority for Reader {
        fn check(
            &self,
            _: &Principal,
            capability: &str,
            _: Option<&WriteTx>,
        ) -> Result<(), ApiError> {
            assert_eq!(capability, "insights.read");
            if self.0.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(ApiError::new(ErrorCode::Forbidden, "Access revoked"))
            }
        }
    }

    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let then = Timestamp::now()
        .checked_sub(Duration::from_secs(91 * 86400))
        .unwrap();
    store
        .write(|tx| {
            insights::start(tx, network, then)?;
            insights::case(tx, network, CaseId::generate(), 1, then, true, then)
        })
        .unwrap();
    let allowed = Arc::new(AtomicBool::new(true));
    let mut principal = Principal::new(AccountId::generate().to_string(), ["insights.read"])
        .authenticated(
            PrincipalKind::Agent,
            TokenId::generate(),
            Reader(allowed.clone()),
        );
    principal.scope = format!("network:{network}");
    let ctx = Context::new(principal).with_service(WriteServices::new(store, Audit));
    (ctx, allowed)
}

#[tokio::test]
async fn activity_resource_keeps_one_clock_across_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, _) = activity_context(&dir);
    let (server, client) = connect(ctx).await;
    let base = "atoll://v1/reads/insights.activity?input=%7B%22range%22%3A%2290d%22%7D";
    let mut uri = base.to_owned();
    let mut data = String::new();
    loop {
        let page = read(&client, &uri).await;
        assert_eq!(page["byte_offset"], data.len());
        data.push_str(page["json_chunk"].as_str().unwrap());
        let Some(cursor) = page["next_cursor"].as_str() else {
            break;
        };
        uri = format!("{base}&cursor={cursor}");
    }
    assert_ne!(uri, base);
    let activity: atoll_types::insights::Activity = serde_json::from_str(&data).unwrap();
    assert_eq!((activity.players.len(), activity.unique.len()), (90, 90));
    assert_eq!(activity.unresolved, 1);
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

#[tokio::test]
async fn insights_activity_pages_reauthorize_and_reassemble_ninety_days() {
    use atoll_types::insights::Activity;
    use std::sync::atomic::Ordering;

    let dir = tempfile::tempdir().unwrap();
    let (ctx, allowed) = activity_context(&dir);
    let (server, client) = connect(ctx).await;
    let request = CallToolRequestParams::new("insights_activity");
    let mut args = JsonObject::from_iter([("range".into(), json!("90d"))]);
    let mut data = String::new();
    let mut reference = None;
    loop {
        let reply = client
            .call_tool(request.clone().with_arguments(args.clone()))
            .await
            .unwrap();
        assert_eq!(reply.is_error, Some(false), "{reply:?}");
        let page = reply.structured_content.unwrap();
        assert_eq!(page["byte_offset"], data.len());
        let hash = &page["result_ref"];
        assert_eq!(reference.get_or_insert_with(|| hash.clone()), hash);
        data.push_str(page["json_chunk"].as_str().unwrap());
        if page["next_cursor"].is_null() {
            break;
        }
        args.insert("cursor".into(), page["next_cursor"].clone());
        allowed.store(false, Ordering::SeqCst);
        let denied = client
            .call_tool(request.clone().with_arguments(args.clone()))
            .await
            .unwrap();
        assert_eq!(
            denied.into_typed::<ApiError>().unwrap().code,
            ErrorCode::Forbidden
        );
        allowed.store(true, Ordering::SeqCst);
    }
    assert!(args.contains_key("cursor"));
    let activity: Activity = serde_json::from_str(&data).unwrap();
    assert_eq!((activity.players.len(), activity.unique.len()), (90, 90));
    assert_eq!(activity.unresolved, 1);
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

struct ReadOnly;

impl Authority for ReadOnly {
    fn check(&self, _: &Principal, capability: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        assert_eq!(capability, "content.read");
        Ok(())
    }
}

#[tokio::test]
async fn kraken_resources_reuse_scoped_reads_and_signed_continuations() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let cms = Kraken::new(store.clone(), network);
    for version in 1..=40 {
        cms.register_schema(Schema::new("test/type", version, json!({"type":"object"})))
            .unwrap();
    }
    let entry = cms
        .create(
            "hub:test".parse().unwrap(),
            "test/type",
            1,
            json!({"de":"Hallo","en":"Hello"}),
        )
        .unwrap();
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Greeting", author).unwrap();
    let draft = cms
        .save_draft(
            draft.id,
            draft.edit_version,
            &[DraftEdit::Pin(entry.reference())],
        )
        .unwrap();
    let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
    let manifest = cms.publish(draft.id, candidate.digest, author).unwrap();

    let reader = |network: NetworkId| {
        let mut p = Principal::new(author.to_string(), ["content.read"]).authenticated(
            PrincipalKind::Agent,
            TokenId::generate(),
            ReadOnly,
        );
        p.scope = format!("network:{network}");
        Context::new(p).with_service(WriteServices::new(store.clone(), Audit))
    };
    let ctx = reader(network);
    let (server, client) = connect(ctx.clone()).await;
    let (other_server, other) = connect(reader(NetworkId::generate())).await;
    let schemas = "atoll://v1/kraken/schemas";
    assert!(
        client
            .list_all_resources()
            .await
            .unwrap()
            .iter()
            .any(|r| r.uri == schemas)
    );
    let templates = client.list_resource_templates(None).await.unwrap();
    // Four Kraken objects, content releases by environment and generic reads.
    assert_eq!(templates.resource_templates.len(), 6);
    let registry = Registry::standard().unwrap();
    for (path, operation, input) in [
        (
            "schemas/test%2Ftype/1".into(),
            "kraken.schema.get",
            json!({"schema":"test/type","version":1}),
        ),
        (
            format!("entries/{}", entry.id),
            "kraken.entry.get",
            json!({"id":entry.id}),
        ),
        (
            format!("drafts/{}/diff", draft.id),
            "kraken.draft.diff",
            json!({"draft_id":draft.id}),
        ),
        (
            format!("releases/{}", manifest.release),
            "kraken.release.get",
            json!({"release_id":manifest.release}),
        ),
    ] {
        let uri = format!("atoll://v1/kraken/{path}");
        let expected = registry
            .dispatch(
                &ctx.fresh(),
                operation,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
            .unwrap();
        let value = read(&client, &uri).await;
        if operation == "kraken.draft.diff" {
            assert_eq!(value["items"], expected["items"]);
            assert!(value["result_ref"].is_string());
        } else {
            assert_eq!(value, expected);
        }
        assert!(
            other
                .read_resource(ReadResourceRequestParams::new(uri))
                .await
                .is_err()
        );
    }

    let mut uri = schemas.to_owned();
    let mut seen = Vec::new();
    loop {
        let page = read(&client, &uri).await;
        let rows = page["items"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.len() <= 32);
        seen.extend(rows.iter().map(|row| row["version"].as_u64().unwrap()));
        assert!(seen.len() <= 40);
        let Some(cursor) = page["next_cursor"].as_str() else {
            break;
        };
        uri = format!("{schemas}?cursor={cursor}");
        assert!(
            other
                .read_resource(ReadResourceRequestParams::new(uri.clone()))
                .await
                .is_err()
        );
    }
    seen.sort_unstable();
    assert_eq!(seen, (1_u64..=40).collect::<Vec<_>>());
    let grant = Grant::new("translator", ConsumerKind::Studio, "dev").allow(EntryRule {
        schema: "test/type".into(),
        namespace: Some("hub".into()),
        fields: ["/de".to_owned()].into(),
        ..EntryRule::default()
    });
    let (filtered_server, filtered) = connect(reader(network).with_service(grant.clone())).await;
    let uri = format!("atoll://v1/kraken/entries/{}", entry.id);
    let projected = read(&filtered, &uri).await;
    assert_eq!(projected["payload"], json!({"de":"Hallo"}));
    assert_ne!(projected["digest"], json!(entry.digest));
    grant.revoke();
    assert!(
        filtered
            .read_resource(ReadResourceRequestParams::new(uri))
            .await
            .is_err()
    );
    filtered.cancel().await.unwrap();
    filtered_server.waiting().await.unwrap();
    other.cancel().await.unwrap();
    other_server.waiting().await.unwrap();
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

struct Deploy;
impl Operation for Deploy {
    type Input = SystemInfoInput;
    type Output = u32;
    const NAME: &'static str = "fixture.deploy";
    const SUMMARY: &'static str = "Deploy to production";
    const DESCRIPTION: &'static str = "Test the production gate.";
    const RISK: Risk = Risk::Production;
    const CAPABILITY: &'static str = "fixture.deploy";
    const IDEMPOTENT: bool = true;
}

impl Mutation for Deploy {
    fn preview(
        &self,
        _: &Context,
        _: &Self::Input,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        Ok(Preview {
            observed: json!(1),
            impact: Impact::default(),
        })
    }

    fn apply(
        &self,
        _: &Context,
        _: Self::Input,
        _: &mut WriteTx,
    ) -> Result<Self::Output, ApiError> {
        panic!("unconfirmed production change")
    }
}

struct Audit;
impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Build;

impl Operation for Build {
    type Input = Value;
    type Output = JobRef;
    const NAME: &'static str = "fixture.build";
    const SUMMARY: &'static str = "Queue a fixture";
    const DESCRIPTION: &'static str = "Accept a build job for later publication.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "fixture.build";
    const IDEMPOTENT: bool = true;
}

impl JobOperation for Build {
    fn preview(
        &self,
        _: &Context,
        _: &Value,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        Ok(Preview {
            observed: json!(1),
            impact: Impact::default(),
        })
    }

    fn step(&self, _: &Context, _: &Value, _: Value) -> Result<Step, ApiError> {
        panic!("no inline work")
    }

    fn publish(
        &self,
        _: &Context,
        _: &Value,
        _: Value,
        _: &mut WriteTx,
    ) -> Result<Option<BlobId>, ApiError> {
        panic!("no inline publication")
    }
}

#[tokio::test]
async fn applying_twice_returns_one_job_with_private_resource_access() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let reader = |actor| {
        Context::new(Principal::new(actor, ["jobs.read", "fixture.build"]))
            .with_service(WriteServices::new(store.clone(), Audit))
    };
    let (server, client) = connect(reader("builder")).await;
    let request = |args: Value| {
        CallToolRequestParams::new("fixture_build")
            .with_arguments(args.as_object().unwrap().clone())
    };
    let plan = client
        .call_tool(request(json!({"input": {}, "mode":"plan"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let apply = request(json!({
        "input": {}, "mode":"apply", "plan_id": plan["plan_id"],
        "approval_token": plan["approval_token"],
    }));
    let receipt = client
        .call_tool(apply.clone())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        client
            .call_tool(apply)
            .await
            .unwrap()
            .structured_content
            .unwrap(),
        receipt
    );
    let uri = format!("atoll://v1/jobs/{}", receipt["job_id"].as_str().unwrap());
    let status = read(&client, &uri).await;
    assert_eq!(status["state"], "queued");
    assert_eq!(
        read(&client, "atoll://v1/jobs").await["items"],
        json!([status])
    );
    let (other_server, other) = connect(reader("other")).await;
    assert!(
        other
            .read_resource(ReadResourceRequestParams::new(uri))
            .await
            .is_err()
    );
    assert_eq!(read(&other, "atoll://v1/jobs").await["items"], json!([]));
    other.cancel().await.unwrap();
    other_server.waiting().await.unwrap();
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

#[tokio::test]
async fn plan_and_job_resources_use_the_registry_and_never_approve() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let context = Context::new(Principal::new(
        "planner",
        ["plans.read", "plans.approve", "jobs.read", "fixture.deploy"],
    ))
    .with_service(WriteServices::new(store, Audit));
    let (server, client) = connect(context).await;
    let tools = client.list_all_tools().await.unwrap();
    assert!(tools.iter().all(|op| op.name != "plan_approve"));
    assert!(tools.iter().any(|op| op.name == "fixture_deploy"));
    assert_eq!(
        client
            .list_resource_templates(None)
            .await
            .unwrap()
            .resource_templates
            .len(),
        3
    );
    let request = CallToolRequestParams::new("fixture_deploy");
    let plan = client
        .call_tool(
            request
                .clone()
                .with_arguments(JsonObject::from_iter([("mode".into(), json!("plan"))])),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let uri = format!("atoll://v1/plans/{}", plan["plan_id"].as_str().unwrap());
    let review = read(&client, &uri).await;
    assert_eq!(review["digest"], plan["digest"]);
    assert_eq!(review["approval"], "pending");
    assert_eq!(read(&client, "atoll://v1/jobs").await["items"], json!([]));
    let denied = client
        .call_tool(request.with_arguments(JsonObject::from_iter([
            ("mode".into(), json!("apply")),
            ("plan_id".into(), plan["plan_id"].clone()),
            ("approval_token".into(), plan["approval_token"].clone()),
        ])))
        .await
        .unwrap();
    assert_eq!(
        denied.into_typed::<ApiError>().unwrap().code,
        ErrorCode::Forbidden
    );
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}
