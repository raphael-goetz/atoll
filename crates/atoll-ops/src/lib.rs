//! Typed, permission-checked operations shared by Atoll's management clients.
//!
//! Register [ReadOperation]s for queries and [Mutation]s for planned writes.
//! Handlers own their input and output types. Only the dispatch boundary uses JSON.
//!
#![doc = include_str!("../../../docs/architecture/operations.md")]

pub mod access;
pub mod actors;
mod appeals;
pub mod assets;
pub mod assist;
pub mod assistant;
pub mod audit;
pub mod auth;
pub mod backups;
pub mod bedrock;
mod blocks;
pub mod build;
mod cases;
pub mod chat;
mod context;
pub mod control;
mod decode;
mod discord;
pub mod environments;
pub mod follow;
pub mod furniture_live;
pub mod games;
mod hooks;
mod hud;
pub mod hud_live;
pub mod insights;
pub mod instances;
pub mod item_delivery;
mod items;
pub mod jobs;
mod kraken;
mod live;
mod maps;
pub mod menu_live;
pub mod mob_live;
pub mod moderation_staff;
mod mutation;
mod octopus;
mod packs;
pub mod parts;
pub(crate) mod plans;
mod player_console;
mod previews;
pub mod privacy;
mod sanctions;
pub mod scan;
pub mod scene_live;
mod sealing;
pub mod secrets;
pub mod social;
pub mod support;
mod system;
mod time_zone;
pub mod uploads;

use std::{collections::BTreeMap, pin::Pin, sync::Arc, time::Instant};

use atoll_types::{ApiError, ErrorCode};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub use atoll_part::PublicEvent;
pub use context::{Authority, Context, Principal, PrincipalKind};
pub use hooks::events::{EventDescriptor, publish_event};
#[cfg(unix)]
pub use kraken::PartContent;
pub use live::{Catalog, NetworkParts, PartCall, PartRuntime};
pub use mutation::{
    Applied, AuditEvent, AuditSink, Mutation, Preview, RecentReads, ReviewRules, WriteServices,
    is_stale_plan,
};
pub use plans::{ReviewerAuthority, discard_plan};
pub use previews::{RenderService, mark_render_roots};
pub use system::{SystemInfoInput, SystemInfoOutput};

pub use atoll_types::{Impact, Mode, Plan, PlanId, Risk};

/// Steps of the store-wide upgrade that belong to the operations. They are no
/// plan: `atoll_auth::STORE_MIGRATIONS` lists every step in its order.
pub mod migrations {
    use atoll_store::{Reversibility, StoreMigration};

    pub use crate::{discord::DROP_UNVERIFIED as UNVERIFIED_DISCORD, mutation::PRIVATE_AUDIENCES};
    pub use atoll_moderation::cases::INDEX_UNRESOLVED as UNRESOLVED_CASES;
    pub use atoll_store::backup::REPLAY_MIGRATION as ERASURE_REPLAY;

    /// Existing networks need no rewrite. Before storing a restored slot or
    /// incompatible reader history, fence binaries that could drop either.
    pub const WORLD_RECOVERY: StoreMigration = StoreMigration {
        id: "control.world-recovery-v1",
        summary: "Record world recovery states and incompatible server revisions",
        reversibility: Reversibility::RequiresRestore,
        batch: |_, _| Ok(None),
    };
}

/// Registry invocation after a transport resolves request metadata.
/// Omitting the mode can never commit a mutation.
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

