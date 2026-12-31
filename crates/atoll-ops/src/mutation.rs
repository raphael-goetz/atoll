pub(crate) mod action;

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Duration, Instant},
};

use atoll_store::{ReadTransaction, Storage, Store, Table, View, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId, Timestamp, players::PlayerRef};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Call, Context, Contract, Impact, Mode, Operation, Plan, PlanId, PrincipalKind, Response, Risk,
    audit::{AuditMetadata, AuditRequest, AuditRow, Outcome, resource_target},
    encode, plans,
};

/// Scope-bearing outbox record. Only committed changes carrying an explicit
/// boundary are candidates for live delivery or replay.
#[derive(Serialize, Deserialize)]
pub struct Applied {
    /// Stable identity independent of client-chosen, scoped retry keys.
    pub id: OperationId,
    /// Registered operation whose permission protects this event.
    pub operation: String,
    /// Exact resource boundary checked during commit.
    pub scope: String,
    /// A private notification has an empty marker. Its audience is bound
    /// to the matching live receipt. A missing marker means scope-wide.
    pub subject: Option<String>,
    /// Audit and receipt correlation.
    pub request_id: OperationId,
}

impl Applied {
    /// Outbox topic for committed registry mutations.
    pub const TOPIC: &'static str = "operation.applied";

    /// Resolve a private notification against its live receipt. A different
    /// actor can deliberately reuse a request ID, so compare the event ID too.
    pub fn visible(&self, store: &Store, principal: &crate::Principal) -> Result<bool, ApiError> {
        if self.scope != principal.scope {
            return Ok(false);
        }
        if self.subject.is_none() {
            return Ok(true);
        }
        let key = (principal.id.clone(), self.scope.clone(), self.request_id);
        Ok(store.read(|tx| {
            Ok(tx
                .get(RECEIPTS, &key)?
                .is_some_and(|row| row.value.event == Some(self.id)))
        })?)
    }
}

/// The deterministic result of inspecting a mutation against one snapshot.
pub struct Preview {
    /// Revisions, dependency pins, artifacts, policy and other commit preconditions.
    /// This value contributes to the digest but is never sent to the caller.
    pub observed: Value,
    /// The public dry-run result.
    pub impact: Impact,
}

/// Additional authorization checks on a proposal, derived from trusted state.
#[derive(Default)]
pub struct ReviewRules {
    /// Grants needed by both parties and to read the plan and retry receipt.
    pub related_grants: Vec<String>,
    /// Principals disqualified by their involvement in a previous decision.
    pub excluded_reviewers: Vec<String>,
    /// The requester, when they may take back a decision of their own. The
    /// audit log marks the change if they also confirm it.
    pub own_decision: Option<String>,
}

/// Only installed on the post-verification context passed to apply.
pub(crate) struct VerifiedReview {
    pub(crate) reviewer: String,
    pub(crate) grants: Vec<String>,
}

/// Correlate requests for the same player without recording the reference
/// itself. A lookup by name or UUID uses its authorized result instead.
pub(super) fn player_target(name: &str, input: &Value) -> Option<String> {
    let reference = match name {
        "observe.start" => input.get("target")?.get("reference")?,
        "social.hide" | "social.inspect" => input.get("target")?,
        "moderation.case.list" => input.get("subject")?,
        "player.list"
        | "player.resolve"
        | "player.history"
        | "player.sessions"
        | crate::privacy::EXPORT_JOB
        | crate::privacy::ERASE_JOB => input.get("reference")?,
        _ => return None,
    };
    reference_target(reference)
}

pub(super) fn resolved_target(name: &str, output: &Value) -> Option<String> {
    let reference = match name {
        "player.lookup" => output.get("reference").unwrap_or(output),
        "player.resolve" => output.get("reference")?,
        // A full name as the beginning finds one person, like player.lookup.
        "player.list" => match output.get("items")?.as_array()?.as_slice() {
            [person] => person.get("reference")?,
            _ => return None,
        },
        _ => return None,
    };
    reference_target(reference)
}

/// What makes a read the same read as an earlier one: its whole input, with
/// the continuation. Another page, search text, file or filter is another read.
/// None is never the same read as any other.
pub(super) fn repeated_input(name: &str, input: &Value) -> Option<blake3::Hash> {
    // Each hands over a file for good, so who took one and how often counts.
    if matches!(name, "privacy.download" | "audit.export") {
        return None;
    }
    let mut input = input.clone();
    // An open page moves these on by itself.
    if let Some(fields) = input.as_object_mut() {
        match name {
            crate::chat::STREAM => {
                fields.remove("after");
            }
            crate::instances::LOGS => {
                if let Some(filter) = fields.get_mut("filter").and_then(Value::as_object_mut) {
                    filter.remove("after");
                }
            }
            // The key stands for the coordinates of a tile.
            "tiles.get" => {
                fields.remove("key");
            }
            _ => {}
        }
    }
    Some(blake3::hash(&serde_json::to_vec(&input).ok()?))
}

fn reference_target(value: &Value) -> Option<String> {
    let player = value.as_str()?.parse::<PlayerRef>().ok()?;
    Some(resource_target(&[player.to_string()]))
}

