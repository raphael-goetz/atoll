//! Durable work accepted through the same plan, approval, audit and retry path as
//! any other mutation. See [JobOperation] and [Registry::register_job]. Run the
//! worker on the control host with [Registry::run_jobs]. Only the private staging
//! table contains the input and checkpoint. Neither is included in notifications.

mod worker;

use std::time::Duration;

use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId, Timestamp, TokenId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, Principal, PrincipalKind, ReadOperation,
    RegistrationError, Registry, Risk, WriteServices,
};
pub(crate) use worker::Worker;
pub use worker::{JobOperation, Step};

pub(crate) type Maintenance = Box<dyn Fn(&Store, Timestamp) -> Result<(), ApiError> + Send + Sync>;

/// Test whether private staging is still needed by an admitted job.
pub fn active(tx: &impl ReadTransaction, id: JobId, now: Timestamp) -> Result<bool, ApiError> {
    Ok(queue(tx)?
        .iter()
        .any(|slot| slot.id == id && slot.expires_at > now))
}

atoll_types::define_id!(JobId, "job");

/// Jobs in flight per subject, shared by every scope and delegation.
pub const ACTIVE_LIMIT: usize = 4;
/// Maximum serialized size of one input plus its private checkpoint.
pub const STAGING_BYTES: usize = 64 * 1024;
/// Time budget from admission, never extended by retrying a step.
pub const STAGING_TTL: Duration = Duration::from_secs(3600);
const HISTORY_LIMIT: usize = 128;
const QUEUE_LIMIT: usize = 256;

/// Durable receipt. Pass this exact object to `job.get` or `job.cancel`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobRef {
    /// Opaque job identifier. It is not an authorization credential.
    pub job_id: JobId,
}

/// Lifecycle of an accepted request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting for an available worker.
    Queued,
    /// In progress, possibly waiting for a lost lease to expire.
    Running,
    /// Published once in the same transaction as the terminal record.
    Committed,
    /// Cancelled before publication. No staged work remains.
    Cancelled,
    /// Check the redacted diagnostic and plan again if appropriate.
    Failed,
}

/// Readable job summary. The worker's lease, input and checkpoint are private.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Job {
    /// Reference issued at admission.
    pub job_id: JobId,
    /// Dotted operation name.
    pub operation: String,
    /// Current execution state.
    pub state: State,
    /// Completed work in percent. Only committed work reaches 100.
    pub progress: u8,
    /// Time of admission.
    pub submitted_at: Timestamp,
    /// Most recent state change.
    pub updated_at: Timestamp,
    /// A late cancellation was recorded. Undo requires a separate reviewed change.
    pub cancellation_after_commit: bool,
    /// BLAKE3 address of a published result, if present. Access is checked separately.
    pub result_ref: Option<String>,
    /// Safe failure information, without worker data or arbitrary error text.
    pub diagnostic: Option<ApiError>,
}

/// Non-secret identity persisted for trusted worker reauthorization.
/// Restoring this identity must never slide a session expiry.
#[derive(Eq, PartialEq, Serialize, Deserialize)]
pub struct JobOwner {
    /// Opaque actor.
    pub subject: String,
    /// Exact authorized resource scope.
    pub scope: String,
    /// Credential audience.
    pub kind: PrincipalKind,
    /// Original credential reference.
    pub credential: Option<TokenId>,
    /// Original rotation marker.
    pub generation: Option<String>,
    /// Opaque version of the enforcing project policy.
    pub policy_revision: String,
    /// The work belongs to the staff account and goes on when the session that
    /// started it has ended. Its account and grants still have to be live.
    /// Set from [JobOperation::OUTLIVES_SESSION], never for a token.
    #[serde(default)]
    pub outlives_session: bool,
}

impl JobOwner {
    /// Is this the exact identity that started the work?
    pub fn matches(&self, principal: &Principal) -> bool {
        *self
            == Self {
                outlives_session: self.outlives_session,
                ..Self::from(principal)
            }
    }
}

