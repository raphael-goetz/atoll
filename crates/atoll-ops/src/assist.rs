//! AI moderation assist: optional toxicity triage and case summaries.
//!
//! Off by default. When a manager turns it on, `moderation.assist.triage`
//! queues a job that sends a case's redacted report reasons and, for staff
//! with the evidence duty, its preserved chat to the provider configured for
//! the network in [crate::assistant]: the same settings, sealed key and
//! budgets as Tern. Remote providers additionally need explicit approval to
//! receive moderation material (AI-038).
//!
//! Results are advisory. They are stored as annotations next to the case and
//! labeled advisory in every response, and nothing in this module creates,
//! changes or lifts a sanction or changes the case. An annotation made from
//! preserved chat is readable only with the evidence duty.
//!
//! When the budget is spent or the provider cannot be used, triage turns
//! itself off, records why, and moderation carries on. An answer that does
//! not fit counts as a failed attempt of that case and changes nothing else.

mod history;
mod names;
mod triage;

use std::time::Duration;

use atoll_ai::{ProviderKind, ProviderSettings, triage::Assessment};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, CaseId, ErrorCode, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices, assistant, cases,
    jobs::{self, JobId},
};
pub use history::{
    append, discover, erase, erase_case, erase_staff, expired, export, retain, staff_activity,
};
pub use triage::AssistDeadline;

/// Grant to turn AI moderation assist on or off. The provider itself is
/// configured with `assistant.configure`.
pub const MANAGE: &str = "moderation.assist.manage";
/// Grant to run triage and read or review annotations. Each of them also needs
/// the right to read cases, because an assessment retells one.
pub const RUN: &str = "moderation.assist";
const READ: &str = "moderation.read";
/// Most annotations kept per case. Older ones are never overwritten; a full
/// history refuses further triage of that case.
pub const MAX_HISTORY: usize = 64;
/// Most assessments one person may have open at a time. Fewer than the jobs
/// per person, so that a slow provider never keeps them from other jobs.
pub const MAX_OPEN: usize = 2;
const EVIDENCE: &str = "moderation.evidence";
/// Longest time one triage job waits for the provider.
pub const TRIAGE_BUDGET: Duration = Duration::from_secs(120);
/// Period of the review counts in `moderation.assist.status`.
const REVIEW_PERIOD: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Annotations and attempts, player-data tables for the privacy registry.
pub const TABLES: &[&str] = &[
    "moderation.assist.annotations",
    "moderation.assist.attempts",
];

const SETTINGS: Table<NetworkId, AssistSettings> = Table::new("moderation.assist.settings", 1);
const ANNOTATIONS: Table<(NetworkId, CaseId), Vec<Annotation>> =
    Table::new("moderation.assist.annotations", 1);
const ATTEMPTS: Table<(NetworkId, CaseId), Attempts> = Table::new("moderation.assist.attempts", 1);

/// The newest request and recent failures of one case. Holds no case text.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Attempts {
    request: Option<Request>,
    failures: Vec<Failure>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Request {
    job_id: JobId,
    requested_by: String,
    at: Timestamp,
    /// The requester held the evidence duty, so preserved chat is included.
    chat: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct AssistSettings {
    enabled: bool,
    remote_evidence: bool,
    paused: Option<Paused>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Paused {
    reason: OffReason,
    at: Timestamp,
}

/// Why triage is not running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OffReason {
    /// Nobody turned it on. The default.
    Disabled,
    /// The network has no model provider.
    NoProvider,
    /// The provider has a loopback or private address and was saved before
    /// that needed permission. An owner of the installation must save it again;
    /// triage then resumes by itself.
    ProviderNeedsOwner,
    /// The provider is remote and sending moderation material to it was not approved.
    RemoteNotApproved,
    /// The token or cost budget is spent. Raise it and turn triage on again.
    BudgetExhausted,
    /// The provider could not be reached, refused the request or reported an
    /// error of its own. Turn triage on again to retry.
    ProviderFailed,
}

/// Why an attempt produced no annotation. Only `provider_failed` and
/// `budget_exhausted` also pause triage for the network. Every other reason
/// can come from the text of one case and stays with that case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    /// The model did not answer in the closed format.
    InvalidAnswer,
    /// No complete answer arrived before the deadline.
    TimedOut,
    /// The case text is longer than one request may be.
    TooLong,
    /// The case needs more of the budget than is left. A shorter case may
    /// still fit.
    BudgetTooSmall,
    /// Somebody in the case is unknown, for example because their data was
    /// erased, so their name could not be masked. Nothing was sent, or nothing
    /// more if it happened during the attempt.
    PersonUnknown,
    /// The provider would not process this request.
    RequestRejected,
    /// The provider asked to slow down.
    ProviderBusy,
    /// The control process stopped or lost its storage during the request.
    /// It is not repeated, because the provider may have charged for it.
    Interrupted,
    /// The provider failed; triage is paused.
    ProviderFailed,
    /// The budget is spent; triage is paused.
    BudgetExhausted,
}