/// A mutation with a side-effect-free preview and a short transactional commit.
/// Both methods run on a blocking worker. Stage external work through the outbox.
pub trait Mutation: Operation {
    /// External preparation must not start for a missing plan or a retry.
    /// The writer still makes the definitive decision after preparation.
    const CHECK_BEFORE_PREPARE: bool = false;
    /// Protect low-entropy inputs against offline guessing from plan fingerprints.
    const SENSITIVE_INPUT: bool = false;
    /// Key the fingerprint of the request as for a sensitive input. Set it when
    /// the input names people who may still be unknown here, so a stored plan
    /// cannot confirm a guess. The operation stays open to every surface.
    const KEYED_FINGERPRINT: bool = Self::SENSITIVE_INPUT;
    /// Never persist a bearer secret in the retry receipt.
    const ONE_TIME_OUTPUT: bool = false;
    /// Require a staff confirmation even for non-production changes.
    const HUMAN_CONFIRMATION: bool = false;
    /// Restrict committed event metadata to the acting principal.
    const PRIVATE_EVENTS: bool = false;
    /// Omit the generic notification when a domain event already covers this
    /// change and the acting subject must stay out of the durable event log.
    const DOMAIN_EVENT_ONLY: bool = false;
    /// Restrict review summaries to the requester even for staff reviewers.
    const PRIVATE_REVIEW: bool = Self::PRIVATE_EVENTS;
    /// Fields of `impact.changes` that a server reports all the time. A plan
    /// shows them, and its fingerprint leaves them out, so it stays valid when
    /// they change. Never name a field here that the change depends on.
    const REPORTED: &'static [&'static str] = &[];

    /// Canonical wire action for the request fingerprint. Override to encode
    /// typed defaults or aliases together. Object keys are sorted centrally.
    fn normalized_input(_: &Self::Input, wire: &Value) -> Result<Value, ApiError> {
        Ok(wire.clone())
    }

    /// Additional grants protecting related objects in a review or receipt.
    /// Rechecked on later reads even if the primary grant is still valid.
    fn related_grants(_: &Self::Input, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(Vec::new())
    }

    /// Scope-dependent grants and separation of duties. Recomputed at commit.
    fn review_rules(
        _: &Context,
        input: &Self::Input,
        state: &impl ReadTransaction,
    ) -> Result<ReviewRules, ApiError> {
        Ok(ReviewRules {
            related_grants: Self::related_grants(input, state)?,
            ..ReviewRules::default()
        })
    }

    /// Stage expensive work outside the exclusive transaction on apply.
    /// Verify any staged preconditions again inside the transaction.
    fn prepare(&self, ctx: &Context, _: &Self::Input) -> Result<Context, ApiError> {
        Ok(ctx.clone())
    }

    /// Start durable work after a successful commit. Never called on a retry
    /// receipt. A worker must also recover the request after a crash.
    fn committed(&self, _: &Context) {}
    /// Keep a minimal replay reference when the response contains protected
    /// domain data with its own lifetime. One-time outputs bypass this hook.
    fn receipt(output: &Value) -> Value {
        output.clone()
    }

    /// Resolve a stored receipt after rechecking the caller and all grants.
    /// A replay must not recreate a removed record or repeat the mutation.
    fn replay(
        _ctx: &Context,
        _input: &Self::Input,
        _tx: &WriteTx,
        receipt: Value,
    ) -> Result<Value, ApiError> {
        Ok(receipt)
    }

    /// Redacted resource reference. Never use free-form input as an audit target.
    fn audit_target(_: &Self::Output, impact: &Impact) -> String {
        if impact.resources.is_empty() {
            return Self::NAME.into();
        }
        resource_target(&impact.resources)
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
#[derive(Serialize)]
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
    /// They took back a decision that they had made themselves.
    pub own_decision: bool,
    /// Scope in which the change was authorized.
    pub scope: &'a str,
    /// Correlation and retry ID.
    pub request_id: OperationId,
    /// Stable dotted operation name.
    pub operation: &'a str,
    /// Risk classification at commit.
    pub risk: Risk,
    /// Reviewed plan.
    pub plan_id: PlanId,
    /// Digest of the verified plan.
    pub digest: &'a str,
    /// UTC time of the change.
    pub timestamp: Timestamp,
    /// Redacted arguments, when an agent surface carried the request.
    pub request: Option<AuditRequest>,
}

impl std::fmt::Debug for AuditEvent<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditEvent")
            .field("kind", &self.kind)
            .field("operation", &self.operation)
            .field("risk", &self.risk)
            .finish_non_exhaustive()
    }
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
    pub(crate) store: Store,
    pub(crate) audit: Arc<dyn AuditSink>,
    /// Lifetime of newly issued plans. Defaults to five minutes.
    pub plan_ttl: Duration,
    pub(crate) recent: Option<Arc<RecentReads>>,
}

/// How long the audit row of a read also stands for the same read again.
const REPEATED_READ: Duration = Duration::from_secs(300);
/// Bound on remembered reads. Above it, a repeated read writes a row again.
const REMEMBERED_READS: usize = 8192;

/// Reads that are on record already, by credential, operation, scope, subject
/// and input. An open page repeats the same reads all day, and a row for each
/// of them would bury every other row. The host shares one between its requests.
/// It starts empty, so the first read after a restart is recorded again.
#[derive(Default)]
pub struct RecentReads(Mutex<HashMap<blake3::Hash, Instant>>);

impl RecentReads {
    fn key(row: &AuditRow, input: &blake3::Hash) -> Option<blake3::Hash> {
        let delegation = row.delegation.as_ref()?;
        let bytes = serde_json::to_vec(&(
            &row.actor,
            row.kind,
            delegation,
            &row.operation,
            &row.scope,
            &row.target,
            input.as_bytes(),
        ))
        .ok()?;
        Some(blake3::hash(&bytes))
    }