impl From<&Principal> for JobOwner {
    fn from(p: &Principal) -> Self {
        Self {
            subject: p.id.clone(),
            scope: p.scope.clone(),
            kind: p.kind(),
            credential: p.credential(),
            generation: p.generation(),
            policy_revision: p.policy_revision(),
            outlives_session: false,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    job: Job,
    owner: JobOwner,
    capability: String,
    request_id: OperationId,
}

impl Record {
    fn owned_by(&self, p: &Principal) -> bool {
        self.owner.kind != PrincipalKind::Anonymous
            && self.owner.subject == p.id
            && self.owner.scope == p.scope
            && (p.kind() == PrincipalKind::Staff
                || (self.owner.kind == p.kind()
                    && self.owner.credential == p.credential()
                    && self.owner.generation == p.generation()))
    }

    fn visible(&self, p: &Principal) -> bool {
        self.owned_by(p) && p.allows(Get::CAPABILITY) && p.allows(&self.capability)
    }

    // Detached receipts are available only by number, in their original
    // network. They grant no history, notification or cancellation access.
    fn readable_by_id(&self, p: &Principal) -> bool {
        self.visible(p)
            || (self.owner.kind == PrincipalKind::Anonymous
                && self.owner.scope.starts_with("network:")
                && self.owner.scope == p.scope
                && self.job.operation == crate::privacy::ERASE_JOB
                && p.kind() == PrincipalKind::Staff
                && p.allows(Get::CAPABILITY)
                && p.allows(crate::privacy::ERASE_JOB))
    }

    /// Store the record. Clients hear only of a change they can see: a job
    /// that waits is claimed again and again without one.
    fn save(&mut self, tx: &mut WriteTx) -> Result<(), ApiError> {
        self.job.updated_at = Timestamp::now();
        let seen = |job: &Job| (job.state, job.progress, job.cancellation_after_commit);
        let told = tx
            .get(JOBS, &self.job.job_id)?
            .is_some_and(|row| seen(&row.value.job) == seen(&self.job));
        tx.put(JOBS, &self.job.job_id, self, None)?;
        if told {
            return Ok(());
        }
        tx.append(
            JobEvent::TOPIC,
            JobEvent {
                id: OperationId::generate(),
                job_id: self.job.job_id,
                state: self.job.state,
                progress: self.job.progress,
            },
        )?;
        Ok(())
    }

    fn finish(&mut self, tx: &mut WriteTx, state: State) -> Result<(), ApiError> {
        let id = self.job.job_id;
        if state == State::Committed && self.job.operation == crate::privacy::ERASE_JOB {
            // A self-erasure just detached the owner inside this transaction.
            // Do not restore its credentials from the worker's pre-commit copy.
            self.owner = tx.get(JOBS, &id)?.ok_or_else(internal)?.value.owner;
        }
        if state == State::Committed && self.awaiting_world(tx)? {
            // Publication is irreversible. Retire the staging and worker lease
            // below, but keep the job visibly unfinished until the final save.
            self.job.state = State::Running;
            self.job.progress = 99;
            self.job.diagnostic = Some(ApiError::new(
                ErrorCode::Unavailable,
                "World cleanup is pending. Drain active worlds to finish erasure.",
            ));
        } else {
            self.job.state = state;
        }
        tx.delete(STAGING, &id, None)?;
        let mut active = queue(tx)?;
        active.retain(|s| s.id != id);
        tx.put(ACTIVE, &(), &active, None)?;
        if self.job.state != State::Running {
            self.remember(tx)?;
        }
        self.save(tx)
    }

    // Only terminal receipts compete for bounded history. A world handoff
    // has its own durable index until the last writer acknowledges it.
    fn remember(&self, tx: &mut WriteTx) -> Result<(), ApiError> {
        let owner = &self.owner.subject;
        let mut history = history(tx, owner)?;
        history.insert(0, self.job.job_id);
        if history.len() > HISTORY_LIMIT
            && let Some(old) = history.pop()
        {
            tx.delete(JOBS, &old, None)?;
        }
        tx.put(HISTORY, owner, &history, None)?;
        Ok(())
    }

    fn awaiting_world(&self, tx: &impl ReadTransaction) -> Result<bool, ApiError> {
        Ok(self.job.operation == crate::privacy::ERASE_JOB
            && tx
                .get(crate::privacy::WORLD_ERASURES, &self.job.job_id)?
                .is_some())
    }

    fn cancel(&mut self, tx: &mut WriteTx) -> Result<(), ApiError> {
        if self.job.state == State::Committed || self.awaiting_world(tx)? {
            if !self.job.cancellation_after_commit {
                self.job.cancellation_after_commit = true;
                self.save(tx)?;
            }
        } else if matches!(self.job.state, State::Running | State::Queued) {
            self.finish(tx, State::Cancelled)?;
        }
        Ok(())
    }
}

pub(crate) fn world_erased(tx: &mut WriteTx, id: JobId, version: u64) -> Result<(), ApiError> {
    tx.delete(crate::privacy::WORLD_ERASURES, &id, Some(version))?;
    // The operator may since have erased their own account. Never recreate
    // their identity when the last writer acknowledges the request.
    if let Some(mut row) = tx.get(JOBS, &id)? {
        let job = &mut row.value.job;
        if job.operation != crate::privacy::ERASE_JOB || job.state != State::Running {
            return Err(internal());
        }
        job.state = State::Committed;
        job.progress = 100;
        job.diagnostic = None;
        row.value.remember(tx)?;
        row.value.save(tx)?;
    }
    Ok(())
}

/// A change notification for replay or live delivery. Resolve its current
/// visibility before releasing even the event ID to a client.
#[derive(Serialize, Deserialize)]
pub struct JobEvent {
    /// Unique event ID, independent of the job and request ID.
    pub id: OperationId,
    job_id: JobId,
    state: State,
    progress: u8,
}

impl JobEvent {
    /// Durable outbox topic for each state transition.
    pub const TOPIC: &'static str = "job.changed";
    /// Subscription name used to refresh authorized job summaries.
    pub const SUBSCRIPTION: &'static str = Get::NAME;

    /// A pruned, foreign or inaccessible job is invisible even during replay.
    pub fn visible(&self, store: &Store, principal: &Principal) -> Result<bool, ApiError> {
        store
            .read(|tx| {
                Ok(tx
                    .get(JOBS, &self.job_id)?
                    .is_some_and(|r| r.value.visible(principal)))
            })
            .map_err(Into::into)
    }
}

#[derive(Serialize, Deserialize)]
struct Slot {
    id: JobId,
    subject: String,
    available_at: Timestamp,
    expires_at: Timestamp,
    attempts: u8,
}

#[derive(Serialize, Deserialize)]
struct Staging {
    input: Value,
    checkpoint: Value,
    review: String,
    plan_id: crate::PlanId,
    digest: String,
}

impl Staging {
    fn save(&self, tx: &mut WriteTx, id: JobId) -> Result<(), ApiError> {
        if serde_json::to_vec(self).map_err(|_| internal())?.len() > STAGING_BYTES {
            return Err(ApiError::new(
                ErrorCode::RateLimited,
                "Job staging budget exceeded",
            ));
        }
        tx.put(STAGING, &id, self, None)?;
        Ok(())
    }
}

const ACTIVE: Table<(), Vec<Slot>> = Table::new("ops.jobs.active", 1);
const HISTORY: Table<str, Vec<JobId>> = Table::new("ops.jobs.history", 1);
const JOBS: Table<JobId, Record> = Table::new("ops.jobs", 1);
const STAGING: Table<JobId, Staging> = Table::new("ops.jobs.staging", 1);

fn queue(tx: &impl ReadTransaction) -> Result<Vec<Slot>, ApiError> {
    Ok(tx.get(ACTIVE, &())?.map(|r| r.value).unwrap_or_default())
}

// A collector must not sweep staged or reused objects while a domain worker
// may still publish them. Queued work has not yet acquired any objects.
pub(crate) fn running(tx: &impl ReadTransaction, name: &str) -> Result<bool, ApiError> {
    for slot in queue(tx)? {
        let job = tx.get(JOBS, &slot.id)?.ok_or_else(internal)?.value.job;
        if job.operation == name && job.state == State::Running {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Check a domain's private staging for work accepted before it recorded
/// its own admission index. Never return another operation's input.
pub(crate) fn has_staged_input(
    tx: &impl ReadTransaction,
    operation: &str,
    scope: &str,
    matches: impl Fn(&Value) -> bool,
) -> Result<bool, ApiError> {
    for slot in queue(tx)? {
        let record = tx.get(JOBS, &slot.id)?.ok_or_else(internal)?.value;
        if record.job.operation == operation
            && record.owner.scope == scope
            && matches(&tx.get(STAGING, &slot.id)?.ok_or_else(internal)?.value.input)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Unfinished jobs of one operation that a subject started.
pub(crate) fn unfinished(
    tx: &impl ReadTransaction,
    subject: &str,
    name: &str,
    now: Timestamp,
) -> Result<usize, ApiError> {
    let mut count = 0;
    for slot in queue(tx)? {
        if slot.subject == subject && slot.expires_at > now {
            let job = tx.get(JOBS, &slot.id)?.ok_or_else(internal)?.value.job;
            count += usize::from(job.operation == name);
        }
    }
    Ok(count)
}

/// State of a job and, once it failed, the code of its diagnostic. For domain
/// views with their own access check. `None` once the record was pruned.
pub(crate) fn outcome(
    tx: &impl ReadTransaction,
    id: JobId,
) -> Result<Option<(State, Option<ErrorCode>)>, ApiError> {
    Ok(tx.get(JOBS, &id)?.map(|row| {
        let job = row.value.job;
        (job.state, job.diagnostic.map(|error| error.code))
    }))
}

fn history(tx: &impl ReadTransaction, subject: &str) -> Result<Vec<JobId>, ApiError> {
    Ok(tx
        .get(HISTORY, subject)?
        .map(|r| r.value)
        .unwrap_or_default())
}

fn recorded_jobs(tx: &impl ReadTransaction, subject: &str) -> Result<Vec<JobId>, ApiError> {
    let mut ids = history(tx, subject)?;
    tx.visit(crate::privacy::WORLD_ERASURES, |id, _| {
        if tx
            .get(JOBS, &id)?
            .is_some_and(|r| r.value.owner.subject == subject)
        {
            ids.push(id);
        }
        Ok(())
    })?;
    Ok(ids)
}

pub(crate) fn has_activity(
    tx: &impl ReadTransaction,
    ids: &crate::privacy::Identities,
) -> Result<bool, ApiError> {
    for actor in ids.actors() {
        if !recorded_jobs(tx, actor)?.is_empty() {
            return Ok(true);
        }
    }
    Ok(queue(tx)?.iter().any(|slot| ids.matches(&slot.subject)))
}

pub(crate) fn privacy_history(
    tx: &impl ReadTransaction,
    ids: &crate::privacy::Identities,
    cutoff: Timestamp,
) -> Result<Vec<Value>, ApiError> {
    let mut selected = Vec::new();
    for actor in ids.actors() {
        selected.extend(recorded_jobs(tx, actor)?);
    }
    selected.extend(
        queue(tx)?
            .into_iter()
            .filter(|s| ids.matches(&s.subject))
            .map(|s| s.id),
    );
    let mut rows = Vec::new();
    for id in selected {
        let Some(row) = tx.get(JOBS, &id)? else {
            continue;
        };
        let job = row.value.job;
        if ids.matches(&row.value.owner.subject)
            && (job.updated_at > cutoff || matches!(job.state, State::Queued | State::Running))
        {
            rows.push(json!({
                "operation": job.operation,
                "submitted_at": job.submitted_at,
                "updated_at": job.updated_at,
                "state": job.state,
            }));
        }
    }
    Ok(rows)
}

pub(crate) fn expired_history(
    tx: &impl ReadTransaction,
    cutoff: Timestamp,
) -> Result<Vec<(String, JobId)>, ApiError> {
    let mut expired = Vec::new();
    tx.visit(JOBS, |id, row| {
        let job = row.value.job;
        if !matches!(job.state, State::Queued | State::Running) && job.updated_at <= cutoff {
            expired.push((row.value.owner.subject, id));
        }
        Ok(())
    })?;
    Ok(expired)
}

pub(crate) fn prune_history(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize, ApiError> {
    let expired = expired_history(tx, cutoff)?;
    let mut removed = std::collections::BTreeMap::<_, std::collections::BTreeSet<_>>::new();
    for (actor, id) in &expired {
        tx.delete(JOBS, id, None)?;
        removed.entry(actor.as_str()).or_default().insert(*id);
    }
    for (actor, ids) in removed {
        let mut jobs = history(tx, actor)?;
        jobs.retain(|id| !ids.contains(id));
        if jobs.is_empty() {
            tx.delete(HISTORY, actor, None)?;
        } else {
            tx.put(HISTORY, actor, &jobs, None)?;
        }
    }
    Ok(expired.len())
}

pub(crate) fn erasure_jobs(
    tx: &impl ReadTransaction,
    ids: &crate::privacy::Identities,
    current: Option<JobId>,
) -> Result<(Vec<JobId>, Vec<JobId>), ApiError> {
    let mut removed = Vec::new();
    for actor in ids.actors() {
        removed.extend(recorded_jobs(tx, actor)?);
    }
    let mut cancelled = Vec::new();
    for slot in queue(tx)? {
        let id = slot.id;
        if Some(id) == current {
            continue;
        }
        if ids.matches(&slot.subject) {
            removed.push(id);
        } else if let Some(stage) = tx.get(STAGING, &id)?
            && (ids.referenced(&stage.value.input) || ids.referenced(&stage.value.checkpoint))
        {
            cancelled.push(id);
        }
    }
    removed.retain(|id| Some(*id) != current);
    removed.sort_unstable();
    removed.dedup();
    cancelled.sort_unstable();
    Ok((removed, cancelled))
}

pub(crate) fn erase_derived(
    tx: &mut WriteTx,
    ids: &crate::privacy::Identities,
    current: JobId,
) -> Result<(), ApiError> {
    let (removed, cancel) = erasure_jobs(tx, ids, Some(current))?;
    for id in removed {
        tx.delete(STAGING, &id, None)?;
        tx.delete(JOBS, &id, None)?;
    }
    for actor in ids.actors() {
        tx.delete(HISTORY, actor, None)?;
    }
    let mut active = queue(tx)?;
    if active
        .iter()
        .any(|slot| slot.id == current && ids.matches(&slot.subject))
    {
        tx.delete(STAGING, &current, None)?;
        let mut row = tx.get(JOBS, &current)?.ok_or_else(internal)?;
        row.value.owner = JobOwner {
            scope: row.value.owner.scope.clone(),
            ..JobOwner::from(&Principal::anonymous())
        };
        tx.put(JOBS, &current, &row.value, Some(row.version))?;
    }
    active.retain(|slot| !ids.matches(&slot.subject));
    tx.put(ACTIVE, &(), &active, None)?;
    // Staff may have a pending export of the same subject. Erase the private
    // staging and leave them a normal, redacted cancellation receipt.
    for id in cancel {
        let mut row = tx.get(JOBS, &id)?.ok_or_else(internal)?;
        row.value.finish(tx, State::Cancelled)?;
    }
    Ok(())
}

fn internal() -> ApiError {
    ApiError::new(ErrorCode::Internal, "Job service unavailable")
}

fn load(tx: &impl ReadTransaction, p: &Principal, id: JobId) -> Result<Record, ApiError> {
    tx.get(JOBS, &id)?
        .map(|r| r.value)
        .filter(|r| r.visible(p))
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown job"))
}

struct Get;
struct List;
struct Cancel;

// A job can be detached or pruned, or a role can lose just the original
// operation grant, while the result is being prepared for delivery.
fn check_jobs(ids: Vec<JobId>) -> crate::ReadCheck {
    std::sync::Arc::new(move |ctx, tx| {
        let mut grants = std::collections::BTreeSet::new();
        for id in &ids {
            let record = tx
                .get(JOBS, id)?
                .filter(|row| row.value.readable_by_id(&ctx.principal))
                .ok_or_else(|| ApiError::new(ErrorCode::Forbidden, "Job access denied"))?;
            grants.insert(record.value.capability);
        }
        for grant in grants {
            ctx.principal.authorize(&grant, tx.writer())?;
        }
        Ok(())
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {}

impl Operation for Get {
    type Input = JobRef;
    type Output = Job;
    const NAME: &'static str = "job.get";
    const SUMMARY: &'static str = "Inspect one job";
    const DESCRIPTION: &'static str =
        "Read authorized progress, publication and terminal diagnostics.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "jobs.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    fn read_check(job: &Job) -> Option<crate::ReadCheck> {
        Some(check_jobs(vec![job.job_id]))
    }

    async fn execute(&self, ctx: &Context, input: JobRef) -> Result<Job, ApiError> {
        let store = ctx.service::<WriteServices>()?.store.clone();
        let p = ctx.principal.clone();
        tokio::task::spawn_blocking(move || {
            store.read(|tx| {
                let record = tx
                    .get(JOBS, &input.job_id)?
                    .filter(|row| row.value.readable_by_id(&p))
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown job"))?;
                Ok(record.value.job)
            })
        })
        .await
        .map_err(|_| internal())?
        .map_err(Into::into)
    }
}

impl Operation for List {
    type Input = ListInput;
    type Output = Vec<Job>;
    const NAME: &'static str = "job.list";
    const SUMMARY: &'static str = "List recent jobs";
    const DESCRIPTION: &'static str =
        "Return visible active and recent terminal jobs, newest first.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = Get::CAPABILITY;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    fn read_check(jobs: &Self::Output) -> Option<crate::ReadCheck> {
        Some(check_jobs(jobs.iter().map(|job| job.job_id).collect()))
    }

    async fn execute(&self, ctx: &Context, _: ListInput) -> Result<Vec<Job>, ApiError> {
        let store = ctx.service::<WriteServices>()?.store.clone();
        let p = ctx.principal.clone();
        tokio::task::spawn_blocking(move || {
            store.read(|tx| {
                let mut ids = recorded_jobs(tx, &p.id)?;
                ids.extend(
                    queue(tx)?
                        .into_iter()
                        .filter(|s| s.subject == p.id)
                        .map(|s| s.id),
                );
                let mut jobs = Vec::new();
                for id in ids {
                    if let Some(row) = tx.get(JOBS, &id)?
                        && row.value.visible(&p)
                    {
                        jobs.push(row.value.job);
                    }
                }
                jobs.sort_by_key(|j| std::cmp::Reverse(j.submitted_at));
                Ok(jobs)
            })
        })
        .await
        .map_err(|_| internal())?
        .map_err(Into::into)
    }
}

impl Operation for Cancel {
    type Input = JobRef;
    type Output = Job;
    const NAME: &'static str = "job.cancel";
    const SUMMARY: &'static str = "Cancel unfinished work";
    const DESCRIPTION: &'static str =
        "Discard staging before commit. Report late cancellation without reversing a publication.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "jobs.cancel";
    const IDEMPOTENT: bool = true;
}

impl Mutation for Cancel {
    const PRIVATE_EVENTS: bool = true;

    fn review_rules(
        ctx: &Context,
        input: &JobRef,
        state: &impl ReadTransaction,
    ) -> Result<crate::ReviewRules, ApiError> {
        // A job that the caller may not see must look like an unknown one.
        let record = load(state, &ctx.principal, input.job_id)?;
        Ok(crate::ReviewRules {
            related_grants: vec![Get::CAPABILITY.into(), record.capability],
            ..Default::default()
        })
    }

    fn prepare(&self, ctx: &Context, input: &JobRef) -> Result<Context, ApiError> {
        // A retry can resolve straight to a stored receipt, bypassing preview.
        ctx.service::<WriteServices>()?.store.read(|tx| {
            load(tx, &ctx.principal, input.job_id)?;
            Ok(())
        })?;
        Ok(ctx.clone())
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &JobRef,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let record = load(tx, &ctx.principal, input.job_id)?;
        // Bind both possible outcomes, so a progress tick or a concurrent
        // publication cannot silently change what the caller agreed to.
        Ok(Preview {
            observed: json!([input.job_id, record.job.operation]),
            impact: Impact {
                resources: vec![input.job_id.to_string()],
                changes: json!({"before_commit":"discard_staging", "after_commit":"retain_publication"}),
                recovery: vec!["Use a separate reviewed change to undo committed effects.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: JobRef, tx: &mut WriteTx) -> Result<Job, ApiError> {
        let mut record = load(tx, &ctx.principal, input.job_id)?;
        ctx.principal.authorize(Get::CAPABILITY, Some(tx))?;
        ctx.principal.authorize(&record.capability, Some(tx))?;
        if matches!(record.job.state, State::Running | State::Queued)
            && let Some(staged) = tx.get(STAGING, &input.job_id)?
        {
            crate::games::cancelled(ctx, &record.job.operation, &staged.value.checkpoint);
        }
        record.cancel(tx)?;
        Ok(record.job)
    }
}

/// Install control and inspection operations in a custom catalog.
pub fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Get)?;
    registry.register_read(List)?;
    registry.register_mutation(Cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::privacy::{ERASE_JOB, WORLD_ERASURES};
    use atoll_control::server_privacy::Erasure;
    use atoll_types::NetworkId;

    #[tokio::test]
    async fn job_reads_recheck_the_original_grant_before_releasing_progress()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            AuditEvent, AuditSink, Authority, Call,
            audit::{AuditRow, Outcome},
        };

        const READS: Table<OperationId, AuditRow> = Table::new("test.job.reads", 1);
        struct Sink;
        impl AuditSink for Sink {
            fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
                unreachable!()
            }

            fn access(&self, tx: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
                tx.put(READS, &row.request_id, &row, Some(0))?;
                Ok(())
            }
        }

        struct RoleChanged;
        impl Authority for RoleChanged {
            fn check(
                &self,
                _: &Principal,
                grant: &str,
                tx: Option<&WriteTx>,
            ) -> Result<(), ApiError> {
                if tx.is_some() && grant == ERASE_JOB {
                    return Err(ApiError::new(ErrorCode::Forbidden, "Role changed"));
                }
                Ok(())
            }
        }

        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let actor = Principal::new("operator", [Get::CAPABILITY, ERASE_JOB]).authenticated(
            PrincipalKind::Staff,
            TokenId::generate(),
            RoleChanged,
        );
        let id = JobId::generate();
        let now = Timestamp::now();
        let mut record = Record {
            job: Job {
                job_id: id,
                operation: ERASE_JOB.into(),
                state: State::Running,
                progress: 99,
                submitted_at: now,
                updated_at: now,
                cancellation_after_commit: false,
                result_ref: None,
                diagnostic: None,
            },
            owner: JobOwner::from(&actor),
            capability: ERASE_JOB.into(),
            request_id: OperationId::generate(),
        };
        let handoff = Erasure::new(
            NetworkId::generate(),
            "00000000-0000-0000-0000-000000000001".parse()?,
        );
        store.write(|tx| {
            record.save(tx)?;
            tx.put(WORLD_ERASURES, &id, &handoff, Some(0))?;
            Ok(())
        })?;
        let ctx = Context::new(actor).with_service(WriteServices::new(store.clone(), Sink));
        let mut registry = Registry::new();
        register(&mut registry)?;
        for (name, input) in [(Get::NAME, json!({"job_id":id})), (List::NAME, json!({}))] {
            let ctx = ctx.fresh();
            let call = Call {
                input,
                ..Call::default()
            };
            let err = registry.dispatch(&ctx, name, call).await.unwrap_err();
            assert_eq!(err.code, ErrorCode::Forbidden);
            let audit = store.read(|tx| tx.get(READS, &ctx.request_id))?.unwrap();
            assert_eq!(audit.value.outcome, Outcome::Denied);
            assert_eq!(audit.value.metadata.reason, Some(ErrorCode::Forbidden));
        }
        Ok(())
    }

    #[test]
    fn published_erasure_cannot_be_cancelled_reclaimed_or_completed_until_the_last_save()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let id = JobId::generate();
        let now = Timestamp::now();
        let request = Erasure::new(
            NetworkId::generate(),
            "00000000-0000-0000-0000-000000000001".parse()?,
        );
        let mut record = Record {
            job: Job {
                job_id: id,
                operation: ERASE_JOB.into(),
                state: State::Running,
                progress: 96,
                submitted_at: now,
                updated_at: now,
                cancellation_after_commit: false,
                result_ref: None,
                diagnostic: None,
            },
            owner: JobOwner::from(&Principal::anonymous()),
            capability: ERASE_JOB.into(),
            request_id: OperationId::generate(),
        };
        let version = store.write(|tx| {
            let slot = Slot {
                id,
                subject: record.owner.subject.clone(),
                available_at: now,
                expires_at: now,
                attempts: 1,
            };
            tx.put(ACTIVE, &(), &vec![slot], None)?;
            record.save(tx)?;
            let version = tx.put(WORLD_ERASURES, &id, &request, Some(0))?;
            record.job.progress = 100;
            record.finish(tx, State::Committed)?;
            Ok(version)
        })?;
        drop(store);
        let store = Store::open(temp.path())?;
        store.write(|tx| {
            assert!(queue(tx)?.is_empty());
            assert!(tx.get(STAGING, &id)?.is_none());
            let mut receipt = tx.get(JOBS, &id)?.unwrap().value;
            assert_eq!(receipt.job.state, State::Running);
            assert_eq!(receipt.job.progress, 99);
            assert!(receipt.job.diagnostic.is_some());
            receipt.cancel(tx)?;
            assert!(receipt.job.cancellation_after_commit);
            assert_eq!(receipt.job.state, State::Running);
            assert!(tx.get(WORLD_ERASURES, &id)?.is_some());
            assert!(expired_history(tx, Timestamp::now())?.is_empty());
            let owner = &receipt.owner.subject;
            assert!(history(tx, owner)?.is_empty());
            // A busy operator can finish more work before this host drains.
            // No amount of terminal history may evict the running receipt.
            for _ in 0..=HISTORY_LIMIT {
                let mut other = Record {
                    job: Job {
                        job_id: JobId::generate(),
                        operation: "test.complete".into(),
                        ..receipt.job.clone()
                    },
                    owner: JobOwner::from(&Principal::anonymous()),
                    capability: "test.complete".into(),
                    request_id: OperationId::generate(),
                };
                other.finish(tx, State::Committed)?;
            }
            assert_eq!(history(tx, owner)?.len(), HISTORY_LIMIT);
            assert_eq!(recorded_jobs(tx, owner)?.len(), HISTORY_LIMIT + 1);
            assert_eq!(tx.get(JOBS, &id)?.unwrap().value.job.progress, 99);
            world_erased(tx, id, version)?;
            let recent = recorded_jobs(tx, owner)?;
            assert_eq!(recent.len(), HISTORY_LIMIT);
            assert_eq!(recent[0], id);
            Ok(())
        })?;
        store.read(|tx| {
            let job = tx.get(JOBS, &id)?.unwrap().value.job;
            assert!(tx.get(WORLD_ERASURES, &id)?.is_none());
            assert_eq!(job.state, State::Committed);
            assert_eq!(job.progress, 100);
            assert!(job.diagnostic.is_none() && job.cancellation_after_commit);
            Ok(())
        })?;
        Ok(())
    }
}
