//! Typed, permission-checked operations shared by Atoll's management clients.
//!
//! Register [ReadOperation]s for queries and [Mutation]s for planned writes.
//! Handlers own their input and output types. Only the dispatch boundary uses JSON.
//!
#![doc = include_str!("../../../docs/architecture/operations.md")]

pub mod audit;
pub mod auth;
mod context;
mod mutation;
mod system;

use std::{collections::BTreeMap, pin::Pin, sync::Arc, time::Instant};

use atoll_types::{ApiError, ErrorCode};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub use context::{Authority, Context, Principal, PrincipalKind};
pub use mutation::{AuditEvent, AuditSink, Impact, Mutation, Plan, PlanId, Preview, WriteServices};
pub use system::{SystemInfoInput, SystemInfoOutput};

/// Consequence of executing an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Does not change authoritative state.
    Read,
    /// Changes state after planning.
    Write,
    /// Removes data or causes difficult-to-reverse effects.
    Destructive,
    /// Affects the live network.
    Production,
}

/// Execution phase. Queries simply execute in every mode.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Validate and preview the effects without creating a plan.
    #[default]
    DryRun,
    /// Issue an immutable, expiring plan.
    Plan,
    /// Attempt to commit a previously issued plan.
    Apply,
}

/// Shared wire request. Omitting the mode can never commit a mutation.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Call {
    /// Operation-specific JSON, defaulting to an empty object.
    pub input: Value,
    /// Desired phase of execution.
    pub mode: Mode,
    /// Required for applying mutations.
    pub plan_id: Option<PlanId>,
}

impl std::fmt::Debug for Call {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Call")
            .field("mode", &self.mode)
            .field("plan_id", &self.plan_id)
            .finish_non_exhaustive()
    }
}

impl Default for Call {
    fn default() -> Self {
        Self {
            input: json!({}),
            mode: Mode::DryRun,
            plan_id: None,
        }
    }
}

/// Static contract shared by read and mutation handlers.
pub trait Operation: Send + Sync + 'static {
    /// The request payload decoded after the permission check.
    type Input: DeserializeOwned + JsonSchema + Send + 'static;
    /// The result of a query or a committed mutation.
    type Output: Serialize + JsonSchema;
    /// Stable dotted name, such as `system.info`.
    const NAME: &'static str;
    /// Increment for an incompatible contract change.
    const VERSION: u32 = 1;
    /// Concise one-line label used for discovery.
    const SUMMARY: &'static str;
    /// Guidance for callers, including important side effects.
    const DESCRIPTION: &'static str;
    /// Exact grant required for discovery and invocation.
    const CAPABILITY: &'static str;
    /// The strongest effect this operation can have.
    const RISK: Risk;
    /// Whether repeated invocations have the same effect as one.
    const IDEMPOTENT: bool;
}

/// An asynchronous query. Only operations with [Risk::Read] may register here.
pub trait ReadOperation: Operation {
    /// Execute a validated, authorized request without changing domain state.
    fn execute(
        &self,
        ctx: &Context,
        input: Self::Input,
    ) -> impl Future<Output = Result<Self::Output, ApiError>> + Send;
}

/// Machine-readable operation metadata. Schemas describe the wire types in
/// their actual direction, including asymmetric serde attributes.
#[derive(Debug, Clone, Serialize)]
pub struct Descriptor {
    /// Stable dotted name.
    pub name: &'static str,
    /// Contract version.
    pub version: u32,
    /// Short discovery label.
    pub summary: &'static str,
    /// Detailed usage and effects.
    pub description: &'static str,
    /// Required grant.
    pub capability: &'static str,
    /// Strongest possible effect.
    pub risk: Risk,
    /// Whether repeated calls have the same effect.
    pub idempotent: bool,
    /// Mutations support dry-run, plan and explicit apply together.
    pub supports_plan: bool,
    /// JSON Schema for operation-specific arguments.
    pub input_schema: Value,
    /// JSON Schema for query or apply results.
    pub output_schema: Value,
}