    fn contains(&self, key: &blake3::Hash, now: Instant) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .is_some_and(|recorded| now.duration_since(*recorded) < REPEATED_READ)
    }

    // Repeating a read does not extend the time its row stands for.
    fn remember(&self, key: blake3::Hash, now: Instant) {
        let mut reads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if reads.len() >= REMEMBERED_READS {
            reads.retain(|_, recorded| now.duration_since(*recorded) < REPEATED_READ);
        }
        if reads.len() < REMEMBERED_READS || reads.contains_key(&key) {
            reads.insert(key, now);
        }
    }
}

// A revocation may have committed while a read was running. Check again in a
// transaction that began after the read, before releasing its result.
fn release(
    ctx: &Context,
    capability: &str,
    access: &crate::ReadAccess,
    tx: &View<'_>,
) -> Result<Vec<usize>, ApiError> {
    std::iter::once(capability)
        .chain(access.grants.iter().copied())
        .try_for_each(|grant| ctx.principal.authorize(grant, tx.writer()))?;
    if let Some(check) = &access.check {
        check(ctx, tx)?;
    }
    match &access.rows {
        Some(rows) => rows(ctx, tx),
        None => Ok(vec![]),
    }
}

impl WriteServices {
    /// Use the control process's existing store and transactional audit sink.
    pub fn new(store: Store, audit: impl AuditSink) -> Self {
        Self {
            store,
            audit: Arc::new(audit),
            plan_ttl: Duration::from_secs(300),
            recent: None,
        }
    }

    /// Record a repeated read once in five minutes. Without this, every read
    /// writes its own row.
    pub fn with_recent_reads(mut self, recent: Arc<RecentReads>) -> Self {
        self.recent = Some(recent);
        self
    }

    pub(crate) fn access_row(
        ctx: &Context,
        operation: &str,
        risk: Risk,
        target: Option<String>,
        reason: Option<ErrorCode>,
        plan: Option<(PlanId, String)>,
    ) -> AuditRow {
        let (plan_id, digest) = plan.unzip();
        AuditRow {
            actor: ctx.principal.id.clone(),
            kind: ctx.principal.kind(),
            delegation: ctx.principal.credential().map(|id| id.to_string()),
            operation: operation.into(),
            target: target.unwrap_or_else(|| operation.into()),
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
                risk: Some(risk),
                reason,
                plan_id,
                digest,
                request: ctx.audit_request.clone(),
                ..Default::default()
            },
        }
    }

    /// Returns the rows of the output that must not be released any more.
    pub(crate) async fn audit_access(
        &self,
        ctx: &Context,
        op: &Contract<'_>,
        target: Option<String>,
        reason: Option<ErrorCode>,
        plan: Option<(PlanId, String)>,
        access: crate::ReadAccess,
    ) -> Result<Vec<usize>, ApiError> {
        // Agent surfaces promise a record of each call with its arguments.
        let repeatable = op.risk == Risk::Read
            && reason.is_none()
            && plan.is_none()
            && ctx.audit_request.is_none();
        let mut row = Self::access_row(ctx, op.name, op.risk, target, reason, plan);
        let recent = self
            .recent
            .clone()
            .filter(|_| repeatable)
            .and_then(|recent| Some((RecentReads::key(&row, &access.repeat?)?, recent)));
        let store = self.store.clone();
        let audit = self.audit.clone();
        let ctx = ctx.clone();
        let capability = op.capability.to_owned();
        tokio::task::spawn_blocking(move || {
            // A read that is on record needs its checks and no second row. If
            // they fail, the writer below checks again and records the refusal.
            if let Some((key, recent)) = &recent
                && recent.contains(key, Instant::now())
                && let Ok(stale) =
                    store.read(|tx| Ok(release(&ctx, &capability, &access, &View::Snapshot(tx))))?
            {
                return Ok(Ok(stale));
            }
            let decision = store.write(|tx| {
                let decision = if reason.is_none() {
                    release(&ctx, &capability, &access, &View::Writer(tx))
                } else {
                    Ok(vec![])
                };
                if let Err(error) = &decision {
                    row.outcome = Outcome::Denied;
                    row.metadata.reason = Some(error.code);
                }
                audit.access(tx, row)?;
                Ok(decision)
            })?;
            if decision.is_ok()
                && let Some((key, recent)) = recent
            {
                recent.remember(key, Instant::now());
            }
            Ok::<_, atoll_store::Error>(decision)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Audit worker stopped"))??
    }
}

// Public review summaries are kept separately. Sensitive actions persist only
// fingerprints. All preconditions are recomputed under current authority.
#[derive(Serialize, Deserialize)]
struct Pending {
    #[serde(default)]
    generation: Option<u64>,
    request: String,
    digest: String,
    expires_at: Timestamp,
    // Keyed verifier of the approval token issued to an agent surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    #[serde(default)]
    committed_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event: Option<OperationId>,
    request: String,
    plan_id: PlanId,
    output: Value,
    #[serde(default)]
    related_grants: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval: Option<String>,
}

const APPROVAL_PREFIX: &str = "atl_approval_";

// A fresh bearer for one plan. Only the planner sees it. The store keeps a
// verifier keyed by the token over the plan and the caller-bound request.
fn approval_token() -> Result<String, ApiError> {
    let mut key = [0; 32];
    getrandom::fill(&mut key)
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Approval tokens unavailable"))?;
    Ok(format!(
        "{APPROVAL_PREFIX}{}",
        blake3::Hash::from_bytes(key).to_hex()
    ))
}

fn approval_verifier(token: &str, plan_id: PlanId, request: &str) -> Option<blake3::Hash> {
    let key = blake3::Hash::from_hex(token.strip_prefix(APPROVAL_PREFIX)?).ok()?;
    let mut hasher = blake3::Hasher::new_keyed(key.as_bytes());
    hasher.update(b"atoll plan approval v1\0");
    hasher.update(plan_id.to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(request.as_bytes());
    Some(hasher.finalize())
}

fn token_denied() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "Apply requires the approval token issued with this plan to this caller",
    )
    .with_guidance(
        "Pass the approval_token that mode=plan returned with this plan_id (REST: the header X-Atoll-Approval-Token), with unchanged input and the same credential. If it is lost, create a new plan.",
    )
}