/// An attempt that produced no annotation. Holds no case or answer text.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Failure {
    /// The job.
    pub job_id: JobId,
    /// What went wrong.
    pub reason: FailureReason,
    /// Staff member who asked.
    pub requested_by: String,
    /// When the attempt ended.
    pub at: Timestamp,
}

/// Staff decisions about recent suggestions, so that a manager can judge the
/// model. Numbers only.
#[derive(Clone, Copy, Default, Serialize, JsonSchema)]
pub struct Decisions {
    /// Length of the period in days.
    pub days: u32,
    /// Annotations of the period that staff accepted.
    pub accepted: usize,
    /// Annotations of the period that staff overrode.
    pub overridden: usize,
}

/// Whether triage runs, and why not.
#[derive(Serialize, JsonSchema)]
pub struct AssistStatus {
    /// Always true: results never take effect on their own.
    pub advisory: bool,
    /// The manager's setting.
    pub enabled: bool,
    /// Whether a triage request would be sent now.
    pub active: bool,
    /// Why not, when inactive.
    pub off_reason: Option<OffReason>,
    /// When triage turned itself off.
    pub paused_at: Option<Timestamp>,
    /// The network's provider, shared with Tern.
    pub provider: Option<ProviderSettings>,
    /// Tokens left in the shared budget.
    pub remaining_tokens: u64,
    /// What staff decided about the annotations of the last 30 days.
    pub decisions: Decisions,
}

/// One stored model assessment of a case.
#[derive(Clone, Serialize, Deserialize)]
pub struct Annotation {
    /// Position in the case's history, starting at zero.
    pub number: u32,
    /// Always true.
    pub advisory: bool,
    /// Whether the model read preserved chat. Annotations stored before this
    /// was recorded count as made from it.
    #[serde(default = "unmarked")]
    pub evidence: bool,
    /// The validated answer.
    pub assessment: Assessment,
    /// What the indexes in `assessment.sources` refer to, without text.
    pub sources: Vec<SourceRef>,
    /// Provider kind that answered.
    pub provider: ProviderKind,
    /// Model that answered.
    pub model: String,
    /// Case revision the assessment saw.
    pub case_revision: u64,
    /// Staff member who asked.
    pub requested_by: String,
    /// Time of the answer.
    pub at: Timestamp,
    /// Absent until a staff member reviews the suggestion.
    pub review: Option<Review>,
}

/// A source the model saw.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct SourceRef {
    /// `report` or `chat`.
    pub kind: String,
    /// Case timeline revision of a report, or the preserved message ID.
    pub reference: String,
}

/// A staff decision about a suggestion.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Review {
    /// Whether the staff member agreed.
    pub accepted: bool,
    /// Who reviewed.
    pub by: String,
    /// When.
    pub at: Timestamp,
}

fn unmarked() -> bool {
    true
}

/// The network's settings as one transaction sees them.
struct Loaded {
    /// Revision of the assist settings, zero before the first change.
    revision: u64,
    provider: Option<assistant::Settings>,
    status: AssistStatus,
}

fn status_of(tx: &impl ReadTransaction, network: NetworkId) -> Result<Loaded, ApiError> {
    let row = tx.get(SETTINGS, &network)?;
    let revision = row.as_ref().map_or(0, |row| row.version);
    let settings = row.map(|row| row.value).unwrap_or_default();
    let (provider, ledger) = assistant::load_in(tx, &network.to_string())?;
    let remaining_tokens = provider
        .as_ref()
        .map_or(0, |p| ledger.remaining_tokens(&p.limits));
    let off_reason = if !settings.enabled {
        Some(OffReason::Disabled)
    } else if let Some(paused) = &settings.paused {
        Some(paused.reason)
    } else {
        match &provider {
            None => Some(OffReason::NoProvider),
            // Not a pause: it ends as soon as an owner saved the provider.
            Some(p) if p.needs_owner() => Some(OffReason::ProviderNeedsOwner),
            Some(p) if p.provider.kind == ProviderKind::Remote && !settings.remote_evidence => {
                Some(OffReason::RemoteNotApproved)
            }
            Some(_) if remaining_tokens == 0 => Some(OffReason::BudgetExhausted),
            Some(_) => None,
        }
    };
    let status = AssistStatus {
        advisory: true,
        enabled: settings.enabled,
        active: off_reason.is_none(),
        off_reason,
        paused_at: settings.paused.as_ref().map(|p| p.at),
        provider: provider.as_ref().map(|p| p.provider.clone()),
        remaining_tokens,
        decisions: Decisions::default(),
    };
    Ok(Loaded {
        revision,
        provider,
        status,
    })
}

