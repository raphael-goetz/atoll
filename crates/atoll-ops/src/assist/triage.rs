//! `moderation.assist.triage`: a durable job around one model turn.
//!
//! The job first reserves its place, then checks the settings, the approval
//! and the requester's grants again, builds the redacted excerpts and hands
//! the request to a task of its own. Each further step only looks whether the
//! answer is there, so a provider that never answers holds up no other job
//! and no shutdown. A request is sent at most once: after a restart the job
//! records an interrupted attempt instead of asking again.
//!
//! The task watches its job. Once that was cancelled or its case erased, the
//! task sends nothing more, drops an open request and settles what it had
//! reserved.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_ai::{
    Estimate, LimitError, Meter, MeterError, ProviderError, ProviderKind, Reservation, TurnError,
    Usage,
    triage::{self, Excerpt},
};
use atoll_moderation::cases::{self as case_store, Case, EventKind, Reporter};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, WriteTransaction, WriteTx};
use atoll_types::{ApiError, CaseId, ErrorCode, NetworkId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::{
    ANNOTATIONS, ATTEMPTS, Annotation, CaseInput, EVIDENCE, Failure, FailureReason, Loaded,
    MAX_HISTORY, MAX_OPEN, OffReason, Paused, READ, RUN, Request, SETTINGS, SourceRef,
    TRIAGE_BUDGET, history, names::Names, status_of,
};
use crate::{
    Context, Impact, Operation, Preview, Principal, Risk,
    assistant::{self, StoreMeter},
    cases, hooks,
    jobs::{self, JobId, JobOperation, JobRef, Maintenance, Step},
};

/// How long one triage job may wait for the provider. A host may attach a
/// shorter one with [Context::with_service] where it restores job owners.
/// The default is [TRIAGE_BUDGET].
#[derive(Clone, Copy, Debug)]
pub struct AssistDeadline(pub Duration);

/// Checkpoint of a job that may send its request.
const RESERVED: &str = "reserved";
/// How often a task with an open request looks whether its job still runs.
const LOOK: Duration = Duration::from_millis(500);

/// How a request ended.
#[derive(Clone, Serialize, Deserialize)]
enum Finding {
    Assessed(Box<Annotation>),
    Failed {
        reason: FailureReason,
        /// Revision of the assist settings the request was sent under.
        revision: u64,
    },
    /// Triage was turned off, a grant or approval withdrawn or the job ended
    /// before anything or anything more was sent.
    Refused(ErrorCode),
}

/// The request of one job.
enum Call {
    /// Nothing was sent yet.
    Reserved,
    Sent {
        case: (NetworkId, CaseId),
        since: Instant,
        task: JoinHandle<()>,
        finding: Arc<OnceLock<Finding>>,
    },
}

/// Requests of this process by job.
#[derive(Default)]
struct Calls(Mutex<HashMap<JobId, Call>>);

#[derive(Default)]
pub(super) struct Triage {
    calls: Arc<Calls>,
}

fn off(reason: OffReason) -> ApiError {
    let (code, message) = match reason {
        OffReason::Disabled => (ErrorCode::Conflict, "AI moderation assist is turned off"),
        OffReason::NoProvider => (ErrorCode::Conflict, "No model provider is configured"),
        OffReason::ProviderNeedsOwner => (
            ErrorCode::Conflict,
            "An owner of the installation must save the model provider again",
        ),
        OffReason::RemoteNotApproved => (
            ErrorCode::Forbidden,
            "Sending moderation material to the remote provider is not approved",
        ),
        OffReason::BudgetExhausted => (
            ErrorCode::Conflict,
            "The assistant budget is spent. Raise it and turn AI moderation assist on again",
        ),
        OffReason::ProviderFailed => (
            ErrorCode::Conflict,
            "Triage is paused because the model provider failed",
        ),
    };
    ApiError::new(code, message)
}

fn nothing() -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, "The case has nothing to assess")
}

fn unknown_person() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Somebody in this case is no longer known, for example after an erasure, so their name cannot be removed from the text. The case cannot be assessed",
    )
}