// A plan issued with a token can only be applied with it, through any
// surface. Agent surfaces never apply a plan issued without one.
fn check_token(
    ctx: &Context,
    expected: Option<&str>,
    plan_id: PlanId,
    request: &str,
) -> Result<(), ApiError> {
    match (expected, &ctx.approval_token) {
        (None, None) if ctx.agent_surface().is_none() => Ok(()),
        (Some(expected), Some(token)) => {
            let expected = blake3::Hash::from_hex(expected).map_err(|_| token_denied())?;
            // blake3::Hash equality runs in constant time.
            match approval_verifier(&token.0, plan_id, request) {
                Some(actual) if actual == expected => Ok(()),
                _ => Err(token_denied()),
            }
        }
        _ => Err(token_denied()),
    }
}

const PLANS: Table<PlanId, Pending> = Table::new("ops.plans", 1);
const RECEIPTS: Table<(String, String, OperationId), Receipt> = Table::new("ops.receipts", 1);

pub(crate) fn has_receipt(
    tx: &impl ReadTransaction,
    ids: &crate::privacy::Identities,
) -> Result<bool, ApiError> {
    let mut found = false;
    tx.visit(RECEIPTS, |key, record| {
        found |= ids.matches(&key.0) || ids.referenced(&record.value.output);
        Ok(())
    })?;
    Ok(found)
}

type ReceiptKey = (String, String, OperationId);

pub(crate) fn expired_receipts(
    tx: &impl ReadTransaction,
    cutoff: Timestamp,
) -> Result<Vec<ReceiptKey>, ApiError> {
    let mut expired = Vec::new();
    tx.visit(RECEIPTS, |key, row| {
        // Legacy rows predate the commit timestamp. The server generated
        // their plan ID just before apply. Never trust a client retry ID.
        let due = match row.value.committed_at {
            Some(at) => at <= cutoff,
            None => {
                i128::from(row.value.plan_id.into_ulid().timestamp_ms())
                    <= i128::from(cutoff.into_jiff().as_millisecond())
            }
        };
        if due {
            expired.push(key);
        }
        Ok(())
    })?;
    Ok(expired)
}

