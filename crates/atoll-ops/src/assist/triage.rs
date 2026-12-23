//! `moderation.assist.triage`: a durable job around one model turn.
//!
//! The job first reserves its place, then checks the settings, the approval
//! and the requester's grants again, builds the redacted excerpts and hands
//! the request to a task of its own. Each further step only looks whether the
//! answer is there, so a provider that never answers holds up no other job
//! and no shutdown. A request is sent at most once: after a restart the job
//! records an interrupted attempt instead of asking again.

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
    MAX_HISTORY, OffReason, Paused, RUN, Request, SETTINGS, SourceRef, TRIAGE_BUDGET, history,
    names::Names, status_of,
};
use crate::{
    Context, Impact, Operation, Preview, Principal, Risk, assistant, cases, hooks,
    jobs::{self, JobId, JobOperation, JobRef, Step},
};

/// How long one triage job may wait for the provider. A host may attach a
/// shorter one with [Context::with_service] where it restores job owners.
/// The default is [TRIAGE_BUDGET].
#[derive(Clone, Copy, Debug)]
pub struct AssistDeadline(pub Duration);

/// Checkpoint of a job that may send its request.
const RESERVED: &str = "reserved";

/// How a request ended.
#[derive(Clone, Serialize, Deserialize)]
enum Finding {
    Assessed(Box<Annotation>),
    Failed {
        reason: FailureReason,
        /// Revision of the assist settings the request was sent under.
        revision: u64,
    },
    /// Triage was turned off, or a grant or approval withdrawn, before
    /// anything or anything more was sent.
    Refused,
}

/// Requests of this process by job.
enum CallState {
    /// Nothing was sent yet.
    Reserved,
    Sent {
        since: Instant,
        task: JoinHandle<()>,
        finding: Arc<OnceLock<Finding>>,
    },
}

#[derive(Default)]
pub(super) struct Triage {
    calls: Mutex<HashMap<JobId, CallState>>,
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
        OffReason::BudgetExhausted => (ErrorCode::Conflict, "The assistant budget is spent"),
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

/// May this requester's material go to the current provider? Asked before
/// every single request. A spent budget is left to the meter.
fn permit(
    tx: &impl ReadTransaction,
    principal: &Principal,
    network: NetworkId,
    chat: bool,
) -> Result<Loaded, ApiError> {
    principal.authorize(RUN, None)?;
    if chat {
        principal.authorize(EVIDENCE, None)?;
    }
    let loaded = status_of(tx, network)?;
    match loaded.status.off_reason {
        None | Some(OffReason::BudgetExhausted) => Ok(loaded),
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
    principal: Principal,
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

fn destination(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<Option<(ProviderKind, String)>, ApiError> {
    let found = assistant::destination(tx, &network.to_string())?;
    Ok(found.map(|(kind, origin, _)| (kind, origin)))
}

fn prepare(ctx: &Context, id: CaseId, job: JobId) -> Result<Ask, ApiError> {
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
        let names = Names::of(ctx, network, &case)?;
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
        Ok(Ask {
            store,
            network,
            principal: ctx.principal.clone(),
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
        })
    })?)
}

/// Asks again for permission right before each request of the turn, the
/// repair included, and then reserves budget as usual.
struct Gate<'a> {
    ask: &'a Ask,
    meter: &'a dyn Meter,
    refused: AtomicBool,
}

impl Meter for Gate<'_> {
    fn reserve(&self, estimate: Estimate) -> Result<Reservation, MeterError> {
        let ask = self.ask;
        let allowed = ask.store.read(|tx| {
            permit(tx, &ask.principal, ask.network, ask.chat)?;
            Ok(destination(tx, ask.network)? == ask.destination)
        });
        if !matches!(allowed, Ok(true)) {
            self.refused.store(true, Ordering::Release);
            return Err(MeterError::Unavailable);
        }
        self.meter.reserve(estimate)
    }
    fn settle(&self, reservation: Reservation, usage: Option<Usage>) -> Result<(), MeterError> {
        self.meter.settle(reservation, usage)
    }
    fn release(&self, reservation: Reservation) -> Result<(), MeterError> {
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
        TurnError::Meter(MeterError::Limit(_), _) => FailureReason::BudgetExhausted,
        TurnError::Meter(MeterError::Unavailable, _) => FailureReason::Interrupted,
        TurnError::Provider(error, _) => match error {
            ProviderError::Rejected(400 | 413 | 422 | 451) => FailureReason::RequestRejected,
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
        refused: AtomicBool::new(false),
    };
    let outcome = atoll_ai::run(
        &provider,
        &gate,
        &ask.settings.limits,
        triage::request(&ask.excerpts),
        deadline,
        |answer| triage::parse(answer, ask.excerpts.len()),
    )
    .await;
    if gate.refused.load(Ordering::Acquire) {
        return Finding::Refused;
    }
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => return failed(reason(&error)),
    };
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
        requested_by: ask.principal.id,
        at: Timestamp::now(),
        review: None,
    }))
}

