//! Public wire types for permission-checked inspection and export of audit history.

use atoll_types::{Cursor, ErrorCode, OperationId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{PlanId, PrincipalKind, Risk};

/// Result of an audited request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// A mutation committed or a privileged read succeeded.
    Success,
    /// Authentication or authorization failed.
    Denied,
    /// The operation failed for another reason.
    Failed,
}

/// Allowlisted metadata. Never include request bodies, results, or error messages.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AuditMetadata {
    /// Declared risk of the operation.
    pub risk: Option<Risk>,
    /// Reviewed plan for a managed mutation.
    pub plan_id: Option<PlanId>,
    /// Fingerprint of the reviewed plan.
    pub digest: Option<String>,
    /// Opaque identifier of the staff member who approved a protected action.
    pub approved_by: Option<String>,
    /// Stable error category for an unsuccessful attempt.
    pub reason: Option<ErrorCode>,
}

/// One immutable, redacted record in commit order.
#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AuditRow {
    /// Opaque identifier of the acting principal.
    pub actor: String,
    /// Which type of identity acted.
    pub kind: PrincipalKind,
    /// Opaque reference to the delegation, if applicable.
    pub delegation: Option<String>,
    /// Registered operation name.
    pub operation: String,
    /// Authorization scope under which access was checked.
    pub scope: String,
    /// Opaque resource reference or resource class.
    pub target: String,
    /// Identifier shared with the operation result and related events.
    pub request_id: OperationId,
    /// UTC time of the event.
    pub timestamp: Timestamp,
    /// Whether the action succeeded, was denied, or otherwise failed.
    pub outcome: Outcome,
    /// Reviewed plan and redacted decision details.
    pub metadata: AuditMetadata,
}

/// Exact-match filters combined with AND, in reverse commit order. A bounded
/// scan can return a short or empty page. Follow the cursor until it is absent.
#[derive(Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AuditQuery {
    /// Opaque actor identifier.
    pub actor: Option<String>,
    /// Principal type.
    pub kind: Option<PrincipalKind>,
    /// Opaque delegation reference.
    pub delegation: Option<String>,
    /// Registered operation name.
    pub operation: Option<String>,
    /// Exact authorization scope.
    pub scope: Option<String>,
    /// Opaque target reference.
    pub target: Option<String>,
    /// Request to trace.
    pub request_id: Option<OperationId>,
    /// Result category.
    pub outcome: Option<Outcome>,
    /// Inclusive UTC lower bound.
    pub from: Option<Timestamp>,
    /// Exclusive UTC upper bound.
    pub until: Option<Timestamp>,
    /// Maximum records to return, from 1 to 100. Defaults to 50.
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u16>,
    /// Continuation returned for the same filters.
    pub cursor: Option<Cursor>,
}

/// A machine-readable page for export, using the same filters and bounded
/// continuation as inspection. Every page requires an independent export grant.
#[derive(Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct AuditExport(pub AuditQuery);

// Keep selectors, staff references, scope and approval metadata out of diagnostics.
impl std::fmt::Debug for AuditQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditQuery")
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for AuditRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditRow")
            .field("kind", &self.kind)
            .field("outcome", &self.outcome)
            .field("metadata", &self.metadata)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for AuditMetadata {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditMetadata")
            .field("risk", &self.risk)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}
