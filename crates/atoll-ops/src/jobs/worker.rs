//! A lease lasts one replayable step. Each claim advances the job's store
//! revision, fencing late workers even if a process restarts mid-step.

use std::{sync::Arc, time::Duration};

use atoll_store::{BlobId, ReadTransaction, Storage, Store, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use serde::Serialize;
use serde_json::Value;

use super::{
    ACTIVE, ACTIVE_LIMIT, JOBS, Job, JobId, JobOwner, JobRef, QUEUE_LIMIT, Record, STAGING,
    STAGING_TTL, Slot, Staging, State, internal, queue,
};
use crate::{
    AuditEvent, Context, Impact, Mutation, Operation, Preview, PrincipalKind, RegistrationError,
    Registry, Risk, WriteServices, encode,
    mutation::{VerifiedReview, digest, inspect},
    plans::verify_consent,
};

const LEASE: Duration = Duration::from_secs(30);
const MAX_ATTEMPTS: u8 = 3;

/// One replayable computation step, run outside the store write lock.
pub enum Step {
    /// Save a private checkpoint and release the lease for another turn.
    Progress {
        /// Strictly increasing completion percentage, from 1 through 99.
        percent: u8,
        /// Resumable state for the next step. Prefer immutable references to bulk bytes.
        checkpoint: Value,
    },
    /// Release the worker without changing the displayed percentage. Use for
    /// sub-percent checkpoints and resource backpressure. The TTL still applies.
    Yield {
        /// Private resumable state, unchanged when deferring work.
        checkpoint: Value,
        /// Minimum delay before reclaiming this slot.
        retry_after: Duration,
    },
    /// Publish this staged result in the final fenced transaction.
    Ready(Value),
    /// A final result with a process-local resource held across commit.
    Prepared {
        /// Domain result passed to publication.
        ready: Value,
        /// Never persisted or sent to the caller.
        resource: Prepared,
    },
}

/// Private handles for a prepared step. Only the worker attaches the typed
/// resource to the already authenticated context.
pub struct Prepared {
    attach: Box<dyn Fn(Context) -> Context + Send>,
    finish: Box<dyn FnOnce() -> Result<(), ApiError> + Send>,
}

impl Step {
    /// Hold a typed resource through the fenced commit. Publish receives it
    /// as an Arc in the context. Finish runs only after a successful commit.
    pub fn prepared<T: Send + Sync + 'static>(
        ready: Value,
        resource: T,
        finish: impl FnOnce(&T) -> Result<(), ApiError> + Send + 'static,
    ) -> Self {
        let resource = Arc::new(resource);
        let shared = resource.clone();
        Self::Prepared {
            ready,
            resource: Prepared {
                attach: Box::new(move |ctx| ctx.with_service(shared.clone())),
                finish: Box::new(move || finish(&resource)),
            },
        }
    }
}