/// Was sending moderation material to a remote provider approved?
pub(crate) fn remote_approved(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<bool, ApiError> {
    Ok(tx
        .get(SETTINGS, &network)?
        .is_some_and(|row| row.value.remote_evidence))
}

/// Withdraw that approval: it was given for a provider that is replaced.
pub(crate) fn withdraw_remote(tx: &mut WriteTx, network: NetworkId) -> Result<(), ApiError> {
    if let Some(row) = tx.get(SETTINGS, &network)?
        && row.value.remote_evidence
    {
        let mut settings = row.value;
        settings.remote_evidence = false;
        tx.put(SETTINGS, &network, &settings, Some(row.version))?;
    }
    Ok(())
}

/// The network of a staff member who may read its cases.
fn reader(ctx: &Context) -> Result<NetworkId, ApiError> {
    ctx.principal.authorize(READ, None).map_err(|error| {
        if error.code == ErrorCode::Forbidden {
            error.with_guidance(
                "An assessment retells its case, so this also needs moderation.read. Ask for a role that may read cases, such as moderator.",
            )
        } else {
            error
        }
    })?;
    Ok(cases::staff(ctx)?.0)
}

fn store(ctx: &Context) -> Result<Store, ApiError> {
    Ok(ctx.service::<WriteServices>()?.store.clone())
}

/// Input without fields.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

struct Status;

impl Operation for Status {
    type Input = Empty;
    type Output = AssistStatus;
    const NAME: &'static str = "moderation.assist.status";
    const SUMMARY: &'static str = "Show whether AI moderation assist runs and why not";
    const DESCRIPTION: &'static str = "Returns the setting, whether triage would run now, the reason it is off (disabled, no provider, remote disclosure not approved, budget exhausted or provider failed), the shared provider and how many annotations of the last 30 days staff accepted and overrode. Results are always advisory.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = READ;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Status {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<AssistStatus, ApiError> {
        let (network, _) = cases::staff(ctx)?;
        Ok(store(ctx)?.read(|tx| {
            let mut status = status_of(tx, network)?.status;
            status.decisions = history::decisions(tx, network, Timestamp::now())?;
            Ok(status)
        })?)
    }
}

/// Input of `moderation.assist.configure`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigureInput {
    /// Turn triage on. Also clears an automatic pause.
    pub enabled: bool,
    /// Allow sending redacted moderation material to a remote provider.
    #[serde(default)]
    pub allow_remote_evidence: bool,
}

/// Setting after apply.
#[derive(Serialize, JsonSchema)]
pub struct Configured {
    /// The manager's setting.
    pub enabled: bool,
    /// Remote disclosure approval.
    pub allow_remote_evidence: bool,
}

struct Configure;

