//! AI moderation assist: optional toxicity triage and case summaries.
//!
//! Off by default. When a manager turns it on, `moderation.assist.triage`
//! sends a case's redacted report reasons and, for staff with the evidence
//! duty, its preserved chat to the provider configured for the network in
//! [crate::assistant]: the same settings, sealed key and budgets as Tern.
//! Remote providers additionally need explicit approval to receive
//! moderation material (AI-038).
//!
//! Results are advisory. They are stored as annotations next to the case,
//! labeled advisory in every response, audited like every privileged read,
//! and nothing in this module creates, changes or lifts a sanction or
//! changes the case. When the budget is spent or the provider fails, triage
//! turns itself off quietly, records why, and moderation carries on.

use std::time::{Duration, Instant};

use atoll_ai::{
    MeterError, ProviderKind, ProviderSettings, TurnError,
    triage::{self, Assessment, Excerpt},
};
use atoll_moderation::cases::{self as case_store, EventKind, Reporter};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, CaseId, ErrorCode, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices, assistant, cases, hooks,
};

/// Grant to turn AI moderation assist on or off. The provider itself is
/// configured with `assistant.configure`.
pub const MANAGE: &str = "moderation.assist.manage";
/// Grant to run triage and read or review annotations.
pub const RUN: &str = "moderation.assist";
/// Most annotations kept per case. Older ones are never overwritten; a full
/// history refuses further triage of that case.
pub const MAX_HISTORY: usize = 64;
const EVIDENCE: &str = "moderation.evidence";
/// Time budget of one triage request.
pub const TRIAGE_BUDGET: Duration = Duration::from_secs(120);

/// Model annotations, a player-data table for the privacy registry.
pub const TABLES: &[&str] = &["moderation.assist.annotations"];

const SETTINGS: Table<NetworkId, AssistSettings> = Table::new("moderation.assist.settings", 1);
const ANNOTATIONS: Table<(NetworkId, CaseId), Vec<Annotation>> =
    Table::new("moderation.assist.annotations", 1);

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
    /// The provider failed or answered invalidly. Turn triage on again to retry.
    ProviderFailed,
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
}

/// One advisory model assessment of a case.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Annotation {
    /// Position in the case's history, starting at zero.
    pub number: u32,
    /// Always true.
    pub advisory: bool,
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

fn status_of(
    store: &Store,
    network: NetworkId,
) -> Result<(AssistSettings, AssistStatus), ApiError> {
    let settings = store
        .read(|tx| tx.get(SETTINGS, &network))?
        .map(|row| row.value)
        .unwrap_or_default();
    let (provider, ledger) = assistant::load(store, &network.to_string())?;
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
        provider: provider.map(|p| p.provider),
        remaining_tokens,
    };
    Ok((settings, status))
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

fn store(ctx: &Context) -> Result<Store, ApiError> {
    Ok(ctx.service::<WriteServices>()?.store.clone())
}

/// Privacy view of one case's annotations: the subject's own assessments
/// without staff identities.
fn own_cases(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: atoll_types::players::PlayerRef,
) -> Result<Vec<(CaseId, Vec<Annotation>)>, ApiError> {
    let mut keys = Vec::new();
    tx.visit(ANNOTATIONS, |(owner, case), row| {
        if owner == network {
            keys.push((case, row.value));
        }
        Ok(())
    })?;
    let mut found = Vec::new();
    for (case, history) in keys {
        if case_store::get(tx, network, case).is_ok_and(|c| c.subject == player) {
            found.push((case, history));
        }
    }
    Ok(found)
}

/// Append an annotation to a case's history and return its number. Earlier
/// entries are never replaced.
pub fn append(
    tx: &mut WriteTx,
    network: NetworkId,
    case: CaseId,
    mut annotation: Annotation,
) -> Result<u32, ApiError> {
    let key = (network, case);
    let mut history = tx
        .get(ANNOTATIONS, &key)?
        .map(|row| row.value)
        .unwrap_or_default();
    if history.len() >= MAX_HISTORY {
        return Err(ApiError::new(
            ErrorCode::RateLimited,
            "This case already holds the maximum number of annotations",
        ));
    }
    annotation.number = history.last().map_or(0, |a| a.number.saturating_add(1));
    let number = annotation.number;
    history.push(annotation);
    tx.put(ANNOTATIONS, &key, &history, None)?;
    Ok(number)
}