pub(crate) fn prune_receipts(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize, ApiError> {
    let keys = expired_receipts(tx, cutoff)?;
    for key in &keys {
        tx.delete(RECEIPTS, key, None)?;
    }
    Ok(keys.len())
}

/// Takes actor references out of the events of private operations.
pub const PRIVATE_AUDIENCES: atoll_store::StoreMigration = atoll_store::StoreMigration {
    id: "privacy.private-event-audiences",
    summary: "Move private event audiences to expiring receipts and remove copied moderation text",
    reversibility: atoll_store::Reversibility::RequiresRestore,
    batch: |tx, cursor| {
        let after = cursor.map(serde_json::from_value).transpose()?.unwrap_or(0);
        let (next, events) = tx.detach_outbox_subjects(Applied::TOPIC, after)?;
        for value in events {
            // Legacy events without a scope or matching receipt stay private
            // and cannot be replayed to anyone.
            let Ok(event) = serde_json::from_value::<Applied>(value) else {
                continue;
            };
            let Some(actor) = event.subject else { continue };
            let key = (actor, event.scope, event.request_id);
            if let Some(mut receipt) = tx.get(RECEIPTS, &key)? {
                receipt.value.event = Some(event.id);
                receipt.value.output = match event.operation.as_str() {
                    "moderation.appeal.file" => {
                        crate::appeals::scrub_receipt(&receipt.value.output)
                    }
                    "moderation.case.claim"
                    | "moderation.case.comment"
                    | "moderation.case.resolve" => {
                        crate::cases::scrub_receipt(&receipt.value.output)
                    }
                    _ => receipt.value.output,
                };
                tx.put(RECEIPTS, &key, &receipt.value, Some(receipt.version))?;
            }
        }
        Ok(next.map(Value::from))
    },
};

pub(crate) fn erase_receipts(
    tx: &mut WriteTx,
    ids: &crate::privacy::Identities,
) -> Result<(), ApiError> {
    let mut affected = Vec::new();
    tx.visit(RECEIPTS, |key, record| {
        if ids.matches(&key.0) || ids.referenced(&record.value.output) {
            affected.push(key);
        }
        Ok(())
    })?;
    for key in affected {
        if ids.matches(&key.0) {
            tx.delete(RECEIPTS, &key, None)?;
        } else if let Some(mut row) = tx.get(RECEIPTS, &key)? {
            // Another actor's account-management receipt must still prevent
            // request ID reuse, but must no longer return the deleted ID.
            row.value.request.clear();
            row.value.output = Value::Null;
            tx.put(RECEIPTS, &key, &row.value, Some(row.version))?;
        }
    }
    Ok(())
}

pub(super) fn expire(tx: &mut WriteTx, id: PlanId) -> Result<(), ApiError> {
    tx.delete(PLANS, &id, None)?;
    Ok(())
}

pub(super) fn expired_plans(
    tx: &impl ReadTransaction,
    now: Timestamp,
) -> Result<std::collections::BTreeSet<PlanId>, ApiError> {
    let mut expired = std::collections::BTreeSet::new();
    tx.visit(PLANS, |id, row| {
        if row.value.expires_at <= now {
            expired.insert(id);
        }
        Ok(())
    })?;
    Ok(expired)
}

pub(crate) fn digest(data: impl Serialize) -> Result<String, ApiError> {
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

/// Whether every plan of this operation needs a member of staff to confirm it.
pub(crate) fn always_confirmed<O: Mutation>() -> bool {
    confirmed(O::RISK, O::CAPABILITY, O::HUMAN_CONFIRMATION)
}

fn confirmed(risk: Risk, capability: &str, human: bool) -> bool {
    matches!(risk, Risk::Destructive | Risk::Production)
        || human
        || matches!(
            capability,
            "moderation.sanction" | "moderation.permanent" | "support.respond" | "auth.admin"
        )
}

pub(crate) fn inspect<O: Mutation>(
    op: &O,
    ctx: &Context,
    input: &O::Input,
    state: &impl ReadTransaction,
) -> Result<Preview, ApiError> {
    let mut preview = op.preview(ctx, input, state)?;
    approvals(&mut preview, O::RISK, O::CAPABILITY, O::HUMAN_CONFIRMATION);
    Ok(preview)
}

pub(super) fn approvals(preview: &mut Preview, risk: Risk, capability: &str, human: bool) {
    if matches!(risk, Risk::Destructive | Risk::Production) {
        preview.impact.approvals.push("ops.production".into());
    } else if confirmed(risk, capability, human) {
        preview.impact.approvals.push("Human confirmation".into());
    }
}

fn plan_digest<O: action::Action>(
    request: &str,
    preview: &Preview,
    expires_at: Timestamp,
) -> Result<String, ApiError> {
    let mut impact = std::borrow::Cow::Borrowed(&preview.impact);
    if !O::REPORTED.is_empty()
        && let Some(changes) = impact.to_mut().changes.as_object_mut()
    {
        changes.retain(|name, _| !O::REPORTED.contains(&name.as_str()));
    }
    digest((request, &preview.observed, &*impact, expires_at))
}

const CHANGED_PARTS: &str = "The active parts changed after this plan was made. Create a new plan";

fn generation(ctx: &Context, tx: &impl ReadTransaction) -> Result<Option<u64>, ApiError> {
    let Some(network) = ctx
        .principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
    else {
        return Ok(None);
    };
    Ok(Some(
        tx.get(atoll_store::parts::SETS, &network)?
            .map_or(0, |row| row.value.generation),
    ))
}

impl Pending {
    fn check_parts(&self, ctx: &Context, tx: &impl ReadTransaction) -> Result<(), ApiError> {
        if self.generation != generation(ctx, tx)? {
            return Err(ApiError::new(ErrorCode::Conflict, CHANGED_PARTS));
        }
        Ok(())
    }
}

// A replacement may change the input schema, service binding or even the
// operation's risk. Explain the stale review before parsing old arguments
// against the new contract. Apply repeats the fence in its own writer.
pub(super) fn check_plan_generation(ctx: &Context, id: PlanId) -> Result<(), ApiError> {
    if !ctx.principal.scope.starts_with("network:") {
        return Ok(());
    }
    ctx.service::<WriteServices>()?.store.read(|tx| {
        if let Some(row) = tx.get(PLANS, &id)? {
            row.value.check_parts(ctx, tx)?;
        }
        Ok(())
    })?;
    Ok(())
}

const STALE_PLAN: &str = "Plan missing, changed or expired. Create a new plan";

fn conflict() -> ApiError {
    ApiError::new(ErrorCode::Conflict, STALE_PLAN)
}

/// Whether the registry rejected the plan itself before applying its effects.
/// A controller can inspect current state again before deciding to replan.
pub fn is_stale_plan(error: &ApiError) -> bool {
    error.code == ErrorCode::Conflict
        && matches!(error.message.as_str(), STALE_PLAN | CHANGED_PARTS)
}

pub(super) fn run<O: action::Action>(
    op: &O,
    ctx: &Context,
    call: Call,
    input: O::Input,
) -> Response {
    ctx.check_deadline()?;
    if (call.mode == Mode::Apply) != call.plan_id.is_some() {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Apply requires plan_id. Omit it for dry-run and plan",
        ));
    }
    let services = ctx.service::<WriteServices>()?;
    let identity = op.identity();
    let request = fingerprint(
        (
            identity.name,
            identity.version,
            identity.risk,
            identity.capability,
            &ctx.principal.id,
            &ctx.principal.scope,
            ctx.principal.kind(),
            ctx.principal.credential(),
            ctx.principal.generation(),
            ctx.principal.policy_revision(),
            O::HUMAN_CONFIRMATION,
            op.normalized_input(&input, &call.input)?,
        ),
        O::KEYED_FINGERPRINT,
    )?;

    if let Some(plan_id) = call.plan_id {
        if O::CHECK_BEFORE_PREPARE {
            let key = (
                ctx.principal.id.clone(),
                ctx.principal.scope.clone(),
                ctx.request_id,
            );
            let replay = services.store.read(|tx| {
                if tx.get(RECEIPTS, &key)?.is_some() {
                    return Ok(true);
                }
                let pending = tx.get(PLANS, &plan_id)?.ok_or_else(conflict)?.value;
                pending.check_parts(ctx, tx)?;
                if pending.request != request || pending.expires_at <= Timestamp::now() {
                    return Err(conflict().into());
                }
                check_token(ctx, pending.approval.as_deref(), plan_id, &request)?;
                Ok(false)
            })?;
            if replay {
                return services.apply(op, ctx, input, plan_id, request);
            }
        }
        let prepared = op.prepare(ctx, &input)?;
        return services.apply(op, &prepared, input, plan_id, request);
    }
    let (preview, generation) = services.store.read(|snapshot| {
        // A preview can resolve protected inputs even when no review will
        // be stored. Check its secondary grants before calling the operation.
        for grant in op
            .rules(ctx, &input, View::Snapshot(snapshot))?
            .related_grants
        {
            ctx.principal.authorize_related(&grant, None)?;
        }
        Ok((
            op.inspect(ctx, &input, View::Snapshot(snapshot))?,
            generation(ctx, snapshot)?,
        ))
    })?;
    if call.mode == Mode::DryRun {
        return encode(preview.impact);
    }
    let expires_at = Timestamp::now()
        .checked_add(services.plan_ttl)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Invalid plan lifetime"))?;
    let plan = Plan {
        plan_id: PlanId::generate(),
        digest: plan_digest::<O>(&request, &preview, expires_at)?,
        expires_at,
        impact: preview.impact,
    };
    let token = ctx.agent_surface().map(|_| approval_token()).transpose()?;
    let approval = token
        .as_deref()
        .map(|token| {
            approval_verifier(token, plan.plan_id, &request)
                .map(|hash| hash.to_hex().to_string())
                .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Invalid approval token"))
        })
        .transpose()?;
    let pending = Pending {
        generation,
        request,
        digest: plan.digest.clone(),
        expires_at,
        approval,
    };
    services.store.write(|tx| {
        ctx.check_deadline()?;
        ctx.principal.authorize(identity.capability, Some(tx))?;
        op.authorize(ctx, &input, tx)?;
        pending.check_parts(ctx, tx)?;
        tx.put(PLANS, &plan.plan_id, &pending, Some(0))?;
        // A staff review contains a copy of the underlying proposal. Resolve
        // that proposal under its own grant instead of indexing the copy.
        if !O::SENSITIVE_INPUT && !O::ONE_TIME_OUTPUT && identity.name != "plan.approve" {
            let rules = op.rules(ctx, &input, View::Writer(tx))?;
            plans::remember(ctx, tx, &plan, rules, identity)?;
        }
        Ok(())
    })?;
    let mut output = encode(plan)?;
    if let Some(token) = token {
        output["approval_token"] = json!(token);
    }
    Ok(output)
}

