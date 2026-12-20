use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Call, Context, Descriptor, Mode, Operation, PrincipalKind, Response, Risk,
    audit::{AuditMetadata, AuditRow, Outcome},
    encode,
};

atoll_types::define_id!(PlanId, "plan");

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

/// The deterministic result of inspecting a mutation against one snapshot.
pub struct Preview {
    /// Revisions, dependency pins, artifacts, policy and other commit preconditions.
    /// This value contributes to the digest but is never sent to the caller.
    pub observed: Value,
    /// The public dry-run result.
    pub impact: Impact,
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

/// A mutation with a side-effect-free preview and a short transactional commit.
/// Both methods run on a blocking worker. Stage external work through the outbox.
pub trait Mutation: Operation {
    /// Protect low-entropy inputs against offline guessing from plan fingerprints.
    const SENSITIVE_INPUT: bool = false;
    /// Never persist a bearer secret in the retry receipt.
    const ONE_TIME_OUTPUT: bool = false;
    /// Require a staff confirmation even for non-production changes.
    const HUMAN_CONFIRMATION: bool = false;

    /// Stage expensive work outside the exclusive transaction on apply.
    /// Verify any staged preconditions again inside the transaction.
    fn prepare(&self, ctx: &Context, _: &Self::Input) -> Result<Context, ApiError> {
        Ok(ctx.clone())
    }

    /// Redacted resource reference. Never use free-form input as an audit target.
    fn audit_target(_: &Self::Output, impact: &Impact) -> String {
        if impact.resources.is_empty() {
            return Self::NAME.into();
        }
        let mut hash = blake3::Hasher::new();
        for resource in &impact.resources {
            hash.update(&(resource.len() as u64).to_le_bytes());
            hash.update(resource.as_bytes());
        }
        hash.finalize().to_hex().to_string()
    }

    /// Inspect every dependency of the change, including policy and revisions.
    /// Called again inside the apply transaction before comparing digests.
    fn preview(
        &self,
        ctx: &Context,
        input: &Self::Input,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError>;

    /// Stage the validated change in this transaction. Never commit externally.
    fn apply(
        &self,
        ctx: &Context,
        input: Self::Input,
        tx: &mut WriteTx,
    ) -> Result<Self::Output, ApiError>;
}

/// Redacted record of one committed change. Inputs and outputs are excluded.
#[derive(Debug, Serialize)]
pub struct AuditEvent<'a> {
    /// Opaque authenticated subject.
    pub actor: &'a str,
    /// How the caller authenticated.
    pub kind: PrincipalKind,
    /// Opaque credential reference, if delegated.
    pub delegation: Option<String>,
    /// Opaque reference to the affected resource.
    pub target: String,
    /// Staff member who confirmed this exact plan.
    pub approved_by: Option<&'a str>,
    /// Scope in which the change was authorized.
    pub scope: &'a str,
    /// Correlation and retry ID.
    pub request_id: OperationId,
    /// Stable dotted operation name.
    pub operation: &'static str,
    /// Risk classification at commit.
    pub risk: Risk,
    /// Reviewed plan.
    pub plan_id: PlanId,
    /// Digest of the verified plan.
    pub digest: &'a str,
    /// UTC time of the change.
    pub timestamp: Timestamp,
}

/// Host-provided audit integration. A failure rolls back the entire change.
pub trait AuditSink: Send + Sync + 'static {
    /// Stage the audit record in the supplied transaction.
    fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError>;

    /// Record reads and rejected attempts separately from accepted changes.
    fn access(&self, _tx: &mut WriteTx, _row: AuditRow) -> Result<(), ApiError> {
        Ok(())
    }
}

/// Install once with [Context::with_service] on a write-capable host.
pub struct WriteServices {
    store: Store,
    audit: Arc<dyn AuditSink>,
    /// Lifetime of newly issued plans. Defaults to five minutes.
    pub plan_ttl: Duration,
}

impl WriteServices {
    /// Use the control process's existing store and transactional audit sink.
    pub fn new(store: Store, audit: impl AuditSink) -> Self {
        Self {
            store,
            audit: Arc::new(audit),
            plan_ttl: Duration::from_secs(300),
        }
    }