/// May this requester's material go to the current provider? Asked before
/// every single request. While triage is paused the answer is no, whatever
/// paused it. Only a computed "no tokens left" is left to the meter: it comes
/// after every other check, so it hides no missing approval.
fn permit(
    tx: &impl ReadTransaction,
    principal: &Principal,
    network: NetworkId,
    chat: bool,
) -> Result<Loaded, ApiError> {
    principal.authorize(RUN, None)?;
    principal.authorize(READ, None)?;
    if chat {
        principal.authorize(EVIDENCE, None)?;
    }
    let loaded = status_of(tx, network)?;
    match loaded.status.off_reason {
        None => Ok(loaded),
        Some(OffReason::BudgetExhausted) if loaded.status.paused_at.is_none() => Ok(loaded),
        Some(reason) => Err(off(reason)),
    }
}

/// One text of the case with its speaker, before redaction.
struct Material<'a> {
    speaker: Reporter,
    kind: &'static str,
    text: &'a str,
    reference: String,
}

fn material(case: &Case, chat: bool) -> Vec<Material<'_>> {
    let reports = case.timeline.iter().filter_map(|event| match &event.kind {
        EventKind::Reported {
            reporter, reason, ..
        } => Some(Material {
            speaker: *reporter,
            kind: "report",
            text: reason,
            reference: event.revision.to_string(),
        }),
        _ => None,
    });
    let lines = case
        .evidence
        .iter()
        .filter(|_| chat)
        .filter_map(|snapshot| {
            let dispatch = &snapshot.evidence.dispatch;
            Some(Material {
                speaker: Reporter::Player(dispatch.record.sender),
                kind: "chat",
                text: &dispatch.displayed.first()?.display.text,
                reference: dispatch.record.id.to_string(),
            })
        });
    let mut all: Vec<_> = reports
        .chain(lines)
        .filter(|m| !m.text.trim().is_empty())
        .collect();
    all.truncate(triage::MAX_SOURCES);
    all
}

/// Everything a request needs, decided in one snapshot of the store.
struct Ask {
    store: Store,
    network: NetworkId,
    case: CaseId,
    job: JobId,
    /// The requester, and the directories that know the people of the case.
    ctx: Context,
    settings: assistant::Settings,
    /// Kind and origin of the provider the excerpts were released for.
    destination: Option<(ProviderKind, String)>,
    revision: u64,
    case_revision: u64,
    excerpts: Vec<Excerpt>,
    sources: Vec<SourceRef>,
    chat: bool,
    budget: Duration,
}

impl Ask {
    /// Is the job still active and its request not removed by an erasure?
    fn live(&self, tx: &impl ReadTransaction) -> Result<bool, ApiError> {
        Ok(jobs::active(tx, self.job, Timestamp::now())?
            && requested(tx, self.network, self.case, self.job)?.is_some())
    }

    /// Returns once the job was cancelled or its request removed. A store
    /// that cannot be read says nothing; the gate refuses then.
    async fn ended(&self) {
        loop {
            tokio::time::sleep(LOOK).await;
            if matches!(self.store.read(|tx| Ok(self.live(tx)?)), Ok(false)) {
                return;
            }
        }
    }
}

