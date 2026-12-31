use std::{
    any::{Any, TypeId},
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_store::WriteTx;
use atoll_types::{ApiError, ErrorCode, OperationId, TokenId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Plan, PlanId};

/// The picture source is shared by every map on this installation.
pub(crate) const PICTURE_SETTINGS: &str = "maps.pictures.manage";

/// Credential audience, assigned by the trusted host.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKind {
    /// Unauthenticated login exchange only.
    Anonymous,
    /// Local process without a staff credential.
    Local,
    /// Interactive staff session.
    Staff,
    /// Personal API credential.
    Api,
    /// Enrolled node.
    Node,
    /// Enrolled game server.
    Server,
    /// Delegated MCP client.
    Agent,
}

/// Recheck the live credential and grants, using the supplied transaction
/// during apply. Implementations must also bind the original subject and scope.
pub trait Authority: Send + Sync + 'static {
    /// Opaque rotation marker, never the secret or its verifier.
    fn generation(&self) -> Option<String> {
        None
    }

    /// Revision of the policy ceiling applied to this credential.
    fn policy_revision(&self) -> String {
        String::new()
    }

    /// Reject changed, expired or revoked authority.
    fn check(
        &self,
        principal: &Principal,
        capability: &str,
        tx: Option<&WriteTx>,
    ) -> Result<(), ApiError>;
}

/// An authenticated, opaque subject and its effective grants in one scope.
/// Resolve it again for every request. A grant that ends counts at once, and
/// a new one from the next request on.
#[derive(Clone)]
pub struct Principal {
    /// Stable, non-personal subject identifier supplied by the authenticator.
    pub id: String,
    /// Network, project or environment to which these grants apply.
    pub scope: String,
    capabilities: BTreeSet<String>,
    kind: PrincipalKind,
    credential: Option<TokenId>,
    authority: Option<Arc<dyn Authority>>,
}

impl std::fmt::Debug for Principal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Principal")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl Principal {
    /// Build a local principal. An empty set grants no access.
    pub fn new(
        id: impl Into<String>,
        capabilities: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            id: id.into(),
            scope: "local".into(),
            capabilities: capabilities.into_iter().map(Into::into).collect(),
            kind: PrincipalKind::Local,
            credential: None,
            authority: None,
        }
    }

    /// Only the login exchange is available before authentication.
    pub fn anonymous() -> Self {
        Self {
            kind: PrincipalKind::Anonymous,
            ..Self::new("anonymous", ["auth.login"])
        }
    }

    /// Attach the trusted authenticator's proof to a scoped identity.
    pub fn authenticated(
        mut self,
        kind: PrincipalKind,
        credential: TokenId,
        authority: impl Authority,
    ) -> Self {
        self.kind = kind;
        self.credential = Some(credential);
        self.authority = Some(Arc::new(authority));
        self
    }

    /// How this caller authenticated.
    pub fn kind(&self) -> PrincipalKind {
        self.kind
    }

    /// Non-secret credential reference for logout and attribution.
    pub fn credential(&self) -> Option<TokenId> {
        self.credential
    }

    /// Non-secret generation label for binding durable work to a credential.
    pub fn generation(&self) -> Option<String> {
        self.authority.as_ref().and_then(|a| a.generation())
    }

    /// Policy version associated with this authenticated request.
    pub fn policy_revision(&self) -> String {
        self.authority
            .as_ref()
            .map(|a| a.policy_revision())
            .unwrap_or_default()
    }

    /// Check an exact capability. There are no implicit administrator grants.
    pub fn allows(&self, capability: &str) -> bool {
        self.authorize(capability, None).is_ok()
    }

    /// Protect optional fields throughout a review. Losing access between
    /// preview and storage must not remove the field's protection. This only
    /// selects a required grant. The registry checks it against live authority.
    pub(crate) fn review_grant(&self, capability: &str) -> Option<String> {
        self.capabilities.get(capability).cloned()
    }

    /// Check a grant in the transaction of a [`crate::ReadCheck`].
    pub fn allows_in(&self, capability: &str, tx: &atoll_store::View<'_>) -> bool {
        self.authorize(capability, tx.writer()).is_ok()
    }

    pub(crate) fn authorize(&self, capability: &str, tx: Option<&WriteTx>) -> Result<(), ApiError> {
        if self.id.trim().is_empty()
            || self.scope.trim().is_empty()
            || !self.capabilities.contains(capability)
            || (self.scope != "local"
                && (capability.starts_with("backups.") || capability == PICTURE_SETTINGS))
        {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Operation not permitted",
            ));
        }
        if let Some(authority) = &self.authority {
            authority.check(self, capability, tx)?;
        }
        Ok(())
    }

    /// Check a grant that an operation needs besides its own capability. The
    /// catalog shows only that capability, so the refusal names the other one.
    pub(crate) fn authorize_related(
        &self,
        grant: &str,
        tx: Option<&WriteTx>,
    ) -> Result<(), ApiError> {
        self.authorize(grant, tx).map_err(|error| {
            if error.code == ErrorCode::Forbidden && error.guidance().is_none() {
                error.with_guidance(format!(
                    "This also needs {grant}. Ask for a role in this scope that has it."
                ))
            } else {
                error
            }
        })
    }
}

#[derive(Clone)]
pub(crate) struct Approval {
    pub(crate) reviewer: Principal,
    pub(crate) plan_id: PlanId,
    pub(crate) digest: String,
}

type Services = HashMap<TypeId, Arc<dyn Any + Send + Sync>>;