fn own_request(
    tx: &impl ReadTransaction,
    network: NetworkId,
    case: CaseId,
    job: JobId,
) -> Result<Request, ApiError> {
    tx.get(ATTEMPTS, &(network, case))?
        .and_then(|row| row.value.request)
        .filter(|request| request.job_id == job)
        .ok_or_else(|| ApiError::new(ErrorCode::Conflict, "This request was removed"))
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

impl Triage {
    fn calls(&self) -> MutexGuard<'_, HashMap<JobId, CallState>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drop what is left of cancelled and finished jobs. A request that is
    /// still open ends by itself at its deadline; its answer is discarded.
    fn forget(&self, store: &Store) -> Result<(), ApiError> {
        let known: Vec<JobId> = self.calls().keys().copied().collect();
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
        self.calls().retain(|id, _| !gone.contains(id));
        Ok(())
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
    const DESCRIPTION: &'static str = "Queues a job that sends the case's redacted report reasons, and its preserved chat if you hold moderation.evidence, to the network's provider. Read moderation.assist.get for its state and result, an advisory annotation that never sanctions, replies or changes the case. Refused while triage is off and while another request for the same case runs. Spends the shared assistant budget.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = RUN;
    const IDEMPOTENT: bool = false;
}

impl JobOperation for Triage {
    fn preview(
        &self,
        ctx: &Context,
        input: &CaseInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (network, _) = cases::staff(ctx)?;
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
            self.forget(&super::store(ctx)?)?;
            self.calls().insert(job, CallState::Reserved);
            return Ok(wait(Duration::ZERO));
        }
        let mut calls = self.calls();
        let interrupted = Finding::Failed {
            reason: FailureReason::Interrupted,
            revision: 0,
        };
        let finding = match calls.get(&job) {
            None => interrupted,
            Some(CallState::Reserved) => {
                let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
                    ApiError::new(ErrorCode::Unavailable, "The model client is unavailable")
                })?;
                let request = prepare(ctx, input.id, job)?;
                let finding = Arc::new(OnceLock::new());
                let slot = finding.clone();
                let task = runtime.spawn(async move {
                    let _ = slot.set(ask(request).await);
                });
                let since = Instant::now();
                calls.insert(
                    job,
                    CallState::Sent {
                        since,
                        task,
                        finding,
                    },
                );
                return Ok(wait(pace(Duration::ZERO)));
            }
            Some(CallState::Sent {
                since,
                task,
                finding,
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
        if matches!(finding, Finding::Refused) {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Triage was turned off or its approval withdrawn",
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
            Finding::Refused => {}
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
            (ProviderError::Rejected(503), FailureReason::ProviderFailed),
            (ProviderError::Rejected(400), FailureReason::RequestRejected),
            (ProviderError::Rejected(429), FailureReason::ProviderBusy),
            (ProviderError::Protocol, FailureReason::InvalidAnswer),
            (ProviderError::Uncertain, FailureReason::TimedOut),
        ] {
            assert_eq!(provider(error), expected, "{error}");
        }
        let limit = |limit| reason(&TurnError::Meter(MeterError::Limit(limit), vec![]));
        assert_eq!(limit(LimitError::Prompt), FailureReason::TooLong);
        assert_eq!(limit(LimitError::Cost), FailureReason::BudgetExhausted);
        assert_eq!(
            reason(&TurnError::Invalid(Rejection::new("", "x"), vec![])),
            FailureReason::InvalidAnswer
        );
    }

    #[test]
    fn waiting_for_an_answer_slows_down() {
        assert_eq!(pace(Duration::ZERO), Duration::from_millis(50));
        assert_eq!(pace(Duration::from_secs(1)), Duration::from_millis(500));
        assert_eq!(pace(Duration::from_secs(90)), Duration::from_secs(2));
    }
}