/// Declare long-running work using [Registry::register_job]. Inputs must be
/// round-trippable and safe to persist in private staging. Never accept secrets.
/// The planned effect is acceptance of the work and its eventual publication.
pub trait JobOperation: Operation<Output = JobRef> {
    /// Keep a review private unless a second staff member must confirm it.
    const PRIVATE_REVIEW: bool = true;
    /// Require staff confirmation in addition to risk-derived policies.
    const HUMAN_CONFIRMATION: bool = false;
    /// Additional grants protecting the accepted work and its staff review.
    const RELATED_GRANTS: &'static [&'static str] = &[];
    /// Finish the work of a staff member who signed out meanwhile. The host
    /// then restores their account with its current grants. A disabled or
    /// deleted account and a withdrawn grant still end the job. Work started
    /// with a token always ends with the token.
    const OUTLIVES_SESSION: bool = false;

    /// Acquire external preconditions before entering admission or publication.
    fn prepare_review(&self, ctx: &Context, _: &Self::Input) -> Result<Context, ApiError> {
        Ok(ctx.clone())
    }

    /// Inspect domain preconditions and disclose the intended effects. Repeated
    /// inside both admission and publication transactions.
    fn preview(
        &self,
        ctx: &Context,
        input: &Self::Input,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError>;

    /// Record the accepted job next to the domain data it belongs to, in the
    /// admission transaction. An error refuses the job.
    fn admitted(
        &self,
        _ctx: &Context,
        _input: &Self::Input,
        _job: JobId,
        _tx: &mut WriteTx,
    ) -> Result<(), ApiError> {
        Ok(())
    }

    /// Run one bounded, replay-safe step. A lost lease may repeat this exact
    /// computation. The first checkpoint is null. Return in under 30 seconds.
    /// Never publish, charge or perform any irreversible effect here.
    fn step(&self, ctx: &Context, input: &Self::Input, checkpoint: Value)
    -> Result<Step, ApiError>;

    /// Commit only through the supplied transaction. Return a result address
    /// when applicable. Domain handlers own artifact retention and authorization.
    fn publish(
        &self,
        ctx: &Context,
        input: &Self::Input,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<Option<BlobId>, ApiError>;
}

struct Queued<O>(Arc<O>);

impl<O: JobOperation> Operation for Queued<O> {
    type Input = O::Input;
    type Output = JobRef;
    const NAME: &'static str = O::NAME;
    const VERSION: u32 = O::VERSION;
    const SUMMARY: &'static str = O::SUMMARY;
    const DESCRIPTION: &'static str = O::DESCRIPTION;
    const CAPABILITY: &'static str = O::CAPABILITY;
    const RISK: Risk = O::RISK;
    const IDEMPOTENT: bool = O::IDEMPOTENT;
}

fn review<O: JobOperation>(input: &Value, preview: &Preview) -> Result<String, ApiError> {
    digest((
        O::NAME,
        O::VERSION,
        O::CAPABILITY,
        O::RISK,
        input,
        &preview.observed,
        &preview.impact,
    ))
}

impl<O: JobOperation<Input: Serialize>> Mutation for Queued<O> {
    const PRIVATE_REVIEW: bool = O::PRIVATE_REVIEW;
    const HUMAN_CONFIRMATION: bool = O::HUMAN_CONFIRMATION;
    const PRIVATE_EVENTS: bool = true;

    fn prepare(&self, ctx: &Context, input: &O::Input) -> Result<Context, ApiError> {
        self.0.prepare_review(ctx, input)
    }

    fn related_grants(_: &O::Input, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(O::RELATED_GRANTS
            .iter()
            .map(|grant| (*grant).into())
            .collect())
    }

    fn normalized_input(input: &O::Input, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn audit_target(output: &JobRef, _: &Impact) -> String {
        output.job_id.to_string()
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &O::Input,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        self.0.preview(ctx, input, tx)
    }

    fn apply(&self, ctx: &Context, input: O::Input, tx: &mut WriteTx) -> Result<JobRef, ApiError> {
        let mut active = queue(tx)?;
        let subject = &ctx.principal.id;
        if active.len() >= QUEUE_LIMIT
            || active.iter().filter(|s| s.subject == *subject).count() >= ACTIVE_LIMIT
        {
            return Err(ApiError::new(
                ErrorCode::RateLimited,
                "Too many active jobs",
            ));
        }
        let preview = inspect(self, ctx, &input, tx)?;
        let id = JobId::generate();
        self.0.admitted(ctx, &input, id, tx)?;
        let input = encode(input)?;
        let (plan_id, digest) = ctx.committing_plan().ok_or_else(internal)?;
        let now = Timestamp::now();
        Staging {
            review: review::<O>(&input, &preview)?,
            input,
            checkpoint: Value::Null,
            plan_id,
            digest: digest.to_owned(),
        }
        .save(tx, id)?;
        active.push(Slot {
            id,
            subject: subject.clone(),
            available_at: now,
            expires_at: now.checked_add(STAGING_TTL).ok_or_else(internal)?,
            attempts: 0,
        });
        tx.put(ACTIVE, &(), &active, None)?;
        Record {
            owner: JobOwner {
                outlives_session: O::OUTLIVES_SESSION
                    && ctx.principal.kind() == PrincipalKind::Staff,
                ..JobOwner::from(&ctx.principal)
            },
            capability: O::CAPABILITY.to_owned(),
            request_id: ctx.request_id,
            job: Job {
                job_id: id,
                operation: O::NAME.to_owned(),
                state: State::Queued,
                submitted_at: now,
                updated_at: now,
                progress: 0,
                diagnostic: None,
                cancellation_after_commit: false,
                result_ref: None,
            },
        }
        .save(tx)?;
        Ok(JobRef { job_id: id })
    }
}

pub(crate) struct Claim {
    record: Record,
    revision: u64,
}

impl Claim {
    // A single directory listing or region can stall even though surveys
    // checkpoint in pages. Never extend staging, consent or a lost claim.
    fn renew(&self, store: &Store, now: Timestamp) -> atoll_store::Result<bool> {
        store.write(|tx| {
            let id = self.record.job.job_id;
            if tx
                .get(JOBS, &id)?
                .is_none_or(|row| row.version != self.revision)
            {
                return Ok(false);
            }
            let mut active = queue(tx)?;
            let Some(slot) = active.iter_mut().find(|slot| slot.id == id) else {
                return Ok(false);
            };
            let now = now.max(Timestamp::now());
            if now >= slot.available_at || now >= slot.expires_at {
                return Ok(false);
            }
            slot.available_at = now
                .checked_add(LEASE)
                .ok_or_else(internal)?
                .min(slot.expires_at);
            tx.put(ACTIVE, &(), &active, None)?;
            Ok(true)
        })
    }

    fn run(
        &self,
        store: &Store,
        work: impl FnOnce() -> Result<(), ApiError>,
    ) -> Result<(), ApiError> {
        if !matches!(
            self.record.job.operation.as_str(),
            crate::privacy::ERASE_JOB | crate::privacy::EXPORT_JOB
        ) {
            return work();
        }
        std::thread::scope(|scope| {
            let (done, wait) = std::sync::mpsc::channel::<()>();
            std::thread::Builder::new()
                .spawn_scoped(scope, move || {
                    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                        wait.recv_timeout(LEASE / 3)
                    {
                        if !matches!(self.renew(store, Timestamp::now()), Ok(true)) {
                            break;
                        }
                    }
                })
                .map_err(|_| internal())?;
            let result = work();
            drop(done);
            result
        })
    }

    // Checking the revision and the lease in the publication transaction also
    // serializes cancellation with publication. No process-local lock is needed.
    fn update(
        &self,
        store: &Store,
        action: impl FnOnce(&mut Record, &mut WriteTx) -> Result<(), ApiError>,
    ) -> Result<(), ApiError> {
        store
            .write(|tx| {
                let Some(mut row) = tx.get(JOBS, &self.record.job.job_id)? else {
                    return Ok(());
                };
                let Some(slot) = queue(tx)?
                    .into_iter()
                    .find(|s| s.id == self.record.job.job_id)
                else {
                    return Ok(());
                };
                let deadline = slot.available_at.min(slot.expires_at);
                if row.version != self.revision || Timestamp::now() >= deadline {
                    return Ok(());
                }
                action(&mut row.value, tx)?;
                if Timestamp::now() >= deadline {
                    return Err(ApiError::new(ErrorCode::Conflict, "Job lease expired").into());
                }
                Ok(())
            })
            .map_err(Into::into)
    }
}

fn failed(
    record: &mut Record,
    tx: &mut WriteTx,
    code: ErrorCode,
    message: &'static str,
) -> Result<(), ApiError> {
    record.job.diagnostic = Some(ApiError::new(code, message).with_trace(record.request_id));
    record.finish(tx, State::Failed)
}

fn claim(store: &Store) -> Result<Option<Claim>, ApiError> {
    // Avoid acquiring a write lock or committing anything on an idle host.
    let ready = |s: &Slot| s.available_at <= Timestamp::now();
    if !store.read(|tx| Ok(queue(tx)?.iter().any(ready)))? {
        return Ok(None);
    }
    store
        .write(|tx| {
            let mut active = queue(tx)?;
            // A ready foreground job always wins, even after a preview
            // checkpoint has come to the front of the queue.
            let Some(index) = active
                .iter()
                .position(|slot| ready(slot) && slot.subject != crate::previews::SYSTEM)
                .or_else(|| active.iter().position(ready))
            else {
                return Ok(None);
            };
            let mut slot = active.remove(index);
            let mut record = tx.get(JOBS, &slot.id)?.ok_or_else(internal)?.value;
            let now = Timestamp::now();
            if slot.expires_at <= now || slot.attempts >= MAX_ATTEMPTS {
                failed(
                    &mut record,
                    tx,
                    ErrorCode::Unavailable,
                    "Job staging expired or retry limit reached",
                )?;
                return Ok(None);
            }
            let deadline = now
                .checked_add(LEASE)
                .ok_or_else(internal)?
                .min(slot.expires_at);
            slot.available_at = deadline;
            slot.attempts += 1;
            active.push(slot);
            tx.put(ACTIVE, &(), &active, None)?;
            record.job.state = State::Running;
            record.save(tx)?;
            let revision = tx
                .get(JOBS, &record.job.job_id)?
                .ok_or_else(internal)?
                .version;
            Ok(Some(Claim { record, revision }))
        })
        .map_err(Into::into)
}

pub(crate) type Worker = Box<dyn Fn(&Store, &Claim, Context) -> Result<(), ApiError> + Send + Sync>;

fn reschedule(
    tx: &mut WriteTx,
    record: &mut Record,
    stage: &mut Staging,
    checkpoint: Value,
    delay: Duration,
) -> Result<(), ApiError> {
    let id = record.job.job_id;
    stage.checkpoint = checkpoint;
    stage.save(tx, id)?;
    let mut active = queue(tx)?;
    let slot = active
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or_else(internal)?;
    slot.available_at = Timestamp::now()
        .checked_add(delay)
        .ok_or_else(internal)?
        .min(slot.expires_at);
    slot.attempts = 0;
    tx.put(ACTIVE, &(), &active, None)?;
    record.save(tx)
}

impl<O: JobOperation<Input: Serialize>> Queued<O> {
    fn execute(&self, store: &Store, claim: &Claim, mut ctx: Context) -> Result<(), ApiError> {
        let record = &claim.record;
        let id = record.job.job_id;
        if !record.owner.matches(&ctx.principal) || record.capability != O::CAPABILITY {
            return Err(ApiError::new(ErrorCode::Forbidden, "Job authority changed"));
        }
        ctx.principal.authorize(O::CAPABILITY, None)?;
        for grant in O::RELATED_GRANTS {
            ctx.principal.authorize(grant, None)?;
        }
        ctx.request_id = record.request_id;
        ctx = ctx.with_service(JobRef { job_id: id });
        let mut stage = store
            .read(|tx| tx.get(STAGING, &id))?
            .ok_or_else(internal)?
            .value;
        let input: O::Input =
            serde_json::from_value(stage.input.clone()).map_err(|_| internal())?;
        let mut step = self.0.step(&ctx, &input, stage.checkpoint.clone())?;
        if matches!(step, Step::Ready(_) | Step::Prepared { .. }) {
            match self.0.prepare_review(&ctx, &input) {
                Ok(prepared) => ctx = prepared,
                Err(error) if error.retryable => {
                    step = Step::Yield {
                        checkpoint: stage.checkpoint.take(),
                        retry_after: Duration::from_secs(5),
                    };
                }
                Err(error) => return Err(error),
            }
        }
        if let Step::Prepared { resource, .. } = &step {
            ctx = (resource.attach)(ctx);
        }
        let mut published = false;
        claim.update(store, |record, tx| {
            ctx.principal.authorize(O::CAPABILITY, Some(tx))?;
            for grant in O::RELATED_GRANTS {
                ctx.principal.authorize(grant, Some(tx))?;
            }
            if !record.owner.matches(&ctx.principal) {
                return Err(ApiError::new(ErrorCode::Forbidden, "Job authority changed"));
            }
            match &mut step {
                Step::Progress {
                    percent,
                    checkpoint,
                } => {
                    if *percent <= record.job.progress || *percent >= 100 {
                        return Err(ApiError::new(ErrorCode::InvalidInput, "Invalid progress"));
                    }
                    record.job.progress = *percent;
                    reschedule(tx, record, &mut stage, checkpoint.take(), Duration::ZERO)
                }
                Step::Yield {
                    checkpoint,
                    retry_after,
                } => reschedule(tx, record, &mut stage, checkpoint.take(), *retry_after),
                Step::Ready(ready) | Step::Prepared { ready, .. } => {
                    let preview = inspect(self, &ctx, &input, tx)?;
                    if stage.review != review::<O>(&encode(&input)?, &preview)? {
                        return Err(ApiError::new(
                            ErrorCode::Conflict,
                            "Job preconditions changed",
                        ));
                    }
                    let reviewer = verify_consent(
                        &ctx,
                        tx,
                        stage.plan_id,
                        &stage.digest,
                        O::CAPABILITY,
                        &preview.impact,
                    )?;
                    // The pending review was consumed on admission. Recheck
                    // its related grants against the durable staff proof too.
                    if let Some(id) = &reviewer {
                        for grant in O::RELATED_GRANTS {
                            verify_consent(
                                &ctx,
                                tx,
                                stage.plan_id,
                                &stage.digest,
                                grant,
                                &preview.impact,
                            )?;
                        }
                        ctx = ctx.with_service(VerifiedReview {
                            reviewer: id.clone(),
                            grants: Self::related_grants(&input, tx)?,
                        });
                    }
                    ctx.committing = Some((stage.plan_id, stage.digest.clone()));
                    let result = self.0.publish(&ctx, &input, ready.take(), tx)?;
                    ctx.service::<WriteServices>()?.audit.record(
                        tx,
                        &AuditEvent {
                            actor: &record.owner.subject,
                            kind: record.owner.kind,
                            delegation: record.owner.credential.map(|id| id.to_string()),
                            target: id.to_string(),
                            approved_by: reviewer.as_deref(),
                            own_decision: false,
                            scope: &record.owner.scope,
                            request_id: record.request_id,
                            operation: "job.publish",
                            risk: O::RISK,
                            plan_id: stage.plan_id,
                            digest: &stage.digest,
                            timestamp: Timestamp::now(),
                            request: None,
                        },
                    )?;
                    record.job.result_ref = result.map(|hash| format!("blake3:{hash}"));
                    record.job.progress = 100;
                    record.finish(tx, State::Committed)?;
                    published = true;
                    Ok(())
                }
            }
        })?;
        if published && let Step::Prepared { resource, .. } = step {
            (resource.finish)()?;
        }
        Ok(())
    }
}

impl Registry {
    /// Register a planned operation whose apply phase returns a durable job
    /// reference immediately. The same definition handles recovery after restart.
    pub fn register_job<O: JobOperation<Input: Serialize>>(
        &mut self,
        operation: O,
    ) -> Result<(), RegistrationError> {
        let operation = Arc::new(operation);
        self.register_mutation(Queued(operation.clone()))?;
        let queued = Queued(operation);
        self.workers.insert(
            O::NAME,
            Box::new(move |store, claim, ctx| queued.execute(store, claim, ctx)),
        );
        Ok(())
    }

    /// Run at most one replayable step on a blocking worker. Returns false on
    /// idle or cleanup. Only the trusted host may restore an exact job owner.
    pub fn run_job_step(
        &self,
        store: &Store,
        restore: impl FnOnce(&JobOwner) -> Result<Context, ApiError>,
    ) -> Result<bool, ApiError> {
        let Some(claim) = claim(store)? else {
            return Ok(false);
        };
        let record = &claim.record;
        let context = if crate::previews::is_automatic(&record.job.operation, &record.owner) {
            self.preview_context(store, record.owner.scope.clone())
        } else {
            restore(&record.owner)
        };
        let result = context.and_then(|ctx| {
            let worker = self
                .workers
                .get(record.job.operation.as_str())
                .ok_or_else(internal)?;
            // A step checks the actions of menus like an operation does.
            let ctx = ctx.with_service(self.changes());
            claim.run(store, || worker(store, &claim, ctx))
        });
        if let Err(error) = result {
            if error.retryable {
                // Leave the checkpoint and bounded lease intact. The next claim
                // retries this step, subject to the same expiry and attempt cap.
                return Ok(true);
            }
            // The failed publication rolled back. Never copy step or domain
            // error text into a job report, as it may refer to private input.
            claim.update(store, |record, tx| {
                failed(record, tx, error.code, "Job failed before publication")
            })?;
        }
        Ok(true)
    }

    /// Run the registered maintenance tasks once on a blocking worker.
    /// Each task owns its durable deadline and must tolerate concurrent workers.
    pub fn run_maintenance(&self, store: &Store, now: Timestamp) -> Result<(), ApiError> {
        for task in &self.maintenance {
            task(store, now)?;
        }
        Ok(())
    }

    /// Run a lightweight control-host worker until shutdown. More workers may
    /// share this store. Dropping the task leaves a bounded recoverable lease.
    pub async fn run_jobs(
        self: Arc<Self>,
        store: Store,
        restore: impl Fn(&JobOwner) -> Result<Context, ApiError> + Send + Sync + 'static,
    ) -> Result<(), ApiError> {
        // Backups run beside the jobs, so a long backup never delays a job.
        let backups = crate::backups::run(store.clone());
        if let Some(audit) = self.worker_audit.clone() {
            // Network waits must never hold up a publication or another job.
            let restore = Arc::new(restore);
            tokio::try_join!(
                crate::hooks::run(store.clone(), audit, restore.clone()),
                self.clone().preview_loop(store.clone()),
                self.job_loop(store, move |owner| restore(owner)),
                backups,
            )?;
            return Ok(());
        }
        tokio::try_join!(self.job_loop(store, restore), backups)?;
        Ok(())
    }

    async fn job_loop(
        self: Arc<Self>,
        store: Store,
        restore: impl Fn(&JobOwner) -> Result<Context, ApiError> + Send + Sync + 'static,
    ) -> Result<(), ApiError> {
        // A slow mounted volume must not occupy the only worker or hold up
        // ordinary jobs during the post-commit cleanup pass.
        let restore = Arc::new(restore);
        tokio::try_join!(
            self.clone().maintain_loop(store.clone()),
            self.clone().work_loop(store.clone(), restore.clone()),
            self.work_loop(store, restore),
        )?;
        Ok(())
    }

    async fn maintain_loop(self: Arc<Self>, store: Store) -> Result<(), ApiError> {
        loop {
            let (registry, store) = (self.clone(), store.clone());
            tokio::task::spawn_blocking(move || registry.run_maintenance(&store, Timestamp::now()))
                .await
                .map_err(|_| internal())??;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }

    async fn work_loop(
        self: Arc<Self>,
        store: Store,
        restore: Arc<impl Fn(&JobOwner) -> Result<Context, ApiError> + Send + Sync + 'static>,
    ) -> Result<(), ApiError> {
        loop {
            let (registry, store, restore) = (self.clone(), store.clone(), restore.clone());
            let busy =
                tokio::task::spawn_blocking(move || registry.run_job_step(&store, &*restore))
                    .await
                    .map_err(|_| internal())??;
            if !busy {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
