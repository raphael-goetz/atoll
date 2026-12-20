//! Exercise discovery and invocation across a real rmcp connection.

#![cfg(test)]

use std::sync::Arc;

use atoll_mcp::OperationServer;
use atoll_ops::{Context, Principal, Registry, SystemInfoOutput};
use atoll_types::{ApiError, ErrorCode};
use rmcp::{
    RoleClient, RoleServer, ServiceExt,
    model::{CallToolRequestParams, JsonObject},
    service::RunningService,
};
use serde_json::json;

async fn connect(
    context: Context,
) -> (
    RunningService<RoleServer, OperationServer>,
    RunningService<RoleClient, ()>,
) {
    let registry = Arc::new(Registry::standard().unwrap());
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
