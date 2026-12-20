//! Registry-backed MCP tools for local clients. Each call gets a fresh request
//! context and delegates authorization, validation and execution to the registry.

use std::sync::Arc;

use atoll_ops::{Call, Context, Descriptor, Mode, PlanId, Registry, Risk};
use atoll_types::{ApiError, ErrorCode};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    handler::server::common::reject_cursor,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, JsonObject,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
        ToolAnnotations,
    },
    service::{QuitReason, RequestContext},
    transport::stdio_pipes,
};
use schemars::{JsonSchema, SchemaGenerator};
use serde_json::{Value, json};

/// An rmcp server bound to the identity and services of one session.
pub struct OperationServer {
    registry: Arc<Registry>,
    context: Context,
}

impl OperationServer {
    /// Share a registry across sessions, with a separate context per client.
    pub fn new(registry: Arc<Registry>, context: Context) -> Self {
        Self { registry, context }
    }
}

impl ServerHandler for OperationServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("atoll", env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        reject_cursor(request.as_ref())?;
        let tools = self
            .registry
            .descriptors(&self.context.principal)
            .map(tool)
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let ctx = self.context.fresh();
        let Some(op) = self.registry.descriptor_by_tool(&request.name) else {
            let error = ctx.annotate(ApiError::new(ErrorCode::NotFound, "Unknown tool"));
            return Err(ErrorData::invalid_params(
                "Unknown tool",
                Some(json!(error)),
            ));
        };
        let args = request.arguments.unwrap_or_default();
        let result = match decode_call(&op.input_schema, args) {
            Ok(call) => self.registry.dispatch(&ctx, op.name, call).await,
            Err(error) => Err(ctx.annotate(error)),
        };
        Ok(match result {
            Ok(output) => CallToolResult::structured(output),
            Err(error) => CallToolResult::structured_error(json!(error)),
        }
        .into())
    }
}

fn tool(op: &Descriptor) -> Tool {
    let annotations = ToolAnnotations::new()
        .read_only(op.risk == Risk::Read)
        .destructive(matches!(op.risk, Risk::Destructive | Risk::Production))
        .idempotent(op.idempotent);
    let mut tool = Tool::new(
        op.tool_name(),
        op.description,
        input_schema(&op.input_schema, op.supports_plan),
    )
    .with_title(op.summary)
    .with_annotations(annotations);
    // A write can return a preview, a plan or the applied output. Only reads
    // have the same output schema in every mode.
    if op.risk == Risk::Read
        && let Some(output) = op.output_schema.as_object()
    {
        tool = tool.with_raw_output_schema(Arc::new(output.clone()));
    }
    tool
}

// MCP requires an arguments object. Keep ordinary struct fields at the top
// level. Wrap scalar, map, union and reserved-key inputs under "input" so the
// transport controls can never shadow operation data.
fn inline_input(schema: &Value) -> bool {
    schema["type"] == "object"
        && !schema["additionalProperties"].is_object()
        && schema["additionalProperties"] != true
        && ["mode", "plan_id"]
            .iter()
            .all(|key| schema["properties"].get(key).is_none())
        && ["oneOf", "allOf", "anyOf", "patternProperties"]
            .iter()
            .all(|key| schema.get(key).is_none())
}

fn input_schema(schema: &Value, supports_plan: bool) -> JsonObject {
    let mut root = JsonObject::new();
    let mut fields = JsonObject::new();
    if inline_input(schema) {
        root = schema.as_object().cloned().unwrap_or_default();
        if let Some(Value::Object(properties)) = root.remove("properties") {
            fields = properties;
        }
    } else {
        let mut input = schema.clone();
        // Keep the dialect and document-relative references at the schema root.
        for key in ["$schema", "$defs"] {
            if let Some(value) = input.as_object_mut().and_then(|obj| obj.remove(key)) {
                root.insert(key.into(), value);
            }
        }
        root.insert("type".into(), json!("object"));
        root.insert("required".into(), json!(["input"]));
        root.insert("additionalProperties".into(), json!(false));
        fields.insert("input".into(), input);
    }
    let mut generator = SchemaGenerator::default();
    let mut mode = Mode::json_schema(&mut generator).to_value();
    mode["default"] = json!(Mode::default());
    fields.insert("mode".into(), mode);
    if supports_plan {
        fields.insert(
            "plan_id".into(),
            PlanId::json_schema(&mut generator).to_value(),
        );
    }
    root.insert("properties".into(), Value::Object(fields));
    root
}