fn destination(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<Option<(ProviderKind, String)>, ApiError> {
    let found = assistant::destination(tx, &network.to_string())?;
    Ok(found.map(|(kind, origin, _)| (kind, origin)))
}

/// `None` when somebody in the case is unknown: nothing may be sent then.
fn prepare(ctx: &Context, id: CaseId, job: JobId) -> Result<Option<Ask>, ApiError> {
    let (network, _) = cases::staff(ctx)?;
    let store = super::store(ctx)?;
    Ok(store.clone().read(|tx| {
        let request = own_request(tx, network, id, job)?;
        let case = case_store::get(tx, network, id)?;
        let material = material(&case, request.chat);
        if material.is_empty() {
            return Err(nothing().into());
        }
        let chat = material.iter().any(|m| m.kind == "chat");
        let loaded = permit(tx, &ctx.principal, network, chat)?;
        let settings = loaded.provider.ok_or_else(|| off(OffReason::NoProvider))?;
        let Some(names) = Names::of(ctx, network, &case)? else {
            return Ok(None);
        };
        let excerpts = material
            .iter()
            .map(|m| Excerpt {
                speaker: names.speaker(m.speaker, case.subject),
                kind: m.kind.into(),
                text: names.mask(&hooks::scrub(m.text)),
            })
            .collect();
        let sources = material
            .iter()
            .map(|m| SourceRef {
                kind: m.kind.into(),
                reference: m.reference.clone(),
            })
            .collect();
        Ok(Some(Ask {
            store,
            network,
            case: id,
            job,
            ctx: ctx.clone(),
            settings,
            destination: destination(tx, network)?,
            revision: loaded.revision,
            case_revision: case.revision,
            excerpts,
            sources,
            chat,
            budget: ctx
                .service::<AssistDeadline>()
                .map_or(TRIAGE_BUDGET, |limit| limit.0),
        }))
    })?)
}

/// The smallest request any case could make: one excerpt without text.
fn smallest(max_tokens: u32) -> Estimate {
    let messages = triage::request(&[Excerpt {
        speaker: String::new(),
        kind: String::new(),
        text: String::new(),
    }]);
    Estimate {
        prompt_bytes: messages.iter().map(|m| m.content.len() as u64).sum(),
        max_tokens,
    }
}

/// Asks again right before each request of the turn, the repair included,
/// whether the job still runs and may send and whether everybody in the case
/// is still known, and then reserves budget as usual. A reservation that is
/// still open when the turn is dropped is charged, because the provider may
/// already work on the request.
struct Gate<'a> {
    ask: &'a Ask,
    meter: &'a StoreMeter,
    /// Why nothing more may be sent.
    refused: OnceLock<Finding>,
    /// Not even the smallest request fits the budget any more.
    spent: AtomicBool,
    open: Mutex<Option<Reservation>>,
}

impl Gate<'_> {
    fn open(&self) -> MutexGuard<'_, Option<Reservation>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Is everybody in the case still known? An error when the request may not
    /// be sent for any other reason.
    fn allowed(&self) -> Result<bool, ApiError> {
        let ask = self.ask;
        Ok(ask.store.read(|tx| {
            if !ask.live(tx)? {
                return Err(removed().into());
            }
            permit(tx, &ask.ctx.principal, ask.network, ask.chat)?;
            if destination(tx, ask.network)? != ask.destination {
                let message = "The model provider was replaced";
                return Err(ApiError::new(ErrorCode::Conflict, message).into());
            }
            // An unresolved case keeps the text of somebody erased meanwhile.
            let case = case_store::get(tx, ask.network, ask.case)?;
            Ok(Names::of(&ask.ctx, ask.network, &case)?.is_some())
        })?)
    }
}

impl Drop for Gate<'_> {
    fn drop(&mut self) {
        if let Some(reservation) = self.open().take()
            && self.meter.settle(reservation, None).is_err()
        {
            tracing::warn!("a triage reservation could not be settled");
        }
    }
}

impl Meter for Gate<'_> {
    fn reserve(&self, estimate: Estimate) -> Result<Reservation, MeterError> {
        let refused = match self.allowed() {
            Ok(true) => None,
            Ok(false) => Some(Finding::Failed {
                reason: FailureReason::PersonUnknown,
                revision: self.ask.revision,
            }),
            Err(error) => Some(Finding::Refused(error.code)),
        };
        if let Some(finding) = refused {
            let _ = self.refused.set(finding);
            return Err(MeterError::Unavailable);
        }
        let reserved = self.meter.reserve(estimate);
        match reserved {
            Ok(reservation) => *self.open() = Some(reservation),
            Err(MeterError::Limit(LimitError::Tokens | LimitError::Cost)) => {
                let spent = self.meter.spent(smallest(estimate.max_tokens));
                self.spent.store(spent, Ordering::Release);
            }
            Err(_) => {}
        }
        reserved
    }
    fn settle(&self, reservation: Reservation, usage: Option<Usage>) -> Result<(), MeterError> {
        self.open().take();
        self.meter.settle(reservation, usage)
    }
    fn release(&self, reservation: Reservation) -> Result<(), MeterError> {
        self.open().take();
        self.meter.release(reservation)
    }
}