    pub(crate) async fn audit_access(
        &self,
        ctx: &Context,
        op: &Descriptor,
        reason: Option<ErrorCode>,
    ) -> Result<(), ApiError> {
        let mut row = AuditRow {
            actor: ctx.principal.id.clone(),
            kind: ctx.principal.kind(),
            delegation: ctx.principal.credential().map(|id| id.to_string()),
            operation: op.name.into(),
            target: op.name.into(),
            scope: ctx.principal.scope.clone(),
            request_id: ctx.request_id,
            timestamp: Timestamp::now(),
            outcome: match reason {
                None => Outcome::Success,
                Some(ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::RateLimited) => {
                    Outcome::Denied
                }
                Some(_) => Outcome::Failed,
            },
            metadata: AuditMetadata {
                risk: Some(op.risk),
                reason,
                ..Default::default()
            },
        };
        let store = self.store.clone();
        let audit = self.audit.clone();
        let principal = ctx.principal.clone();
        let capability = op.capability;
        tokio::task::spawn_blocking(move || {
            store.write(|tx| {
                // A revocation may have committed while a read was running. Check
                // again in the audit transaction before releasing its result.
                let decision = if reason.is_none() {
                    principal.authorize(capability, Some(tx))
                } else {
                    Ok(())
                };
                if let Err(error) = &decision {
                    row.outcome = Outcome::Denied;
                    row.metadata.reason = Some(error.code);
                }
                audit.access(tx, row)?;
                Ok(decision)
            })
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Audit worker stopped"))??
    }
}

// Store only fingerprints for pending plans. Previews may contain sensitive
// state and must always be recomputed under the caller's current authority.
#[derive(Serialize, Deserialize)]
struct Pending {
    request: String,
    digest: String,
    expires_at: Timestamp,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    request: String,
    plan_id: PlanId,
    output: Value,
}

const PLANS: Table<PlanId, Pending> = Table::new("ops.plans", 1);
const RECEIPTS: Table<(String, String, OperationId), Receipt> = Table::new("ops.receipts", 1);

fn digest(data: impl Serialize) -> Result<String, ApiError> {
    fingerprint(data, false)
}

fn fingerprint(data: impl Serialize, sensitive: bool) -> Result<String, ApiError> {
    let mut value = encode(data)?;
    // Stay deterministic even when another crate enables serde_json/preserve_order.
    value.sort_all_objects();
    let bytes = serde_json::to_vec(&value)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Could not fingerprint plan"))?;
    // A public, fast digest containing a password would be an offline verifier.
    // A restart deliberately invalidates pending credential plans.
    static KEY: LazyLock<Result<[u8; 32], getrandom::Error>> = LazyLock::new(|| {
        let mut key = [0; 32];
        getrandom::fill(&mut key)?;
        Ok(key)
    });
    let hash = if sensitive {
        let key = KEY.as_ref().map_err(|_| {
            ApiError::new(ErrorCode::Unavailable, "Fingerprint service unavailable")
        })?;
        blake3::keyed_hash(key, &bytes)
    } else {
        blake3::hash(&bytes)
    };
    Ok(hash.to_hex().to_string())
}

fn inspect<O: Mutation>(
    op: &O,
    ctx: &Context,
    input: &O::Input,
    state: &impl ReadTransaction,
) -> Result<Preview, ApiError> {
    let mut preview = op.preview(ctx, input, state)?;
    if matches!(O::RISK, Risk::Destructive | Risk::Production) {
        preview.impact.approvals.push("ops.production".into());
    } else if O::HUMAN_CONFIRMATION
        || matches!(O::CAPABILITY, "moderation.sanction" | "support.respond")
    {
        preview.impact.approvals.push("Human confirmation".into());
    }
    Ok(preview)
}

fn plan_digest(
    request: &str,
    preview: &Preview,
    expires_at: Timestamp,
) -> Result<String, ApiError> {
    digest((request, &preview.observed, &preview.impact, expires_at))
}

fn conflict() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Plan missing, changed or expired. Create a new plan",
    )
}

pub(super) fn run<O: Mutation>(op: &O, ctx: &Context, call: Call, input: O::Input) -> Response {
    ctx.check_deadline()?;
    if (call.mode == Mode::Apply) != call.plan_id.is_some() {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Apply requires plan_id. Omit it for dry-run and plan",
        ));
    }
    let services = ctx.service::<WriteServices>()?;
    let request = fingerprint(
        (
            O::NAME,
            O::VERSION,
            O::RISK,
            O::CAPABILITY,
            &ctx.principal.id,
            &ctx.principal.scope,
            ctx.principal.kind(),
            ctx.principal.credential(),
            &call.input,
        ),
        O::SENSITIVE_INPUT,
    )?;

    if let Some(plan_id) = call.plan_id {
        let prepared = op.prepare(ctx, &input)?;
        return services.apply(op, &prepared, input, plan_id, request);
    }
    let preview = services
        .store
        .read(|snapshot| Ok(inspect(op, ctx, &input, snapshot)?))?;
    if call.mode == Mode::DryRun {
        return encode(preview.impact);
    }
    let expires_at = Timestamp::now()
        .checked_add(services.plan_ttl)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Invalid plan lifetime"))?;
    let plan = Plan {
        plan_id: PlanId::generate(),
        digest: plan_digest(&request, &preview, expires_at)?,
        expires_at,
        impact: preview.impact,
    };
    let pending = Pending {
        request,
        digest: plan.digest.clone(),
        expires_at,
    };
    services.store.write(|tx| {
        ctx.check_deadline()?;
        tx.put(PLANS, &plan.plan_id, &pending, Some(0))?;
        Ok(())
    })?;
    encode(plan)
}