impl WriteServices {
    fn apply<O: action::Action>(
        &self,
        op: &O,
        ctx: &Context,
        input: O::Input,
        plan_id: PlanId,
        request: String,
    ) -> Response {
        let identity = op.identity();
        let key = (
            ctx.principal.id.clone(),
            ctx.principal.scope.clone(),
            ctx.request_id,
        );
        let (output, applied) = self.store
            .write(|tx| {
                ctx.check_deadline()?;
                ctx.principal.authorize(identity.capability, Some(tx))?;
                op.authorize(ctx, &input, tx)?;
                if let Some(receipt) = tx.get(RECEIPTS, &key)? {
                    if receipt.value.request == request && receipt.value.plan_id == plan_id {
                        check_token(ctx, receipt.value.approval.as_deref(), plan_id, &request)?;
                        for grant in &receipt.value.related_grants {
                            ctx.principal.authorize_related(grant, Some(tx))?;
                        }
                        if O::ONE_TIME_OUTPUT {
                            return Err(ApiError::new(
                                ErrorCode::Conflict,
                                "Credential already issued",
                            )
                            .into());
                        }
                        return Ok((O::replay(ctx, &input, tx, receipt.value.output)?, false));
                    }
                    return Err(ApiError::new(
                        ErrorCode::Conflict,
                        "Request ID already used for a different change",
                    )
                    .into());
                }

                let pending = tx.get(PLANS, &plan_id)?.ok_or_else(conflict)?.value;
                pending.check_parts(ctx, tx)?;
                if pending.request != request || pending.expires_at <= Timestamp::now() {
                    return Err(conflict().into());
                }
                check_token(ctx, pending.approval.as_deref(), plan_id, &request)?;
                let preview = op.inspect(ctx, &input, View::Writer(tx))?;
                if pending.digest != plan_digest::<O>(&request, &preview, pending.expires_at)?
                    || pending.expires_at <= Timestamp::now()
                {
                    return Err(conflict().into());
                }
                plans::check_order(tx, plan_id)?;
                let ReviewRules {
                    related_grants,
                    excluded_reviewers,
                    own_decision,
                } = op.rules(ctx, &input, View::Writer(tx))?;
                for grant in &related_grants {
                    ctx.principal.authorize_related(grant, Some(tx))?;
                }
                let approved_by = if ctx.approval.is_some() {
                    let reviewer = check_approval(
                        ctx,
                        identity.capability,
                        tx,
                        plan_id,
                        &pending.digest,
                        &preview.impact,
                        &related_grants,
                    )?;
                    if reviewer.is_some() {
                        plans::record_direct(ctx, tx, &pending.digest, pending.expires_at)?;
                    }
                    reviewer.map(str::to_owned)
                } else {
                    plans::verify_consent(
                        ctx,
                        tx,
                        plan_id,
                        &pending.digest,
                        identity.capability,
                        &preview.impact,
                    )?
                };

                ctx.check_deadline()?;
                let mut committing = ctx.clone();
                if let Some(reviewer) = &approved_by {
                    if excluded_reviewers.contains(reviewer) {
                        return Err(ApiError::new(
                            ErrorCode::Forbidden,
                            "Independent reviewer required: you took part in the original decision. Another staff member with the same grant in this scope must plan and apply this change, or confirm your plan with plan.approve",
                        )
                        .with_guidance(atoll_moderation::decisions::INDEPENDENT_ADVICE)
                        .into());
                    }
                    committing = committing.with_service(VerifiedReview {
                        reviewer: reviewer.clone(),
                        grants: related_grants.clone(),
                    });
                }
                committing.committing = Some((plan_id, pending.digest.clone()));
                // Game operations can also commit a placement.
                let output = op.apply(&committing, input, tx)
                    .map_err(|error| crate::control::placement_access(ctx, tx, error))?;
                let event = AuditEvent {
                    actor: &ctx.principal.id,
                    kind: ctx.principal.kind(),
                    delegation: ctx.principal.credential().map(|id| id.to_string()),
                    target: op.target(&output, &preview.impact),
                    approved_by: approved_by.as_deref(),
                    own_decision: approved_by.is_some() && own_decision == approved_by,
                    scope: &ctx.principal.scope,
                    request_id: ctx.request_id,
                    operation: identity.name,
                    risk: identity.risk,
                    plan_id,
                    digest: &pending.digest,
                    timestamp: Timestamp::now(),
                    request: ctx.audit_request.clone(),
                };
                let output = encode(output)?;
                self.audit.record(tx, &event)?;
                // Privacy jobs and social changes resolve the audience at
                // delivery. Keep permanent player references out of the log.
                let mut private_event = None;
                if !O::DOMAIN_EVENT_ONLY
                    && !matches!(
                        identity.name,
                        crate::privacy::ERASE_JOB | crate::privacy::EXPORT_JOB
                    )
                {
                    let id = OperationId::generate();
                    private_event = O::PRIVATE_EVENTS.then_some(id);
                    tx.append(
                        Applied::TOPIC,
                        Applied {
                            id,
                            operation: identity.name.into(),
                            scope: ctx.principal.scope.clone(),
                            subject: O::PRIVATE_EVENTS.then(String::new),
                            request_id: ctx.request_id,
                        },
                    )?;
                }
                let receipt = Receipt {
                    committed_at: Some(event.timestamp),
                    event: private_event,
                    request,
                    plan_id,
                    approval: pending.approval.clone(),
                    related_grants,
                    output: if O::ONE_TIME_OUTPUT {
                        Value::Null
                    } else {
                        O::receipt(&output)
                    },
                };
                tx.put(RECEIPTS, &key, &receipt, Some(0))?;
                plans::completed(tx, plan_id, ctx)?;
                tx.delete(PLANS, &plan_id, None)?;

                // Dropping the async join handle does not stop a blocking worker.
                // Abort all staged changes if execution exhausted the budget.
                ctx.check_deadline()?;
                if pending.expires_at <= Timestamp::now() {
                    return Err(conflict().into());
                }
                Ok((output, true))
            })?;
        if applied {
            op.committed(ctx);
        }
        Ok(output)
    }
}