/// Request metadata and trusted services supplied by the host, never by JSON.
#[derive(Clone)]
pub struct Context {
    /// Identity and effective capabilities at the time of this request.
    pub principal: Principal,
    /// Retry with the same ID to retrieve a committed apply receipt.
    pub request_id: OperationId,
    /// Monotonic time budget shared with the operation.
    pub deadline: Instant,
    services: Arc<Services>,
    pub(crate) approval: Option<Approval>,
    pub(crate) committing: Option<(PlanId, String)>,
    pub(crate) operation_count: usize,
    pub(crate) approval_token: Option<ApprovalToken>,
    pub(crate) audit_request: Option<crate::audit::AuditRequest>,
}

/// Trusted marker for a model-facing surface. Installed by the host, never
/// derived from request data, and retained by [Context::fresh].
pub(crate) struct AgentSurface(pub(crate) &'static str);

/// A plan approval token presented on apply. Never logged or audited.
#[derive(Clone)]
pub(crate) struct ApprovalToken(pub(crate) String);

impl Context {
    /// Start a request with a fresh ID and a 30-second budget.
    pub fn new(principal: Principal) -> Self {
        Self {
            principal,
            request_id: OperationId::generate(),
            deadline: Instant::now() + Duration::from_secs(30),
            services: Arc::default(),
            approval: None,
            committing: None,
            operation_count: 0,
            approval_token: None,
            audit_request: None,
        }
    }

    /// Mark every request on this connection as coming from a model-facing
    /// surface such as `mcp`. Plans then return a single-use approval token,
    /// apply requires that token, and dry-runs and plans are audited too,
    /// with redacted arguments.
    pub fn with_agent_surface(self, surface: &'static str) -> Self {
        self.with_service(AgentSurface(surface))
    }

    /// The trusted agent surface of this connection, if any.
    pub fn agent_surface(&self) -> Option<&'static str> {
        self.service::<AgentSurface>().ok().map(|surface| surface.0)
    }

    /// Record where a trusted host took this request from. The audit rows of
    /// the request carry it. Pass only opaque references, never names.
    pub fn with_audit_request(mut self, request: crate::audit::AuditRequest) -> Self {
        self.audit_request = Some(request);
        self
    }

    /// Present the approval token returned with a plan. The registry checks it
    /// against the stored plan, its normalized input and this caller at commit.
    pub fn with_approval_token(mut self, token: impl Into<String>) -> Self {
        self.approval_token = Some(ApprovalToken(token.into()));
        self
    }

    /// Attach an explicit staff confirmation from a trusted interactive
    /// surface. Never construct this from a reviewer ID in the request body.
    /// The registry rechecks both parties in the commit transaction.
    pub fn with_approval(self, plan: &Plan, reviewer: &Principal) -> Self {
        self.with_confirmation(plan.plan_id, &plan.digest, reviewer)
    }

    /// Bind an interactive staff confirmation to the exact plan shown to the
    /// reviewer. Apply verifies the digest against the stored plan in the write transaction.
    pub fn with_confirmation(
        mut self,
        plan_id: PlanId,
        digest: &str,
        reviewer: &Principal,
    ) -> Self {
        self.approval = Some(Approval {
            reviewer: reviewer.clone(),
            plan_id,
            digest: digest.to_owned(),
        });
        self
    }

    /// A read-only local demo identity, until authenticated profiles are available.
    pub fn local() -> Self {
        Self::new(Principal::new("local", ["system.read"]))
    }

    /// Start another request on the same connection, retaining its services.
    pub fn fresh(&self) -> Self {
        Self {
            services: self.services.clone(),
            ..Self::new(self.principal.clone())
        }
    }

    /// Verified plan identity available only inside the mutation commit.
    pub fn committing_plan(&self) -> Option<(PlanId, &str)> {
        self.committing
            .as_ref()
            .map(|(id, digest)| (*id, digest.as_str()))
    }

    /// Attach or replace a service keyed by its concrete Rust type.
    pub fn with_service<T: Send + Sync + 'static>(mut self, service: T) -> Self {
        Arc::make_mut(&mut self.services).insert(TypeId::of::<T>(), Arc::new(service));
        self
    }

    /// Borrow a required service without disclosing its implementation on failure.
    pub fn service<T: Send + Sync + 'static>(&self) -> Result<&T, ApiError> {
        self.services
            .get(&TypeId::of::<T>())
            .and_then(|service| service.downcast_ref())
            .ok_or_else(|| ApiError::new(ErrorCode::Unavailable, "Required service unavailable"))
    }

    /// Correlate a transport or operation error with this request.
    pub fn annotate(&self, error: ApiError) -> ApiError {
        error.with_trace(self.request_id)
    }

    pub(crate) fn check_deadline(&self) -> Result<(), ApiError> {
        if Instant::now() >= self.deadline {
            return Err(timeout());
        }
        Ok(())
    }
}

/// Next step when an operation works on one network and none is selected.
pub(crate) const NETWORK_ADVICE: &str = "Select a network: send the header X-Atoll-Scope: {\"network\":\"<network ID>\"} (CLI: --scope '{\"network\":\"<network ID>\"}'). network.directory shows the IDs. Your role also needs the operation's capability there.";

/// Point out the missing network when `error` comes from a principal without
/// one. Other refusals keep their own advice.
pub(crate) fn needs_network(error: ApiError, principal: &Principal) -> ApiError {
    if principal.scope.starts_with("network:") {
        error
    } else {
        error.with_guidance(NETWORK_ADVICE)
    }
}

pub(crate) fn timeout() -> ApiError {
    let mut error = ApiError::new(ErrorCode::Unavailable, "Request deadline elapsed");
    error.retryable = true;
    error
}