impl Operation for Configure {
    type Input = ConfigureInput;
    type Output = Configured;
    const NAME: &'static str = "moderation.assist.configure";
    const SUMMARY: &'static str = "Turn AI moderation assist on or off";
    const DESCRIPTION: &'static str = "Off by default. Uses the provider, key and budgets set with assistant.configure. A remote provider also needs allow_remote_evidence, which is withdrawn when the address or kind of the provider changes. Turning it on clears an automatic pause after a spent budget or a provider failure.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = MANAGE;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Configure {
    fn preview(
        &self,
        ctx: &Context,
        input: &ConfigureInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (network, _) = cases::staff(ctx)?;
        let current = tx.get(SETTINGS, &network)?;
        let provider = assistant::destination(tx, &network.to_string())?;
        let mut warnings = Vec::new();
        if input.allow_remote_evidence {
            warnings.push(match &provider {
                Some((ProviderKind::Remote, _, host)) => format!(
                    "Redacted report reasons and chat evidence will be sent to the remote provider at {host}"
                ),
                _ => "No remote provider is configured. This approval ends when the provider's address or kind changes, so approve again after setting one".into(),
            });
        }
        Ok(Preview {
            // An approval holds for the provider the person saw, so a switch
            // between plan and apply makes the plan stale.
            observed: json!({
                "revision": current.map(|row| row.version),
                "provider": provider.map(|(kind, origin, _)| json!([kind, origin])),
            }),
            impact: Impact {
                changes: json!({ "enabled": input.enabled, "allow_remote_evidence": input.allow_remote_evidence }),
                resources: vec![format!("moderation.assist:{network}")],
                warnings,
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ConfigureInput,
        tx: &mut WriteTx,
    ) -> Result<Configured, ApiError> {
        let (network, _) = cases::staff(ctx)?;
        let settings = AssistSettings {
            enabled: input.enabled,
            remote_evidence: input.allow_remote_evidence,
            paused: None,
        };
        tx.put(SETTINGS, &network, &settings, None)?;
        Ok(Configured {
            enabled: input.enabled,
            allow_remote_evidence: input.allow_remote_evidence,
        })
    }
}

/// Input naming one case.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaseInput {
    /// The case.
    pub id: CaseId,
}

/// What `moderation.assist.get` returns: the newest request, every
/// annotation and the recent attempts that produced none.
#[derive(Serialize, JsonSchema)]
pub struct CaseAssist {
    /// The newest triage request, absent when there was none.
    pub request: Option<RequestView>,
    /// Advisory assessments, oldest first.
    pub annotations: Vec<AnnotationView>,
    /// Attempts without a usable answer, oldest first, at most 16.
    pub failures: Vec<Failure>,
}

/// The newest triage request of a case and the state of its job.
#[derive(Serialize, JsonSchema)]
pub struct RequestView {
    /// The job.
    pub job_id: JobId,
    /// Its state. A committed job left an annotation or a failure.
    pub state: jobs::State,
    /// Why a failed job was refused: `forbidden` when a grant or an approval
    /// was withdrawn, `unauthorized` when the requester's account was disabled
    /// or removed or their token ended, `conflict` when triage was turned off
    /// or paused or the provider was replaced.
    pub refused: Option<ErrorCode>,
    /// Staff member who asked.
    pub requested_by: String,
    /// Time of the request.
    pub at: Timestamp,
}

/// One annotation as its reader may see it.
#[derive(Serialize, JsonSchema)]
pub struct AnnotationView {
    /// Position in the case's history, starting at zero.
    pub number: u32,
    /// Always true.
    pub advisory: bool,
    /// Whether the model read preserved chat.
    pub evidence: bool,
    /// True when `assessment` and `sources` are left out because reading them
    /// needs `moderation.evidence`.
    pub withheld: bool,
    /// The validated answer.
    pub assessment: Option<Assessment>,
    /// What the indexes in `assessment.sources` refer to, without text.
    pub sources: Option<Vec<SourceRef>>,
    /// Provider kind that answered.
    pub provider: ProviderKind,
    /// Model that answered, as the provider reported it.
    pub model: String,
    /// Case revision the assessment saw.
    pub case_revision: u64,
    /// Staff member who asked.
    pub requested_by: String,
    /// Time of the answer.
    pub at: Timestamp,
    /// Absent until a staff member reviews the suggestion.
    pub review: Option<Review>,
}

fn withheld(ctx: &Context, annotation: &Annotation) -> bool {
    annotation.evidence && !ctx.principal.allows(EVIDENCE)
}

fn view(ctx: &Context, annotation: Annotation) -> AnnotationView {
    let withheld = withheld(ctx, &annotation);
    AnnotationView {
        number: annotation.number,
        advisory: true,
        evidence: annotation.evidence,
        withheld,
        assessment: (!withheld).then_some(annotation.assessment),
        sources: (!withheld).then_some(annotation.sources),
        provider: annotation.provider,
        model: annotation.model,
        case_revision: annotation.case_revision,
        requested_by: annotation.requested_by,
        at: annotation.at,
        review: annotation.review,
    }
}

struct Get;

impl Operation for Get {
    type Input = CaseInput;
    type Output = CaseAssist;
    const NAME: &'static str = "moderation.assist.get";
    const SUMMARY: &'static str = "Read the advisory annotations of a case";
    const DESCRIPTION: &'static str = "Returns the newest triage request with its state, every advisory model assessment, oldest first, with its sources, requester, model, time and staff review, and recent attempts without a usable answer. Also needs moderation.read. The assessment and sources of an annotation made from preserved chat need moderation.evidence and are withheld without it.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = RUN;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    fn read_grants(output: &CaseAssist) -> &'static [&'static str] {
        if output.annotations.iter().any(|a| a.evidence && !a.withheld) {
            &[READ, EVIDENCE]
        } else {
            &[READ]
        }
    }

    async fn execute(&self, ctx: &Context, input: CaseInput) -> Result<CaseAssist, ApiError> {
        let network = reader(ctx)?;
        let key = (network, input.id);
        let (annotations, attempts, outcome) = store(ctx)?.read(|tx| {
            let annotations = tx.get(ANNOTATIONS, &key)?.map(|row| row.value);
            let attempts = tx.get(ATTEMPTS, &key)?.map(|row| row.value);
            let outcome = match attempts.as_ref().and_then(|a| a.request.as_ref()) {
                Some(request) => jobs::outcome(tx, request.job_id)?,
                None => None,
            };
            Ok((
                annotations.unwrap_or_default(),
                attempts.unwrap_or_default(),
                outcome,
            ))
        })?;
        let request = attempts.request.zip(outcome);
        Ok(CaseAssist {
            request: request.map(|(request, (state, refused))| RequestView {
                job_id: request.job_id,
                state,
                refused,
                requested_by: request.requested_by,
                at: request.at,
            }),
            annotations: annotations.into_iter().map(|a| view(ctx, a)).collect(),
            failures: attempts.failures,
        })
    }
}

/// Input of `moderation.assist.review`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewInput {
    /// The case.
    pub id: CaseId,
    /// Annotation number; the latest when omitted.
    #[serde(default)]
    pub number: Option<u32>,
    /// Whether you agree with the suggestion.
    pub accepted: bool,
}

fn pick(history: &mut [Annotation], number: Option<u32>) -> Result<&mut Annotation, ApiError> {
    let missing = || ApiError::new(ErrorCode::NotFound, "No such annotation for this case");
    match number {
        Some(n) => history
            .iter_mut()
            .find(|a| a.number == n)
            .ok_or_else(missing),
        None => history.last_mut().ok_or_else(missing),
    }
}

/// The recorded decision.
#[derive(Serialize, JsonSchema)]
pub struct Reviewed {
    /// Annotation number.
    pub number: u32,
    /// The decision.
    pub review: Review,
}

/// Nobody decides about a suggestion they may not read.
fn readable(ctx: &Context, annotation: &Annotation) -> Result<(), ApiError> {
    if withheld(ctx, annotation) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "This annotation was made from preserved chat. Reviewing it needs moderation.evidence",
        ));
    }
    Ok(())
}