fn check_approval<'a>(
    ctx: &'a Context,
    capability: &str,
    tx: &WriteTx,
    plan_id: PlanId,
    digest: &str,
    impact: &Impact,
    related_grants: &[String],
) -> Result<Option<&'a str>, ApiError> {
    if impact.approvals.is_empty() {
        return Ok(None);
    }
    let denied = || {
        ApiError::new(ErrorCode::Forbidden, "Staff approval required").with_guidance(
            "The confirmation does not match this plan. Confirm the digest that belongs to this plan_id, in the scope where it was planned, from a staff session.",
        )
    };
    let approval = ctx.approval.as_ref().ok_or_else(denied)?;
    let reviewer = &approval.reviewer;
    if reviewer.kind() != PrincipalKind::Staff
        || reviewer.scope != ctx.principal.scope
        || approval.plan_id != plan_id
        || approval.digest != digest
    {
        return Err(denied());
    }
    reviewer.authorize(capability, Some(tx))?;
    for grant in related_grants {
        reviewer.authorize_related(grant, Some(tx))?;
    }
    for requirement in &impact.approvals {
        match requirement.as_str() {
            "ops.production" => reviewer
                .authorize("ops.production", Some(tx))
                .map_err(|error| {
                    error.with_guidance(
                        "Production and destructive changes need a reviewer with ops.production. Ask one to confirm this plan with plan.approve in the same scope, then apply it again without a confirmation of your own.",
                    )
                })?,
            "Human confirmation" => (),
            _ => return Err(denied()),
        }
    }
    Ok(Some(&reviewer.id))
}

#[cfg(test)]
mod recent_reads {
    use super::*;

    #[test]
    fn only_what_moves_on_by_itself_is_the_same_read() {
        let same = |name, one, other| repeated_input(name, &one) == repeated_input(name, &other);
        let id = "server";
        assert!(same(
            "chat.stream",
            json!({"after":1, "channel":"global"}),
            json!({"after":9, "channel":"global"}),
        ));
        assert!(!same(
            "chat.stream",
            json!({"after":1, "channel":"global"}),
            json!({"after":1, "channel":"party"}),
        ));
        assert!(same(
            "instance.logs",
            json!({"instance_id":id, "filter":{"after":{"stdout":1,"stderr":0}}}),
            json!({"instance_id":id, "filter":{"after":{"stdout":7,"stderr":0}}}),
        ));
        assert!(!same(
            "instance.logs",
            json!({"instance_id":id, "filter":{"contains":"join"}}),
            json!({"instance_id":id, "filter":{"contains":"chat"}}),
        ));
        assert!(same(
            "tiles.get",
            json!({"map":"lobby", "key":"a"}),
            json!({"map":"lobby", "key":"b"}),
        ));
        assert!(!same(
            "instance.files.read",
            json!({"instance_id":id, "path":"plugins/one"}),
            json!({"instance_id":id, "path":"plugins/two"}),
        ));
        for name in ["privacy.download", "audit.export"] {
            assert!(repeated_input(name, &json!({})).is_none());
        }
    }