impl Descriptor {
    fn of<O: Operation>() -> Self {
        Self {
            name: O::NAME,
            version: O::VERSION,
            summary: O::SUMMARY,
            description: O::DESCRIPTION,
            capability: O::CAPABILITY,
            risk: O::RISK,
            idempotent: O::IDEMPOTENT,
            supports_plan: O::RISK != Risk::Read,
            input_schema: schemars::schema_for!(O::Input).into(),
            output_schema: SchemaSettings::default()
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<O::Output>()
                .into(),
        }
    }

    /// The single MCP spelling of this name, checked for collisions on registration.
    pub fn tool_name(&self) -> String {
        self.name.replace('.', "_")
    }
}

/// Configuration errors detected before exposing an operation to clients.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RegistrationError {
    /// The name or required metadata is invalid.
    #[error("invalid operation metadata for {0:?}")]
    InvalidMetadata(&'static str),
    /// A read was registered as a mutation or vice versa.
    #[error("operation risk does not match handler kind for {0}")]
    WrongRisk(&'static str),
    /// Duplicate dotted name or ambiguous generated tool name.
    #[error("operation or tool name already registered for {0}")]
    Duplicate(&'static str),
}

type Response = Result<Value, ApiError>;
type HandlerFuture = Pin<Box<dyn Future<Output = Response> + Send>>;
type Handler =
    Box<dyn Fn(&Descriptor, Context, Call) -> Result<HandlerFuture, ApiError> + Send + Sync>;

struct Entry {
    descriptor: Descriptor,
    handler: Handler,
}

/// A deterministic catalog with one async dispatcher per operation.
/// Finish registration before sharing it with the transports via [Arc].
#[derive(Default)]
pub struct Registry {
    entries: BTreeMap<&'static str, Entry>,
    tools: BTreeMap<String, &'static str>,
}

impl Registry {
    /// Create an empty catalog.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the shared catalog used by the local installation.
    pub fn standard() -> Result<Self, RegistrationError> {
        let mut registry = Self::new();
        registry.register_read(system::SystemInfo {
            started: Instant::now(),
        })?;
        Ok(registry)
    }

    /// Add a typed asynchronous query.
    pub fn register_read<O: ReadOperation>(
        &mut self,
        operation: O,
    ) -> Result<(), RegistrationError> {
        self.insert(operation, false, |op, ctx, _, input| {
            Box::pin(async move { encode(op.execute(&ctx, input).await?) })
        })
    }

    /// Add a typed mutation. The host supplies [WriteServices] through [Context].
    pub fn register_mutation<O: Mutation>(
        &mut self,
        operation: O,
    ) -> Result<(), RegistrationError> {
        self.insert(operation, true, |op, ctx, call, input| {
            Box::pin(async move {
                tokio::task::spawn_blocking(move || mutation::run(op.as_ref(), &ctx, call, input))
                    .await
                    .map_err(|_| ApiError::new(ErrorCode::Internal, "Write worker stopped"))?
            })
        })
    }

    fn insert<O: Operation>(
        &mut self,
        operation: O,
        mutation: bool,
        run: impl Fn(Arc<O>, Context, Call, O::Input) -> HandlerFuture + Send + Sync + 'static,
    ) -> Result<(), RegistrationError> {
        let name = O::NAME;
        if !valid_name(name)
            || !valid_name(O::CAPABILITY)
            || O::VERSION == 0
            || O::SUMMARY.trim().is_empty()
            || O::DESCRIPTION.trim().is_empty()
        {
            return Err(RegistrationError::InvalidMetadata(name));
        }
        let descriptor = Descriptor::of::<O>();
        if descriptor.supports_plan != mutation {
            return Err(RegistrationError::WrongRisk(name));
        }
        let tool = descriptor.tool_name();
        if self.tools.contains_key(&tool) {
            return Err(RegistrationError::Duplicate(name));
        }
        let operation = Arc::new(operation);
        let handler: Handler = Box::new(move |descriptor, ctx, call| {
            let input = decode(&descriptor.input_schema, &call.input)?;
            Ok(run(operation.clone(), ctx, call, input))
        });
        self.tools.insert(tool, name);
        self.entries.insert(
            name,
            Entry {
                descriptor,
                handler,
            },
        );
        Ok(())
    }

    /// Discover only operations visible to the caller, in stable name order.
    pub fn descriptors<'a>(
        &'a self,
        principal: &'a Principal,
    ) -> impl Iterator<Item = &'a Descriptor> {
        self.entries
            .values()
            .map(|e| &e.descriptor)
            .filter(|d| principal.allows(d.capability))
    }

    /// Resolve an incoming tool spelling before dispatch. For discovery, use
    /// [Self::descriptors] so restricted metadata is never returned to a caller.
    pub fn descriptor_by_tool(&self, tool_name: &str) -> Option<&Descriptor> {
        self.entries
            .get(self.tools.get(tool_name)?)
            .map(|e| &e.descriptor)
    }

    /// Export the visible descriptors, including their JSON Schemas.
    pub fn export(&self, principal: &Principal) -> Result<Value, ApiError> {
        encode(self.descriptors(principal).collect::<Vec<_>>())
    }

    /// Authorize before decoding input or invoking a handler. Returns the
    /// serialized query result, [Impact], [Plan] or applied output.
    pub async fn dispatch(&self, ctx: &Context, name: &str, call: Call) -> Response {
        let result = async {
            let entry = self
                .entries
                .get(name)
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown operation"))?;
            ctx.principal.authorize(entry.descriptor.capability, None)?;
            ctx.check_deadline()?;
            let mut request = ctx.clone();
            if name == "system.info" {
                request.operation_count = self.descriptors(&ctx.principal).count();
            }
            let handler = (entry.handler)(&entry.descriptor, request, call)?;
            tokio::time::timeout_at(ctx.deadline.into(), handler)
                .await
                .map_err(|_| context::timeout())?
        }
        .await;
        // Successful changes are audited inside apply. Denials and privileged
        // reads need their own transaction, even if a mutation rolled back.
        if let Some(entry) = self.entries.get(name)
            && let Ok(services) = ctx.service::<WriteServices>()
            && (entry.descriptor.risk == Risk::Read || result.is_err())
        {
            services
                .audit_access(
                    ctx,
                    &entry.descriptor,
                    result.as_ref().err().map(|e| e.code),
                )
                .await
                .map_err(|error| ctx.annotate(error))?;
        }
        result.map_err(|error| ctx.annotate(error))
    }
}