/// Which failures are the provider's and which may come from the case text.
fn reason(error: &TurnError) -> FailureReason {
    match error {
        // A repair sends the rejected answer along and may outgrow the limit.
        TurnError::Meter(MeterError::Limit(LimitError::Prompt), steps) if !steps.is_empty() => {
            FailureReason::InvalidAnswer
        }
        TurnError::Meter(MeterError::Limit(LimitError::Prompt), _) => FailureReason::TooLong,
        // The gate knows whether a shorter case would still fit.
        TurnError::Meter(MeterError::Limit(LimitError::Tokens | LimitError::Cost), _) => {
            FailureReason::BudgetTooSmall
        }
        TurnError::Meter(MeterError::Limit(LimitError::PaidSpendingDisabled), _) => {
            FailureReason::BudgetExhausted
        }
        TurnError::Meter(MeterError::Unavailable, _) => FailureReason::Interrupted,
        TurnError::Provider(error, _) => match error {
            // 403 too: gateways answer it when their own filter flags a text.
            ProviderError::Rejected(400 | 403 | 413 | 422 | 451) => FailureReason::RequestRejected,
            ProviderError::Rejected(429) => FailureReason::ProviderBusy,
            ProviderError::Rejected(408) | ProviderError::Uncertain => FailureReason::TimedOut,
            ProviderError::Rejected(_) | ProviderError::Unavailable => {
                FailureReason::ProviderFailed
            }
            ProviderError::Protocol => FailureReason::InvalidAnswer,
        },
        TurnError::Invalid(..) | TurnError::Repeated(..) => FailureReason::InvalidAnswer,
        TurnError::Deadline(_) => FailureReason::TimedOut,
    }
}

async fn ask(ask: Ask) -> Finding {
    let failed = |reason| Finding::Failed {
        reason,
        revision: ask.revision,
    };
    let deadline = Instant::now() + ask.budget;
    let connected = assistant::connect(
        &ask.store,
        &ask.network.to_string(),
        &ask.settings,
        ask.budget.min(assistant::PROVIDER_TIMEOUT),
    )
    .await;
    let Ok(Some((provider, meter))) = connected else {
        return failed(FailureReason::ProviderFailed);
    };
    let gate = Gate {
        ask: &ask,
        meter: &meter,
        refused: OnceLock::new(),
        spent: AtomicBool::new(false),
        open: Mutex::new(None),
    };
    let turn = atoll_ai::run(
        &provider,
        &gate,
        &ask.settings.limits,
        triage::request(&ask.excerpts),
        deadline,
        |answer| triage::parse(answer, ask.excerpts.len()),
    );
    let outcome = tokio::select! {
        // An answer that is there is settled with its real usage, even if
        // the job has ended.
        biased;
        outcome = turn => outcome,
        () = ask.ended() => return Finding::Refused(ErrorCode::Conflict),
    };
    if let Some(finding) = gate.refused.get() {
        return finding.clone();
    }
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(_) if gate.spent.load(Ordering::Acquire) => {
            return failed(FailureReason::BudgetExhausted);
        }
        Err(error) => return failed(reason(&error)),
    };
    drop(gate);
    let mut assessment = outcome.value;
    assessment.summary = hooks::scrub(&assessment.summary);
    Finding::Assessed(Box::new(Annotation {
        number: 0,
        advisory: true,
        evidence: ask.chat,
        assessment,
        sources: ask.sources,
        provider: ask.settings.provider.kind,
        model: outcome
            .steps
            .last()
            .map(|s| s.model.clone())
            .unwrap_or_default(),
        case_revision: ask.case_revision,
        requested_by: ask.ctx.principal.id,
        at: Timestamp::now(),
        review: None,
    }))
}

fn removed() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "This request was removed")
}

/// The case's newest request, if this job made it.
fn requested(
    tx: &impl ReadTransaction,
    network: NetworkId,
    case: CaseId,
    job: JobId,
) -> Result<Option<Request>, ApiError> {
    Ok(tx
        .get(ATTEMPTS, &(network, case))?
        .and_then(|row| row.value.request)
        .filter(|request| request.job_id == job))
}