/// A final authorization check on the selected data, in the audit transaction
/// or, for a repeated read, in a snapshot taken after the read. Read from the
/// supplied transaction so concurrent changes cannot slip in.
pub type ReadCheck =
    Arc<dyn Fn(&Context, &atoll_store::View<'_>) -> Result<(), ApiError> + Send + Sync>;

/// The counterpart of [ReadCheck] for a page. Returns the positions in `items`
/// that may no longer be shown. They are left out, as if the read had come a
/// moment later, and the others are released.
pub type RowCheck =
    Arc<dyn Fn(&Context, &atoll_store::View<'_>) -> Result<Vec<usize>, ApiError> + Send + Sync>;

/// An asynchronous query. Only operations with [Risk::Read] may register here.
pub trait ReadOperation: Operation {
    /// Additional grants protecting the returned fields. The audit writer
    /// verifies these together with the primary grant before releasing data.
    fn read_grants(_: &Self::Output) -> &'static [&'static str] {
        &[]
    }

    /// Recheck ownership, lifetime or other conditions that depend on the result.
    fn read_check(_: &Self::Output) -> Option<ReadCheck> {
        None
    }

    /// Set this together with [Self::read_rows]. Registration then checks that
    /// the output has `items` to take a row from.
    const CHECKS_ROWS: bool = false;

    /// Recheck each entry of the output's `items` by itself. The answer goes
    /// out without the entries at the returned positions.
    fn read_rows(_: &Self::Output) -> Option<RowCheck> {
        None
    }

    /// Execute a validated, authorized request without changing domain state.
    fn execute(
        &self,
        ctx: &Context,
        input: Self::Input,
    ) -> impl Future<Output = Result<Self::Output, ApiError>> + Send;
}

/// Registry metadata with static strings shared by all requests.
pub type Descriptor = Contract<'static>;

/// A contract borrowed from a built-in or a checked network generation.
pub type Contract<'a> = atoll_types::OperationDescriptor<&'a str>;

fn descriptor<O: Operation>() -> Descriptor {
    Descriptor {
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

/// Configuration errors detected before exposing an operation to clients.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RegistrationError {
    /// A persistent player-data table lacks a unique set of privacy handlers.
    #[error("incomplete privacy registry")]
    PrivacyCoverage,
    /// The name or required metadata is invalid.
    #[error("invalid operation metadata for {0:?}")]
    InvalidMetadata(&'static str),
    /// A read checks single rows, but its output has no list named `items`.
    #[error("{0} checks its rows but returns no list named items")]
    NoRows(&'static str),
    /// A read was registered as a mutation or vice versa.
    #[error("operation risk does not match handler kind for {0}")]
    WrongRisk(&'static str),
    /// Duplicate dotted name or ambiguous generated tool name.
    #[error("operation or tool name already registered for {0}")]
    Duplicate(&'static str),
}

type Response = Result<Value, ApiError>;
#[derive(Default)]
struct ReadAccess {
    grants: &'static [&'static str],
    check: Option<ReadCheck>,
    rows: Option<RowCheck>,
    /// What makes the read the same as an earlier one.
    repeat: Option<blake3::Hash>,
}

type HandlerResult = Result<(Value, ReadAccess), ApiError>;
type HandlerFuture = Pin<Box<dyn Future<Output = HandlerResult> + Send>>;
type Handler =
    Box<dyn Fn(&Contract<'_>, Context, Call) -> Result<HandlerFuture, ApiError> + Send + Sync>;

fn read<O: ReadOperation>(op: Arc<O>, ctx: Context, _: Call, input: O::Input) -> HandlerFuture {
    Box::pin(async move {
        let output = op.execute(&ctx, input).await?;
        let access = ReadAccess {
            grants: O::read_grants(&output),
            check: O::read_check(&output),
            rows: O::read_rows(&output),
            repeat: None,
        };
        if access.rows.is_some() && !O::CHECKS_ROWS {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "This operation checks its rows without declaring it",
            ));
        }
        if access.check.is_some() || access.rows.is_some() {
            ctx.service::<WriteServices>()?;
        }
        Ok((encode(output)?, access))
    })
}

/// What decides who may start a registered change.
#[derive(Clone, Copy, Debug)]
pub struct Change {
    /// Exact grant it requires.
    pub capability: &'static str,
    /// The strongest effect it can have.
    pub risk: Risk,
    /// Every plan needs a member of staff to confirm it.
    pub confirmed: bool,
}

/// Every registered change by name. The registry hands it to the operations
/// that approve changes for menu clicks or save such menus.
#[derive(Clone, Debug)]
pub struct Changes(pub BTreeMap<&'static str, Change>);

struct Entry<'a> {
    descriptor: Contract<'a>,
    handler: Handler,
    mcp_allowed: bool,
    /// Every plan needs a member of staff to confirm it.
    confirmed: bool,
    /// Longer time budget than the caller's default deadline, if any.
    budget: Option<std::time::Duration>,
}

/// A deterministic catalog with one async dispatcher per operation.
/// Finish registration before sharing it with the transports via [Arc].
#[derive(Default)]
pub struct Registry {
    entries: BTreeMap<&'static str, Entry<'static>>,
    part_cache: live::Cache,
    part_runtime: Option<Arc<dyn PartRuntime>>,
    tools: BTreeMap<String, &'static str>,
    workers: BTreeMap<&'static str, jobs::Worker>,
    maintenance: Vec<jobs::Maintenance>,
    worker_audit: Option<Arc<dyn AuditSink>>,
    render_service: RenderService,
    uploads: uploads::Uploads,
    turns: assistant::Turns,
}

impl Registry {
    /// Create an empty catalog.
    pub fn new() -> Self {
        Self::default()
    }

    /// Assistant turns in flight, shared by every transport.
    pub(crate) fn turns(&self) -> &assistant::Turns {
        &self.turns
    }

    /// Upload policy and in-flight accounting shared by every transport and
    /// by the upload sweep of the job loop. Configure it with
    /// [`uploads::Uploads::configure`].
    pub fn uploads(&self) -> &uploads::Uploads {
        &self.uploads
    }

    /// Build the shared catalog used by the local installation.
    /// Item, block, font and HUD reads use the published pack in the caller's scope.
    pub fn standard() -> Result<Self, RegistrationError> {
        let mut registry = Self::new();
        registry.register_read(system::SystemInfo {
            started: Instant::now(),
        })?;
        jobs::register(&mut registry)?;
        hooks::register(&mut registry)?;
        maps::register(&mut registry)?;
        packs::register(&mut registry)?;
        items::register(&mut registry)?;
        blocks::register(&mut registry)?;
        hud::register(&mut registry)?;
        previews::register(&mut registry)?;
        plans::register(&mut registry)?;
        kraken::register(&mut registry)?;
        octopus::register(&mut registry)?;
        sanctions::register(&mut registry)?;
        moderation_staff::register(&mut registry)?;
        chat::register(&mut registry)?;
        cases::register(&mut registry)?;
        insights::register(&mut registry)?;
        assistant::register(&mut registry)?;
        appeals::register(&mut registry)?;
        support::register(&mut registry)?;
        backups::register(&mut registry)?;
        secrets::register(&mut registry)?;
        uploads::register(&mut registry)?;
        parts::register(&mut registry)?;
        assets::register(&mut registry)?;
        build::register(&mut registry)?;
        assist::register(&mut registry)?;
        games::register(&mut registry)?;
        Ok(registry)
    }

    /// Add a typed asynchronous query.
    pub fn register_read<O: ReadOperation>(
        &mut self,
        operation: O,
    ) -> Result<(), RegistrationError> {
        checks_rows::<O>()?;
        self.insert(operation, false, true, read::<O>)
    }

    /// Add a typed query that model-facing surfaces never list or call,
    /// such as the assistant's own turns.
    /// A `budget` extends the request deadline for slow work such as a
    /// model request.
    pub(crate) fn register_read_hidden<O: ReadOperation>(
        &mut self,
        operation: O,
        budget: Option<std::time::Duration>,
    ) -> Result<(), RegistrationError> {
        checks_rows::<O>()?;
        self.insert(operation, false, false, read::<O>)?;
        if let Some(entry) = self.entries.get_mut(O::NAME) {
            entry.budget = budget;
        }
        Ok(())
    }

    /// Add a typed mutation. The host supplies [WriteServices] through [Context].
    pub fn register_mutation<O: Mutation>(
        &mut self,
        operation: O,
    ) -> Result<(), RegistrationError> {
        let mcp_allowed = !O::SENSITIVE_INPUT && !O::ONE_TIME_OUTPUT && O::NAME != "plan.approve";
        self.insert(operation, true, mcp_allowed, |op, ctx, call, input| {
            Box::pin(async move {
                let output = tokio::task::spawn_blocking(move || {
                    mutation::run(op.as_ref(), &ctx, call, input)
                })
                .await
                .map_err(|_| ApiError::new(ErrorCode::Internal, "Write worker stopped"))??;
                Ok((output, ReadAccess::default()))
            })
        })?;
        if let Some(entry) = self.entries.get_mut(O::NAME) {
            entry.confirmed = mutation::always_confirmed::<O>();
        }
        Ok(())
    }

    /// Keep an already registered operation away from model-facing surfaces.
    pub(crate) fn hide_from_models(&mut self, name: &str) {
        if let Some(entry) = self.entries.get_mut(name) {
            entry.mcp_allowed = false;
        }
    }

    /// Extend the request deadline of an already registered operation whose
    /// work grows with a file's size.
    pub(crate) fn set_budget(&mut self, name: &str, budget: std::time::Duration) {
        if let Some(entry) = self.entries.get_mut(name) {
            entry.budget = Some(budget);
        }
    }

    fn insert<O: Operation>(
        &mut self,
        operation: O,
        mutation: bool,
        mcp_allowed: bool,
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
        let descriptor = descriptor::<O>();
        if descriptor.supports_plan != mutation {
            return Err(RegistrationError::WrongRisk(name));
        }
        let tool = descriptor.tool_name();
        if self.tools.contains_key(&tool) {
            return Err(RegistrationError::Duplicate(name));
        }
        let operation = Arc::new(operation);
        let handler: Handler = Box::new(move |descriptor, ctx, call| {
            let input = decode::decode(&descriptor.input_schema, &call.input)?;
            Ok(run(operation.clone(), ctx, call, input))
        });
        self.tools.insert(tool, name);
        self.entries.insert(
            name,
            Entry {
                descriptor,
                handler,
                mcp_allowed,
                confirmed: false,
                budget: None,
            },
        );
        Ok(())
    }

    /// Complete registry for offline schema generation. Use [Self::descriptors]
    /// for discovery on any authenticated surface.
    pub fn all_descriptors(&self) -> impl Iterator<Item = &Descriptor> {
        self.entries.values().map(|e| &e.descriptor)
    }

    /// The facts about each change that decide who may start it.
    fn changes(&self) -> Changes {
        let changes = self.entries.values().filter(|e| e.descriptor.supports_plan);
        Changes(
            changes
                .map(|e| {
                    let fact = Change {
                        capability: e.descriptor.capability,
                        risk: e.descriptor.risk,
                        confirmed: e.confirmed,
                    };
                    (e.descriptor.name, fact)
                })
                .collect(),
        )
    }

    /// Look up the contract for dispatch or subscription authorization.
    /// Check its grant before exposing any metadata.
    pub fn descriptor(&self, name: &str) -> Option<&Descriptor> {
        self.entries.get(name).map(|e| &e.descriptor)
    }

    /// An authorized scan must leave even credential activity and access
    /// records untouched. Authorization failures still require an audit.
    pub fn write_free_scan(&self, name: &str) -> bool {
        name == octopus::PLAN
            && self
                .descriptor(name)
                .is_some_and(|op| op.risk == Risk::Read)
    }

    /// Exclude credential exchange and trusted approval controls from model
    /// context. The caller must additionally pass the live capability check.
    pub fn mcp_allowed(&self, name: &str) -> bool {
        self.entries
            .get(name)
            .is_some_and(|entry| entry.mcp_allowed)
    }

    /// Discover only operations visible to the caller, in stable name order.
    pub fn descriptors<'a>(
        &'a self,
        principal: &'a Principal,
    ) -> impl Iterator<Item = &'a Descriptor> {
        self.all_descriptors()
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
        self.dispatch_with_input(ctx, name, call, |_, _| Ok(()))
            .await
    }

    /// Resolve transport-managed references, such as a signed continuation,
    /// after checking access and before decoding the operation input. Rejections
    /// follow the same redaction and audit path as any other invocation.
    pub async fn dispatch_with_input(
        &self,
        ctx: &Context,
        name: &str,
        mut call: Call,
        resolve: impl FnOnce(&Contract<'_>, &mut Value) -> Result<(), ApiError>,
    ) -> Response {
        let builtin = self.entries.get(name);
        let index = if builtin.is_none() {
            self.index(ctx).map_err(|error| ctx.annotate(error))?
        } else {
            None
        };
        let contributed = live::entry(&index, name);
        let selected: Option<&Entry<'_>> = match &contributed {
            Some(part) => Some(part),
            None => builtin,
        };
        let target = sanctions::audit_target(name, &call.input)
            .or_else(|| chat::audit_target(name, &call.input))
            .or_else(|| cases::audit_target(name, &call.input))
            .or_else(|| appeals::audit_target(name, &call.input))
            .or_else(|| support::audit_target(name, &call.input))
            .or_else(|| instances::audit_target(name, &call.input))
            .or_else(|| mutation::player_target(name, &call.input))
            .or_else(|| live::player_target(&index, name, &call.input));
        let idle_exchange = instances::idle_exchange(name, &call.input);
        let mode = call.mode;
        let mut repeat = None;
        // Agent surfaces audit every call with redacted arguments. Redact the
        // caller's own input before any transport reference is resolved.
        let audited;
        let ctx = match (ctx.agent_surface(), selected) {
            (Some(surface), Some(entry)) => {
                let mut request = ctx.clone();
                request.audit_request = Some(audit::AuditRequest {
                    surface: surface.into(),
                    tool: entry.descriptor.tool_name(),
                    mode,
                    // A part's schema cannot mark caller data as safe audit text.
                    params: if contributed.is_some() {
                        Value::Null
                    } else {
                        audit::redact(&entry.descriptor.input_schema, &call.input)
                    },
                });
                audited = request;
                &audited
            }
            _ => ctx,
        };
        let result = async {
            let entry = selected.ok_or_else(|| {
                if call.plan_id.is_some() && call.mode == Mode::Apply {
                    ApiError::new(ErrorCode::Conflict, "This operation is no longer active. Check the installed parts and create a new plan")
                } else {
                    ApiError::new(ErrorCode::NotFound, "Unknown operation")
                }
            })?;
            ctx.principal
                .authorize(entry.descriptor.capability, None)
                .map_err(|error| scope_advice(error, &ctx.principal, &entry.descriptor))?;
            ctx.check_deadline()?;
            if call.mode == Mode::Apply && let Some(id) = call.plan_id {
                mutation::check_plan_generation(ctx, id)?;
            }
            resolve(&entry.descriptor, &mut call.input)?;
            if contributed.is_none() {
                repeat = mutation::repeated_input(name, &call.input);
            }
            let mut request = ctx.clone();
            if (name.starts_with("upload.") || name == "part.fetch")
                && request.service::<uploads::Uploads>().is_err()
            {
                request = request.with_service(self.uploads.clone());
            }
            if let Some(budget) = entry.budget {
                request.deadline = request.deadline.max(Instant::now() + budget);
            }
            if matches!(name, "webhook.create" | "webhook.update") {
                request = request.with_service(self.public_events(ctx)?);
            }
            if name == "system.info" {
                request.operation_count = self.catalog(ctx)?.descriptors().len();
            }
            if matches!(name, "part.list" | "part.inspect") {
                request = request.with_service(self.part_problems(ctx)?);
            }
            if name.starts_with("part.studio.") {
                request = request.with_service(self.catalog(ctx)?.directory());
            }
            // Menus name changes too, so whoever saves or releases one asks.
            if name == control::MENU_ACTIONS_APPROVE
                || matches!(
                    entry.descriptor.capability,
                    "cms.write" | "content.read" | "content.publish"
                )
            {
                request = request.with_service(self.changes());
            }
            let deadline = request.deadline;
            let handler = (entry.handler)(&entry.descriptor, request, call)?;
            tokio::time::timeout_at(deadline.into(), handler)
                .await
                .map_err(|_| context::timeout())?
        }
        .await;
        let (mut result, access) = match result {
            Ok((output, access)) => (Ok(output), access),
            Err(error) => (Err(error), ReadAccess::default()),
        };
        // KR-041 requires a write-free scan even for unsupported sources.
        // Keep access denials on the normal audit path.
        let denied = result.as_ref().is_err_and(|error| {
            matches!(
                error.code,
                ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::RateLimited
            )
        });
        if self.write_free_scan(name) && !denied {
            return result.map_err(|error| ctx.annotate(error));
        }
        // A node polls for relayed work every tick. Only exchanges that carry
        // a response, a request or a console line belong in the audit trail.
        // Current values and handed-over clicks are no access to protected
        // data either. What a click runs has an audit row of its own.
        // Studio asks for the step of a running turn every second. The turn
        // itself is recorded when it ends, unless its connection broke before.
        // A successful secret handoff already committed its audit row in the
        // transaction that checked the current assignment and pinned versions.
        if (idle_exchange && result.as_ref().is_ok_and(instances::idle_work))
            || ([
                control::NODE_LIVE,
                control::NODE_SECRETS,
                assistant::PROGRESS,
            ]
            .contains(&name)
                && result.is_ok())
        {
            return result.map_err(|error| ctx.annotate(error));
        }
        // Successful changes are audited inside apply. Denials and privileged
        // reads need their own transaction, even if a mutation rolled back.
        // Agent surfaces also record each successful dry-run and plan.
        let agent_preview = ctx.agent_surface().is_some() && mode != Mode::Apply;
        if let Some(entry) = selected
            && let Ok(services) = ctx.service::<WriteServices>()
            && (entry.descriptor.risk == Risk::Read || result.is_err() || agent_preview)
        {
            let plan = result
                .as_ref()
                .ok()
                .filter(|_| entry.descriptor.supports_plan && mode == Mode::Plan)
                .and_then(|plan| {
                    let id = serde_json::from_value(plan["plan_id"].clone()).ok()?;
                    Some((id, plan["digest"].as_str()?.to_owned()))
                });
            let stale = services
                .audit_access(
                    ctx,
                    &entry.descriptor,
                    target.or_else(|| mutation::resolved_target(name, result.as_ref().ok()?)),
                    result.as_ref().err().map(|e| e.code),
                    plan,
                    ReadAccess { repeat, ..access },
                )
                .await
                .map_err(|error| ctx.annotate(error))?;
            if let Ok(output) = &mut result
                && let Some(items) = output.get_mut("items").and_then(Value::as_array_mut)
            {
                let mut index = 0;
                items.retain(|_| {
                    index += 1;
                    !stale.contains(&(index - 1))
                });
            }
        }
        result.map_err(|error| ctx.annotate(error))
    }
}

fn checks_rows<O: ReadOperation>() -> Result<(), RegistrationError> {
    let listed = |schema: &Value| schema["properties"]["items"]["type"] == "array";
    if O::CHECKS_ROWS && !listed(&descriptor::<O>().output_schema) {
        return Err(RegistrationError::NoRows(O::NAME));
    }
    Ok(())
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

/// Some grants only exist without a selected scope, others only inside a
/// network. Say so, instead of leaving the caller to look for a missing role.
fn scope_advice(error: ApiError, principal: &Principal, op: &Contract<'_>) -> ApiError {
    if error.code != ErrorCode::Forbidden || principal.kind() != PrincipalKind::Staff {
        return error;
    }
    let grant = |prefixes: &[&str]| prefixes.iter().any(|p| op.capability.starts_with(p));
    // Content history reads the audit trail of one network, so leaving the
    // scope would not help there.
    if principal.scope != "local" && grant(&["auth.", "audit."]) && !op.name.starts_with("kraken.")
    {
        error.with_guidance(
            "This operation covers the whole installation and is refused while a scope is selected. Repeat it without X-Atoll-Scope (CLI: without --scope). Your role also needs its capability.",
        )
    } else if !principal.scope.starts_with("network:")
        && grant(&["players.", "privacy.", "insights.", "parts."])
    {
        error.with_guidance(context::NETWORK_ADVICE)
    } else {
        error
    }
}

fn encode(value: impl Serialize) -> Response {
    serde_json::to_value(value)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Could not encode operation result"))
}