fn valid_name(name: &str) -> bool {
    name.contains('.')
        && name.split('.').all(|part| {
            part.starts_with(|c: char| c.is_ascii_lowercase())
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        })
}

fn decode<T: DeserializeOwned>(schema: &Value, input: &Value) -> Result<T, ApiError> {
    let invalid = |path: String| {
        let mut error = ApiError::new(
            ErrorCode::InvalidInput,
            "Check input against the operation schema",
        );
        error.details = json!({ "path": path });
        error
    };
    // Serde accepts positional arrays for structs, even when the advertised
    // schema is an object. Enforce the wire shape before deserializing.
    if schema["type"] == "object" && !input.is_object() {
        return Err(invalid(".".into()));
    }
    serde_path_to_error::deserialize(input).map_err(|e| invalid(field_path(schema, e.path())))
}

// Unknown keys and free-form map entries are caller data. Only echo paths
// made of published property names and array offsets.
fn field_path(root: &Value, path: &serde_path_to_error::Path) -> String {
    use serde_path_to_error::Segment;

    let mut schema = root;
    for segment in path {
        if let Some(reference) = schema["$ref"].as_str().and_then(|s| s.strip_prefix('#')) {
            schema = root.pointer(reference).unwrap_or(&Value::Null);
        }
        schema = match segment {
            Segment::Map { key } if schema["properties"].get(key).is_some() => {
                &schema["properties"][key]
            }
            Segment::Seq { .. } => &schema["items"],
            _ => return ".".into(),
        };
    }
    path.to_string()
}

fn encode(value: impl Serialize) -> Response {
    serde_json::to_value(value)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Could not encode operation result"))
}