fn own_request(
    tx: &impl ReadTransaction,
    network: NetworkId,
    case: CaseId,
    job: JobId,
) -> Result<Request, ApiError> {
    requested(tx, network, case, job)?.ok_or_else(removed)
}

/// Turn triage off for the network, unless a manager changed the settings
/// after the failed request was prepared.
fn pause(
    tx: &mut WriteTx,
    network: NetworkId,
    revision: u64,
    reason: OffReason,
) -> Result<(), ApiError> {
    if let Some(row) = tx.get(SETTINGS, &network)?
        && row.version == revision
    {
        let mut settings = row.value;
        settings.paused = Some(Paused {
            reason,
            at: Timestamp::now(),
        });
        tx.put(SETTINGS, &network, &settings, Some(revision))?;
        tracing::info!(reason = ?reason, "AI moderation assist paused");
    }
    Ok(())
}

impl Calls {
    fn lock(&self) -> MutexGuard<'_, HashMap<JobId, Call>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drop what is left of cancelled and finished jobs, answers included. A
    /// request that is still open stays until its task has ended.
    fn forget(&self, store: &Store) -> Result<(), ApiError> {
        let known: Vec<JobId> = self.lock().keys().copied().collect();
        if known.is_empty() {
            return Ok(());
        }
        let now = Timestamp::now();
        let gone = store.read(|tx| {
            let mut gone = Vec::new();
            for id in known {
                if !jobs::active(tx, id, now)? {
                    gone.push(id);
                }
            }
            Ok(gone)
        })?;
        self.lock().retain(|id, call| {
            let open = matches!(call, Call::Sent { task, .. } if !task.is_finished());
            open || !gone.contains(id)
        });
        Ok(())
    }
}

/// Has another job of this case, such as a cancelled one, a request open?
fn occupied(calls: &HashMap<JobId, Call>, job: JobId, wanted: (NetworkId, CaseId)) -> bool {
    calls.iter().any(|(id, call)| {
        *id != job
            && matches!(call, Call::Sent { case, task, .. }
                if *case == wanted && !task.is_finished())
    })
}

impl Triage {
    /// Finished answers do not stay in memory until somebody asks again.
    pub(super) fn maintenance(&self) -> Maintenance {
        let calls = self.calls.clone();
        Box::new(move |store, _| calls.forget(store))
    }
}

/// Look often at first, then every two seconds.
fn pace(waited: Duration) -> Duration {
    (waited / 2).clamp(Duration::from_millis(50), Duration::from_secs(2))
}

impl Operation for Triage {
    type Input = CaseInput;
    type Output = JobRef;
    const NAME: &'static str = "moderation.assist.triage";
    const SUMMARY: &'static str = "Ask for an advisory toxicity score and case summary";
    const DESCRIPTION: &'static str = "Queues a job that sends the case's redacted report reasons, and its preserved chat if you hold moderation.evidence, to the network's provider. Read moderation.assist.get for its state and result, an advisory annotation that never sanctions, replies or changes the case. Refused while triage is off, while another request for the same case or two of your own run, and when somebody in the case is no longer known, because their name could not be masked. Also needs moderation.read. Spends the shared assistant budget.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = RUN;
    const IDEMPOTENT: bool = false;
}