    #[test]
    fn remembered_reads_expire_and_stay_bounded() {
        let reads = RecentReads::default();
        let start = Instant::now();
        let key = |index: usize| blake3::hash(&index.to_le_bytes());
        for index in 0..=REMEMBERED_READS {
            reads.remember(key(index), start);
        }
        // The one above the bound gets a row each time instead of a place.
        assert!(reads.contains(&key(0), start));
        assert!(!reads.contains(&key(REMEMBERED_READS), start));
        let later = start + REPEATED_READ;
        assert!(!reads.contains(&key(0), later));
        reads.remember(key(REMEMBERED_READS), later);
        assert!(reads.contains(&key(REMEMBERED_READS), later));
        assert_eq!(reads.0.lock().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod private_events {
    use atoll_store::EventStream;
    use atoll_types::{AppealId, moderation::SanctionId};

    use super::*;
    use crate::Principal;

    #[tokio::test]
    async fn moving_audiences_preserves_order_and_never_opens_private_replay() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(dir.path()).unwrap();
        let actor = PlayerRef::generate();
        let own = Principal::new(actor.to_string(), ["social.write"]);
        let other = Principal::new(PlayerRef::generate().to_string(), ["social.write"]);
        let event = Applied {
            id: OperationId::generate(),
            scope: own.scope.clone(),
            operation: "moderation.appeal.file".into(),
            subject: Some(own.id.clone()),
            request_id: OperationId::generate(),
        };
        let appeal = AppealId::generate();
        let key = (own.id.clone(), own.scope.clone(), event.request_id);
        let receipt = Receipt {
            committed_at: None,
            event: None,
            plan_id: PlanId::generate(),
            request: String::new(),
            related_grants: vec![],
            approval: None,
            output: json!({"id":appeal, "sanction":SanctionId::generate(),
                "statement":"private statement", "filed_at":Timestamp::now(),
                "outcome":null, "response":null, "decided_at":null}),
        };
        let before = db
            .write(|tx| {
                tx.put(RECEIPTS, &key, &receipt, None)?;
                // Cross a migration batch boundary and include legacy tuple events.
                for _ in 0..128 {
                    tx.append(Applied::TOPIC, ("auth.login", OperationId::generate()))?;
                }
                let before = tx.outbox_tail()?;
                tx.append(Applied::TOPIC, &event)?;
                tx.append("another.topic", json!({"subject": "untouched"}))?;
                Ok(before)
            })
            .unwrap();
        db.run_migrations(&[PRIVATE_AUDIENCES]).unwrap();
        assert!(db.run_migrations(&[PRIVATE_AUDIENCES]).unwrap().is_empty());
        let mut stream = db.subscribe_from(before);
        let migrated = stream.recv().await.unwrap().unwrap();
        assert_eq!(migrated.seq, before + 1);
        assert!(!migrated.payload.to_string().contains(&own.id));
        let changed: Applied = serde_json::from_value(migrated.payload).unwrap();
        assert_eq!(changed.id, event.id);
        assert_eq!(changed.subject.as_deref(), Some(""));
        assert!(changed.visible(&db, &own).unwrap());
        assert!(!changed.visible(&db, &other).unwrap());
        assert_eq!(
            stream.recv().await.unwrap().unwrap().payload["subject"],
            "untouched"
        );
        db.write(|tx| {
            assert_eq!(
                tx.get(RECEIPTS, &key)?.unwrap().value.output,
                json!({"appeal_id":appeal})
            );
            crate::privacy::erase_derived(
                tx,
                (
                    atoll_types::NetworkId::generate(),
                    atoll_types::PlayerId(Default::default()),
                ),
                actor,
                None,
                crate::jobs::JobId::generate(),
            )?;
            Ok(())
        })
        .unwrap();
        assert!(!changed.visible(&db, &own).unwrap());
    }
}

#[cfg(test)]
mod generation_tests {
    use super::*;
    use atoll_store::parts::{InstalledSet, save};
    use atoll_types::NetworkId;

    #[test]
    fn only_a_switch_in_the_planned_network_invalidates_a_plan() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let mut ctx = Context::local();
        ctx.principal.scope = format!("network:{network}");
        let pending = Pending {
            generation: store.read(|tx| Ok(generation(&ctx, tx)?)).unwrap(),
            request: String::new(),
            digest: String::new(),
            expires_at: Timestamp::now(),
            approval: None,
        };
        let next = InstalledSet {
            generation: 1,
            ..Default::default()
        };
        store
            .write(|tx| {
                save(tx, NetworkId::generate(), &next, 0)?;
                pending.check_parts(&ctx, tx)?;
                save(tx, network, &next, 0)?;
                let error = pending.check_parts(&ctx, tx).unwrap_err();
                assert!(is_stale_plan(&error));
                assert!(error.message.contains("active parts changed"));
                Ok(())
            })
            .unwrap();
    }
}