struct ReviewOp;

impl Operation for ReviewOp {
    type Input = ReviewInput;
    type Output = Reviewed;
    const NAME: &'static str = "moderation.assist.review";
    const SUMMARY: &'static str = "Record whether you agree with an advisory suggestion";
    const DESCRIPTION: &'static str = "Records acceptance or dismissal of one advisory annotation of the case, the latest by default. Also needs moderation.read, and moderation.evidence for an annotation made from preserved chat. Changes neither the case nor any sanction.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = RUN;
    const IDEMPOTENT: bool = true;
}

impl Mutation for ReviewOp {
    const PRIVATE_EVENTS: bool = true;

    fn related_grants(_: &ReviewInput, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec![READ.into()])
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ReviewInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = reader(ctx)?;
        let row = tx
            .get(ANNOTATIONS, &(network, input.id))?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "No annotation for this case"))?;
        let mut history = row.value;
        readable(ctx, pick(&mut history, input.number)?)?;
        Ok(Preview {
            observed: json!(row.version),
            impact: Impact {
                changes: json!({ "accepted": input.accepted }),
                resources: vec![format!("moderation.assist.annotation:{}", input.id)],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ReviewInput,
        tx: &mut WriteTx,
    ) -> Result<Reviewed, ApiError> {
        let network = reader(ctx)?;
        let row = tx
            .get(ANNOTATIONS, &(network, input.id))?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "No annotation for this case"))?;
        let mut history = row.value;
        let annotation = pick(&mut history, input.number)?;
        readable(ctx, annotation)?;
        let review = Review {
            accepted: input.accepted,
            by: ctx.principal.id.clone(),
            at: Timestamp::now(),
        };
        annotation.review = Some(review.clone());
        let number = annotation.number;
        tx.put(
            ANNOTATIONS,
            &(network, input.id),
            &history,
            Some(row.version),
        )?;
        Ok(Reviewed { number, review })
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Status)?;
    registry.register_read(Get)?;
    offer(registry, triage::Triage::default())?;
    registry.register_mutation(Configure)?;
    registry.register_mutation(ReviewOp)
}

/// Triage spends budget and sends case material to a model. Keep it off MCP.
fn offer(registry: &mut Registry, triage: triage::Triage) -> Result<(), RegistrationError> {
    registry.maintenance.push(triage.maintenance());
    registry.register_job(triage)?;
    registry.hide_from_models(triage::Triage::NAME);
    Ok(())
}