/// Whether any case of the player carries annotations.
pub fn discover(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: atoll_types::players::PlayerRef,
) -> Result<bool, ApiError> {
    Ok(!own_cases(tx, network, player)?.is_empty())
}

/// The player's annotations, without requester or reviewer identities.
pub fn export(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: atoll_types::players::PlayerRef,
) -> Result<Vec<serde_json::Value>, ApiError> {
    Ok(own_cases(tx, network, player)?
        .into_iter()
        .flat_map(|(_, history)| history)
        .map(|a| {
            json!({
                "advisory": true,
                "at": a.at,
                "model": a.model,
                "score": a.assessment.score,
                "labels": a.assessment.labels,
                "summary": a.assessment.summary,
                "uncertainty": a.assessment.uncertainty,
                "accepted": a.review.map(|r| r.accepted),
            })
        })
        .collect())
}

/// Delete every annotation of the player's cases. Returns the count.
pub fn erase(
    tx: &mut WriteTx,
    network: NetworkId,
    player: atoll_types::players::PlayerRef,
) -> Result<usize, ApiError> {
    let found = own_cases(tx, network, player)?;
    for (case, _) in &found {
        tx.delete(ANNOTATIONS, &(network, *case), None)?;
    }
    Ok(found.iter().map(|(_, h)| h.len()).sum())
}

/// A case key, the annotations to keep and how many were dropped.
type Pruned = ((NetworkId, CaseId), Vec<Annotation>, usize);