impl WriteServices {
    fn apply<O: Mutation>(
        &self,
        op: &O,
        ctx: &Context,
        input: O::Input,
        plan_id: PlanId,
        request: String,
    ) -> Response {
        let key = (
            ctx.principal.id.clone(),
            ctx.principal.scope.clone(),
            ctx.request_id,
        );
        self.store
            .write(|tx| {
                ctx.check_deadline()?;
                ctx.principal.authorize(O::CAPABILITY, Some(tx))?;
                if let Some(receipt) = tx.get(RECEIPTS, &key)? {
                    if receipt.value.request == request && receipt.value.plan_id == plan_id {
                        if O::ONE_TIME_OUTPUT {
                            return Err(ApiError::new(
                                ErrorCode::Conflict,
                                "Credential already issued",
                            )
                            .into());
                        }
                        return Ok(receipt.value.output);
                    }
                    return Err(ApiError::new(
                        ErrorCode::Conflict,
                        "Request ID already used for a different change",
                    )
                    .into());
                }

                let pending = tx.get(PLANS, &plan_id)?.ok_or_else(conflict)?.value;
                if pending.request != request || pending.expires_at <= Timestamp::now() {
                    return Err(conflict().into());
                }
                let preview = inspect(op, ctx, &input, tx)?;
                if pending.digest != plan_digest(&request, &preview, pending.expires_at)?
                    || pending.expires_at <= Timestamp::now()
                {
                    return Err(conflict().into());
                }
                let approved_by =
                    check_approval::<O>(ctx, tx, plan_id, &pending.digest, &preview.impact)?;

                ctx.check_deadline()?;
                let output = op.apply(ctx, input, tx)?;
                let event = AuditEvent {
                    actor: &ctx.principal.id,
                    kind: ctx.principal.kind(),
                    delegation: ctx.principal.credential().map(|id| id.to_string()),
                    target: O::audit_target(&output, &preview.impact),
                    approved_by,
                    scope: &ctx.principal.scope,
                    request_id: ctx.request_id,
                    operation: O::NAME,
                    risk: O::RISK,
                    plan_id,
                    digest: &pending.digest,
                    timestamp: Timestamp::now(),
                };
                let output = encode(output)?;
                self.audit.record(tx, &event)?;
                tx.append("operation.applied", (O::NAME, ctx.request_id))?;
                let receipt = Receipt {
                    request,
                    plan_id,
                    output: if O::ONE_TIME_OUTPUT {
                        Value::Null
                    } else {
                        output.clone()
                    },
                };
                tx.put(RECEIPTS, &key, &receipt, Some(0))?;
                tx.delete(PLANS, &plan_id, None)?;

                // Dropping the async join handle does not stop a blocking worker.
                // Abort all staged changes if execution exhausted the budget.
                ctx.check_deadline()?;
                if pending.expires_at <= Timestamp::now() {
                    return Err(conflict().into());
                }
                Ok(output)
            })
            .map_err(Into::into)
    }
}

fn check_approval<'a, O: Mutation>(
    ctx: &'a Context,
    tx: &WriteTx,
    plan_id: PlanId,
    digest: &str,
    impact: &Impact,
) -> Result<Option<&'a str>, ApiError> {
    if impact.approvals.is_empty() {
        return Ok(None);
    }
    let denied = || ApiError::new(ErrorCode::Forbidden, "Staff approval required");
    let approval = ctx.approval.as_ref().ok_or_else(denied)?;
    let reviewer = &approval.reviewer;
    if reviewer.kind() != PrincipalKind::Staff
        || reviewer.scope != ctx.principal.scope
        || approval.plan_id != plan_id
        || approval.digest != digest
    {
        return Err(denied());
    }
    reviewer.authorize(O::CAPABILITY, Some(tx))?;
    for requirement in &impact.approvals {
        match requirement.as_str() {
            "ops.production" => reviewer.authorize("ops.production", Some(tx))?,
            "Human confirmation" => (),
            _ => return Err(denied()),
        }
    }
    Ok(Some(&reviewer.id))
}