fn decode_call(schema: &Value, mut args: JsonObject) -> Result<Call, ApiError> {
    if inline_input(schema) {
        let mut envelope = JsonObject::new();
        for key in ["mode", "plan_id"] {
            if let Some(value) = args.remove(key) {
                envelope.insert(key.into(), value);
            }
        }
        envelope.insert("input".into(), Value::Object(args));
        args = envelope;
    } else if !args.contains_key("input") {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Supply the input argument",
        ));
    }
    serde_json::from_value(Value::Object(args)).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidInput,
            "Check the tool arguments against the advertised schema",
        )
    })
}

/// Transport failures. Handshake messages can contain client data and are
/// intentionally excluded from diagnostics.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// An MCP session could not be established.
    #[error("MCP initialization failed")]
    Initialize,
    /// The service task failed before a clean shutdown.
    #[error("MCP service stopped unexpectedly")]
    Service,
}

/// Run a session until the client disconnects. Stdout carries only MCP frames.
pub async fn serve_stdio(registry: Arc<Registry>, context: Context) -> Result<(), ServeError> {
    let server = OperationServer::new(registry, context)
        .serve(stdio_pipes())
        .await
        .map_err(|_| ServeError::Initialize)?;
    match server.waiting().await {
        Err(_) | Ok(QuitReason::JoinError(_)) => Err(ServeError::Service),
        Ok(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_hints_are_derived_from_the_descriptor() {
        let registry = Registry::standard().unwrap();
        let mut op = registry.descriptor_by_tool("system_info").unwrap().clone();
        op.risk = Risk::Production;
        op.idempotent = false;
        op.supports_plan = true;
        let tool = tool(&op);
        let hints = tool.annotations.unwrap();
        assert_eq!(hints.read_only_hint, Some(false));
        assert_eq!(hints.destructive_hint, Some(true));
        assert_eq!(hints.idempotent_hint, Some(false));
        assert!(tool.input_schema["properties"]["plan_id"].is_object());
        assert!(tool.output_schema.is_none());
    }

    #[test]
    fn inline_arguments_preserve_nested_inputs_and_separate_plan_controls() {
        let schema = json!({
            "type": "object",
            "required": ["items"],
            "properties": {"items": {"type": "array", "items": {"type": "integer"}}}
        });
        let params = input_schema(&schema, true);
        assert_eq!(params["required"], schema["required"]);
        assert_eq!(params["properties"]["items"], schema["properties"]["items"]);
        assert_eq!(params["properties"]["plan_id"]["type"], "string");
        let id = PlanId::generate();
        let args = JsonObject::from_iter([
            ("items".into(), json!([1, 2])),
            ("mode".into(), json!("apply")),
            ("plan_id".into(), json!(id)),
        ]);
        let call = decode_call(&schema, args).unwrap();
        assert_eq!(call.input, json!({"items": [1, 2]}));
        assert_eq!(call.plan_id, Some(id));
        assert_eq!(call.mode, Mode::Apply);
    }

    #[test]
    fn a_domain_mode_field_does_not_override_the_transport_mode() {
        let schema = json!({
            "type": "object",
            "properties": {"mode": {"$ref": "#/$defs/Mode"}},
            "$defs": {"Mode": {"type": "string"}}
        });
        let params = input_schema(&schema, true);
        assert_eq!(params["$defs"], schema["$defs"]);
        assert_eq!(
            params["properties"]["input"]["properties"],
            schema["properties"]
        );
        let args = JsonObject::from_iter([("input".into(), json!({"mode": "creative"}))]);
        let call = decode_call(&schema, args).unwrap();
        assert_eq!(call.input["mode"], "creative");
        assert_eq!(call.mode, Mode::DryRun);
    }
}