impl JobOperation for Triage {
    const RELATED_GRANTS: &'static [&'static str] = &[READ];
    // Whoever asks and closes the browser finds the assessment later.
    const OUTLIVES_SESSION: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &CaseInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = super::reader(ctx)?;
        let key = (network, input.id);
        let case = case_store::get(tx, network, input.id)?;
        // The worker repeats this preview before it publishes. The settings
        // may have changed by then, which matters for sending, not for
        // storing an answer.
        if ctx.service::<JobRef>().is_err() {
            if let Some(reason) = status_of(tx, network)?.status.off_reason {
                return Err(off(reason));
            }
            if material(&case, ctx.principal.allows(EVIDENCE)).is_empty() {
                return Err(nothing());
            }
            if Names::of(ctx, network, &case)?.is_none() {
                return Err(unknown_person());
            }
            let count = tx.get(ANNOTATIONS, &key)?.map_or(0, |row| row.value.len());
            if count >= MAX_HISTORY {
                return Err(history::full());
            }
            let request = tx.get(ATTEMPTS, &key)?.and_then(|row| row.value.request);
            if let Some(request) = request
                && jobs::active(tx, request.job_id, Timestamp::now())?
            {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "An assessment of this case is already running. Wait for its result",
                ));
            }
            let own = &ctx.principal.id;
            if jobs::unfinished(tx, own, Self::NAME, Timestamp::now())? >= MAX_OPEN {
                return Err(ApiError::new(
                    ErrorCode::RateLimited,
                    "You already have two assessments running. Wait until one of them ends",
                ));
            }
        }
        Ok(Preview {
            observed: json!(input.id),
            impact: Impact {
                changes: json!({"annotation": "advisory"}),
                resources: vec![format!("moderation.assist.annotation:{}", input.id)],
                cost: Some("One model request from the shared assistant budget".into()),
                ..Impact::default()
            },
        })
    }

    fn admitted(
        &self,
        ctx: &Context,
        input: &CaseInput,
        job: JobId,
        tx: &mut WriteTx,
    ) -> Result<(), ApiError> {
        let (network, _) = cases::staff(ctx)?;
        let key = (network, input.id);
        let row = tx.get(ATTEMPTS, &key)?;
        let mut attempts = row.map(|row| row.value).unwrap_or_default();
        attempts.request = Some(Request {
            job_id: job,
            requested_by: ctx.principal.id.clone(),
            at: Timestamp::now(),
            chat: ctx.principal.allows(EVIDENCE),
        });
        tx.put(ATTEMPTS, &key, &attempts, None)?;
        Ok(())
    }

    fn step(&self, ctx: &Context, input: &CaseInput, checkpoint: Value) -> Result<Step, ApiError> {
        let job = ctx.service::<JobRef>()?.job_id;
        let wait = |after| Step::Yield {
            checkpoint: json!(RESERVED),
            retry_after: after,
        };
        if checkpoint.is_null() {
            // Persist first that this process may send. Whoever finds the
            // checkpoint without the entry knows that a request may be lost.
            self.calls.forget(&super::store(ctx)?)?;
            self.calls.lock().insert(job, Call::Reserved);
            return Ok(wait(Duration::ZERO));
        }
        let mut calls = self.calls.lock();
        let unsent = |reason| Finding::Failed {
            reason,
            revision: 0,
        };
        let interrupted = unsent(FailureReason::Interrupted);
        let finding = match calls.get(&job) {
            None => interrupted,
            Some(Call::Reserved) => {
                let case = (cases::staff(ctx)?.0, input.id);
                if occupied(&calls, job, case) {
                    return Ok(wait(LOOK));
                }
                let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
                    ApiError::new(ErrorCode::Unavailable, "The model client is unavailable")
                })?;
                let Some(request) = prepare(ctx, input.id, job)? else {
                    let finding = unsent(FailureReason::PersonUnknown);
                    return Ok(Step::Ready(crate::encode(finding)?));
                };
                let finding = Arc::new(OnceLock::new());
                let slot = finding.clone();
                let task = runtime.spawn(async move {
                    let _ = slot.set(ask(request).await);
                });
                let since = Instant::now();
                calls.insert(
                    job,
                    Call::Sent {
                        case,
                        since,
                        task,
                        finding,
                    },
                );
                return Ok(wait(pace(Duration::ZERO)));
            }
            Some(Call::Sent {
                since,
                task,
                finding,
                ..
            }) => {
                // Read the task's end before its result, never after.
                let ended = task.is_finished();
                match finding.get() {
                    Some(finding) => finding.clone(),
                    None if ended => interrupted,
                    None => return Ok(wait(pace(since.elapsed()))),
                }
            }
        };
        if let Finding::Refused(code) = finding {
            return Err(ApiError::new(
                code,
                "Triage was turned off or the request is no longer allowed",
            ));
        }
        Ok(Step::Ready(crate::encode(finding)?))
    }

    fn publish(
        &self,
        ctx: &Context,
        input: &CaseInput,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<Option<BlobId>, ApiError> {
        let (network, _) = cases::staff(ctx)?;
        let job = ctx.service::<JobRef>()?.job_id;
        // An erasure of the reported player removes the request.
        let request = own_request(tx, network, input.id, job)?;
        let finding = serde_json::from_value(ready)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Unreadable triage result"))?;
        match finding {
            Finding::Assessed(annotation) => {
                history::append(tx, network, input.id, *annotation)?;
            }
            Finding::Failed { reason, revision } => {
                let key = (network, input.id);
                let row = tx.get(ATTEMPTS, &key)?;
                let mut attempts = row.map(|row| row.value).unwrap_or_default();
                history::fail(
                    &mut attempts,
                    Failure {
                        job_id: job,
                        reason,
                        requested_by: request.requested_by,
                        at: Timestamp::now(),
                    },
                );
                tx.put(ATTEMPTS, &key, &attempts, None)?;
                match reason {
                    FailureReason::ProviderFailed => {
                        pause(tx, network, revision, OffReason::ProviderFailed)?;
                    }
                    FailureReason::BudgetExhausted => {
                        pause(tx, network, revision, OffReason::BudgetExhausted)?;
                    }
                    _ => {}
                }
            }
            Finding::Refused(_) => {}
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use atoll_ai::Rejection;

    use super::*;

    #[test]
    fn only_the_providers_own_failures_pause_the_network() {
        let provider = |error| reason(&TurnError::Provider(error, vec![]));
        for (error, expected) in [
            (ProviderError::Unavailable, FailureReason::ProviderFailed),
            (ProviderError::Rejected(401), FailureReason::ProviderFailed),
            (ProviderError::Rejected(402), FailureReason::ProviderFailed),
            (ProviderError::Rejected(404), FailureReason::ProviderFailed),
            (ProviderError::Rejected(503), FailureReason::ProviderFailed),
            (ProviderError::Rejected(400), FailureReason::RequestRejected),
            (ProviderError::Rejected(403), FailureReason::RequestRejected),
            (ProviderError::Rejected(429), FailureReason::ProviderBusy),
            (ProviderError::Protocol, FailureReason::InvalidAnswer),
            (ProviderError::Uncertain, FailureReason::TimedOut),
        ] {
            assert_eq!(provider(error), expected, "{error}");
        }
        let limit = |limit| reason(&TurnError::Meter(MeterError::Limit(limit), vec![]));
        assert_eq!(limit(LimitError::Prompt), FailureReason::TooLong);
        assert_eq!(limit(LimitError::Cost), FailureReason::BudgetTooSmall);
        assert_eq!(
            limit(LimitError::PaidSpendingDisabled),
            FailureReason::BudgetExhausted
        );
        assert_eq!(
            reason(&TurnError::Invalid(Rejection::new("", "x"), vec![])),
            FailureReason::InvalidAnswer
        );
    }

    #[tokio::test]
    async fn maintenance_drops_the_answers_of_ended_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let triage = Triage::default();
        let call = |task| Call::Sent {
            case: (NetworkId::generate(), CaseId::generate()),
            since: Instant::now(),
            task,
            finding: Arc::new(OnceLock::from(Finding::Refused(ErrorCode::Conflict))),
        };
        let mut done = tokio::spawn(async {});
        (&mut done).await.unwrap();
        let (ended, open) = (JobId::generate(), JobId::generate());
        let waiting = tokio::spawn(std::future::pending());
        let calls = triage.calls.clone();
        calls.lock().insert(ended, call(done));
        calls.lock().insert(open, call(waiting));
        // As the control process runs it. The store knows neither job, as
        // after their end.
        let mut registry = crate::Registry::default();
        super::super::offer(&mut registry, triage).unwrap();
        registry.run_maintenance(&store, Timestamp::now()).unwrap();
        let left: Vec<_> = calls.lock().keys().copied().collect();
        assert_eq!(left, [open], "an open request stays until its task ends");
    }

    #[test]
    fn waiting_for_an_answer_slows_down() {
        assert_eq!(pace(Duration::ZERO), Duration::from_millis(50));
        assert_eq!(pace(Duration::from_secs(1)), Duration::from_millis(500));
        assert_eq!(pace(Duration::from_secs(90)), Duration::from_secs(2));
    }
}
