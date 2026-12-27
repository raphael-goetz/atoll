use crate::{ApiError, Cursor, GroupId, NetworkId, OperationId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

crate::define_id!(PlanId, "plan");

/// Exact resource boundary. An omitted assignment scope grants installation-wide access.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Scope {
    /// A single network.
    Network(NetworkId),
    /// A single group.
    Group(GroupId),
    /// A single content namespace.
    Namespace(String),
}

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

/// Reviewable effects of a change. Include only information the requester may see.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct Impact {
    /// Domain-specific field changes, including before and after values.
    pub changes: Value,
    /// Stable references to affected resources.
    pub resources: Vec<String>,
    /// Expected number of affected players, if known.
    pub affected_players: Option<u64>,
    /// Unresolved warnings to review.
    pub warnings: Vec<String>,
    /// Estimated cost or resource consumption.
    pub cost: Option<String>,
    /// Migration requirements and expected disruption.
    pub migration: Option<String>,
    /// Required human decisions. Unknown approval policies fail closed.
    pub approvals: Vec<String>,
    /// Recovery or rollback instructions.
    pub recovery: Vec<String>,
}

/// A reviewable plan. Apply with the same operation, identity, scope and input.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    /// Opaque reference to pass back on apply.
    pub plan_id: PlanId,
    /// BLAKE3 digest of the request, preconditions, effects and expiry.
    pub digest: String,
    /// UTC instant after which the caller must plan again.
    pub expires_at: Timestamp,
    /// Effects to review before applying.
    pub impact: Impact,
}

/// Machine-readable operation metadata. Schemas describe the wire types in
/// their actual direction, including asymmetric serde attributes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OperationDescriptor<S = String> {
    /// Stable dotted name.
    pub name: S,
    /// Contract version.
    pub version: u32,
    /// Short discovery label.
    pub summary: S,
    /// Detailed usage and effects.
    pub description: S,
    /// Required grant.
    pub capability: S,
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

impl<S: AsRef<str>> OperationDescriptor<S> {
    /// The MCP spelling, checked for collisions on registration.
    pub fn tool_name(&self) -> String {
        self.name.as_ref().replace('.', "_")
    }
}

/// A v1 operation invocation. Omitting the mode can never commit a mutation.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CallRequest {
    /// Operation-specific JSON, defaulting to an empty object.
    pub input: Value,
    /// Execution phase.
    pub mode: Mode,
    /// Required for applying mutations.
    pub plan_id: Option<PlanId>,
    /// Reuse this request ID to recover the receipt of an uncertain apply.
    pub idempotency_key: Option<OperationId>,
    /// Continue a bounded read with the same arguments.
    pub cursor: Option<Cursor>,
}

impl Default for CallRequest {
    fn default() -> Self {
        Self {
            input: json!({}),
            mode: Mode::DryRun,
            plan_id: None,
            idempotency_key: None,
            cursor: None,
        }
    }
}

/// Successful invocation. Outputs may contain one-time credential material.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct CallResponse<T = Value> {
    /// Operation-specific result, dry-run impact or plan.
    pub output: T,
    /// Correlation ID for this request and its receipt.
    pub trace_id: OperationId,
    /// Concise registry description of the result.
    pub summary: String,
    /// Pass this handle back with unchanged input to retrieve the next page.
    pub next_cursor: Option<Cursor>,
    /// Immutable content reference for the complete list behind a paginated
    /// read. All pages of one result carry the same BLAKE3 digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
}

/// Session-bound proof required on cookie-authenticated POST requests.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct CsrfToken {
    /// Submit in the X-Atoll-CSRF header.
    pub csrf: String,
}

/// Request a stream of authorized committed changes to one registered operation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventSubscription {
    /// Dotted mutation name.
    pub operation: String,
    /// Exclusive outbox position. Zero starts at the beginning.
    #[serde(default)]
    pub after: u64,
}

/// Short-lived single-use WebSocket upgrade credential.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct EventTicket {
    /// Offer as a ticket-prefixed subprotocol, never in the request URL.
    pub ticket: String,
}

/// Public metadata of one committed mutation. No operation arguments or results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EventEnvelope {
    /// Immutable event identity, independent of user-supplied request keys.
    pub id: OperationId,
    /// Persist after processing and pass as the exclusive resume position.
    pub cursor: u64,
    /// Dotted operation name.
    pub operation: String,
    /// Outbox topic.
    pub topic: String,
}

/// Server-to-client WebSocket message.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventFrame {
    /// Committed change.
    Event(EventEnvelope),
    /// The acknowledgement window was exhausted. Reconnect from the last processed event.
    Reset {
        /// Last acknowledged cursor as observed by the server.
        after: u64,
    },
    /// Terminal subscription failure.
    Error(ApiError),
}

/// Acknowledge one delivered event in order.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventAck {
    /// Cursor of the oldest unacknowledged event.
    pub cursor: u64,
}