fn stale(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<Vec<Pruned>, ApiError> {
    let mut rows = Vec::new();
    tx.visit(ANNOTATIONS, |key, row| {
        rows.push((key, row.value));
        Ok(())
    })?;
    let mut out = Vec::new();
    for ((network, case), history) in rows {
        let orphan = case_store::get(tx, network, case).is_err();
        let keep: Vec<Annotation> = if orphan {
            Vec::new()
        } else {
            history.iter().filter(|a| a.at >= cutoff).cloned().collect()
        };
        let dropped = history.len() - keep.len();
        if dropped > 0 {
            out.push(((network, case), keep, dropped));
        }
    }
    Ok(out)
}

/// Annotations older than `cutoff` or of deleted cases.
pub fn expired(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize, ApiError> {
    Ok(stale(tx, cutoff)?.iter().map(|(_, _, n)| n).sum())
}

/// Delete annotations older than `cutoff` and those of deleted cases.
/// Numbers of the remaining entries stay unchanged.
pub fn retain(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize, ApiError> {
    let mut total = 0;
    for (key, keep, dropped) in stale(tx, cutoff)? {
        if keep.is_empty() {
            tx.delete(ANNOTATIONS, &key, None)?;
        } else {
            tx.put(ANNOTATIONS, &key, &keep, None)?;
        }
        total += dropped;
    }
    Ok(total)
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
    const DESCRIPTION: &'static str = "Returns the setting, whether triage would run now, the reason it is off (disabled, no provider, remote disclosure not approved, budget exhausted or provider failed) and the shared provider. Results are always advisory.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Status {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<AssistStatus, ApiError> {
        let (network, _) = cases::staff(ctx)?;
        Ok(status_of(&store(ctx)?, network)?.1)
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
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaseInput {
    /// The case.
    pub id: CaseId,
}

/// Result of a triage request.
#[derive(Serialize, JsonSchema)]
pub struct Triaged {
    /// Always true: nothing here takes effect.
    pub advisory: bool,
    /// State after the request.
    pub status: AssistStatus,
    /// The new annotation, absent when triage is off.
    pub annotation: Option<Annotation>,
}

/// Redacted excerpts and their references. Player identities become roles.
fn excerpts(case: &case_store::Case, evidence: bool) -> (Vec<Excerpt>, Vec<SourceRef>) {
    let mut reporters: Vec<Reporter> = Vec::new();
    let mut excerpts = Vec::new();
    let mut refs = Vec::new();
    for event in &case.timeline {
        if let EventKind::Reported {
            reporter, reason, ..
        } = &event.kind
        {
            let index = match reporters.iter().position(|r| r == reporter) {
                Some(index) => index,
                None => {
                    reporters.push(*reporter);
                    reporters.len() - 1
                }
            };
            excerpts.push(Excerpt {
                speaker: format!("reporter {}", index + 1),
                kind: "report".into(),
                text: hooks::scrub(reason),
            });
            refs.push(SourceRef {
                kind: "report".into(),
                reference: event.revision.to_string(),
            });
        }
    }
    if evidence {
        for snapshot in &case.evidence {
            let record = &snapshot.evidence.dispatch.record;
            let Some(shown) = snapshot.evidence.dispatch.displayed.first() else {
                continue;
            };
            let speaker = if record.sender == case.subject {
                "subject"
            } else {
                "other player"
            };
            excerpts.push(Excerpt {
                speaker: speaker.into(),
                kind: "chat".into(),
                text: hooks::scrub(&shown.display.text),
            });
            refs.push(SourceRef {
                kind: "chat".into(),
                reference: record.id.to_string(),
            });
        }
    }
    excerpts.truncate(triage::MAX_SOURCES);
    refs.truncate(triage::MAX_SOURCES);
    (excerpts, refs)
}

fn pause(store: &Store, network: NetworkId, reason: OffReason) -> Result<(), ApiError> {
    store.write(|tx| {
        let row = tx.get(SETTINGS, &network)?;
        let mut settings = row.map(|row| row.value).unwrap_or_default();
        settings.paused = Some(Paused {
            reason,
            at: Timestamp::now(),
        });
        tx.put(SETTINGS, &network, &settings, None)?;
        Ok(())
    })?;
    tracing::info!(reason = ?reason, "AI moderation assist paused");
    Ok(())
}

struct Triage;

impl Operation for Triage {
    type Input = CaseInput;
    type Output = Triaged;
    const NAME: &'static str = "moderation.assist.triage";
    const SUMMARY: &'static str = "Ask for an advisory toxicity score and case summary";
    const DESCRIPTION: &'static str = "Sends the case's redacted report reasons, and its preserved chat if you hold moderation.evidence, to the network's provider. Returns an advisory annotation that never sanctions, replies or changes the case. When triage is off, returns why instead of failing. Spends the shared assistant budget.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = RUN;
    const IDEMPOTENT: bool = false;
}

impl ReadOperation for Triage {
    async fn execute(&self, ctx: &Context, input: CaseInput) -> Result<Triaged, ApiError> {
        let (network, _) = cases::staff(ctx)?;
        let store = store(ctx)?;
        let off = |store: &Store| -> Result<Triaged, ApiError> {
            Ok(Triaged {
                advisory: true,
                status: status_of(store, network)?.1,
                annotation: None,
            })
        };
        let (_, status) = status_of(&store, network)?;
        if !status.active {
            return off(&store);
        }
        let full = store
            .read(|tx| tx.get(ANNOTATIONS, &(network, input.id)))?
            .is_some_and(|row| row.value.len() >= MAX_HISTORY);
        if full {
            return Err(ApiError::new(
                ErrorCode::RateLimited,
                "This case already holds the maximum number of annotations",
            ));
        }
        let case = store.read(|tx| Ok(case_store::get(tx, network, input.id)?))?;
        let (excerpts, refs) = excerpts(&case, ctx.principal.allows(EVIDENCE));
        if excerpts.is_empty() {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "The case has nothing to assess",
            ));
        }
        let (settings, _) = assistant::load(&store, &network.to_string())?;
        let Some(settings) = settings else {
            return off(&store);
        };
        let remaining = ctx
            .deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_default()
            .saturating_sub(Duration::from_secs(1));
        let deadline = Instant::now() + remaining;
        let Some((provider, meter)) = assistant::connect(
            &store,
            &network.to_string(),
            &settings,
            remaining.min(assistant::PROVIDER_TIMEOUT),
        )
        .await?
        else {
            pause(&store, network, OffReason::ProviderFailed)?;
            return off(&store);
        };
        let count = excerpts.len();
        let outcome = atoll_ai::run(
            &provider,
            &meter,
            &settings.limits,
            triage::request(&excerpts),
            deadline,
            |answer| triage::parse(answer, count),
        )
        .await;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(TurnError::Meter(MeterError::Limit(_), _)) => {
                pause(&store, network, OffReason::BudgetExhausted)?;
                return off(&store);
            }
            Err(_) => {
                pause(&store, network, OffReason::ProviderFailed)?;
                return off(&store);
            }
        };
        let mut assessment = outcome.value;
        assessment.summary = hooks::scrub(&assessment.summary);
        let mut annotation = Annotation {
            number: 0,
            advisory: true,
            assessment,
            sources: refs,
            provider: settings.provider.kind,
            model: outcome
                .steps
                .last()
                .map(|s| s.model.clone())
                .unwrap_or_default(),
            case_revision: case.revision,
            requested_by: ctx.principal.id.clone(),
            at: Timestamp::now(),
            review: None,
        };
        annotation.number =
            store.write(|tx| Ok(append(tx, network, case.id, annotation.clone())?))?;
        Ok(Triaged {
            advisory: true,
            status: status_of(&store, network)?.1,
            annotation: Some(annotation),
        })
    }
}

struct Get;

impl Operation for Get {
    type Input = CaseInput;
    type Output = Vec<Annotation>;
    const NAME: &'static str = "moderation.assist.get";
    const SUMMARY: &'static str = "Read the advisory annotations of a case";
    const DESCRIPTION: &'static str = "Returns every advisory model assessment of the case, oldest first, with its sources, requester, provider kind, model, time and staff review.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = RUN;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, input: CaseInput) -> Result<Vec<Annotation>, ApiError> {
        let (network, _) = cases::staff(ctx)?;
        Ok(store(ctx)?
            .read(|tx| tx.get(ANNOTATIONS, &(network, input.id)))?
            .map(|row| row.value)
            .unwrap_or_default())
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

struct ReviewOp;

impl Operation for ReviewOp {
    type Input = ReviewInput;
    type Output = Annotation;
    const NAME: &'static str = "moderation.assist.review";
    const SUMMARY: &'static str = "Record whether you agree with an advisory suggestion";
    const DESCRIPTION: &'static str = "Records acceptance or dismissal of one advisory annotation of the case, the latest by default. Changes neither the case nor any sanction.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = RUN;
    const IDEMPOTENT: bool = true;
}

impl Mutation for ReviewOp {
    const PRIVATE_EVENTS: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &ReviewInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (network, _) = cases::staff(ctx)?;
        let row = tx
            .get(ANNOTATIONS, &(network, input.id))?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "No annotation for this case"))?;
        let mut history = row.value;
        pick(&mut history, input.number)?;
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
    ) -> Result<Annotation, ApiError> {
        let (network, _) = cases::staff(ctx)?;
        let row = tx
            .get(ANNOTATIONS, &(network, input.id))?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "No annotation for this case"))?;
        let mut history = row.value;
        let annotation = pick(&mut history, input.number)?;
        annotation.review = Some(Review {
            accepted: input.accepted,
            by: ctx.principal.id.clone(),
            at: Timestamp::now(),
        });
        let annotation = annotation.clone();
        tx.put(
            ANNOTATIONS,
            &(network, input.id),
            &history,
            Some(row.version),
        )?;
        Ok(annotation)
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Status)?;
    registry.register_read(Get)?;
    // Triage spends budget and sends case material to a model. Keep it off MCP.
    registry.register_read_hidden(Triage, Some(TRIAGE_BUDGET))?;
    registry.register_mutation(Configure)?;
    registry.register_mutation(ReviewOp)
}
