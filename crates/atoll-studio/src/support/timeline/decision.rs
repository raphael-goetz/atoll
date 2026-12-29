//! One answer of a staff member can need several writes: save or take the
//! report, decide, close the report. Only perform them after that answer, each
//! with its own plan. A retry goes on where the last attempt stopped and never
//! decides twice.

use atoll_client::Client;
use atoll_types::{
    ApiError, AppealId, CaseId, ErrorCode, Plan,
    moderation::SanctionId,
    players::PlayerRef,
    sanctions::{Receipt, SanctionPage},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{CLAIM, DECIDE, GET, RESOLVE, View, problem};
use crate::{instances::read, staff::sanctions};

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;

pub(crate) const OPEN: &str = "moderation.case.open";
pub(crate) const ISSUE: &str = "sanction.issue";
/// The two warnings that every decision without an end and every decided
/// appeal carry. Studio only offers either to people who fulfil them.
pub(crate) const PERMANENT_WARNING: &str = "Both parties need the permanent sanction grant.";
pub(crate) const APPEAL_WARNING: &str = "An independent staff reviewer must confirm this decision.";

/// Keep the report as it was when the person opened the question, even if a
/// live refresh changes the status, note history or assignee underneath it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Decision {
    pub(super) id: CaseId,
    pub(super) subject: PlayerRef,
    pub(super) revision: u64,
    pub(super) open: bool,
}

/// What belongs to the plan that the person confirms.
#[derive(Clone, PartialEq)]
pub(crate) enum Steps {
    /// Save a report with the same reason, decide, close it. The input of the
    /// decision lacks only the ID of that report.
    New { subject: PlayerRef, issue: Value },
    /// Take this report, perform the reviewed operation, close the report.
    Report(Decision),
    /// Take the report of this appeal, then decide the appeal.
    Appeal { decision: Decision, decide: Value },
}

/// The names in the messages about a decision that stopped half way.
#[derive(Clone, PartialEq)]
pub(crate) struct Said {
    pub player: String,
    /// "muted", "banned", "kicked" or "warned".
    pub done: &'static str,
}

/// How far a confirmed decision came.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Progress {
    started: bool,
    /// The report that was saved for this decision, and whether it is new.
    saved: Option<(CaseId, bool)>,
    issued: Option<SanctionId>,
}

impl Progress {
    pub(crate) fn started(self) -> bool {
        self.started
    }
}

/// Exactly what the person saw and confirmed.
pub(crate) struct Reviewed<'a> {
    pub operation: &'a str,
    pub input: &'a Value,
    pub plan: &'a Plan,
    pub said: &'a Said,
    /// Whether the server takes a length instead of fixed times.
    pub durations: bool,
}

fn changed() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Review the latest report before deciding it.",
    )
}

/// The answer got lost, so the write may have happened.
fn uncertain(error: &ApiError) -> bool {
    matches!(error.code, ErrorCode::Unavailable | ErrorCode::Internal)
}

// The only dependent inputs are the exact claim revision and the sanction ID
// returned by the reviewed issue. Do not consent to new effects, warnings,
// reassignment or any additional approval policy in a follow-up plan.
fn check_edit(plan: &Plan, input: &Value, resolve: bool) -> Result<(), ApiError> {
    let impact = &plan.impact;
    let id = input["id"].as_str().ok_or_else(changed)?;
    let approvals_ok = if resolve {
        impact.approvals == ["Human confirmation"]
    } else {
        impact.approvals.is_empty()
    };
    if !approvals_ok
        || impact.changes
            != json!({"case":id,"revision":input["expected_revision"],"change":input["change"]})
        || impact.resources != [format!("moderation.case:{id}")]
        || !impact.warnings.is_empty()
        || !impact.recovery.is_empty()
        || impact.affected_players.is_some()
        || impact.cost.is_some()
        || impact.migration.is_some()
    {
        return Err(changed());
    }
    Ok(())
}

/// During the transition a server can serialize either absent optional
/// clock fields or nulls. Never accept a different duration or an extra term.
pub(crate) fn same_terms(reviewed: &Value, requested: &Value) -> bool {
    fn normalized(mut terms: Value) -> Value {
        if let Some(fields) = terms.as_object_mut() {
            for field in ["starts_at", "expires_at", "duration_seconds", "address"] {
                if fields.get(field).is_some_and(Value::is_null) {
                    fields.remove(field);
                }
            }
        }
        terms
    }
    normalized(reviewed.clone()) == normalized(requested.clone())
}

// A decision planned after the question may say nothing that the question
// did not: one person, a personal confirmation, the known warnings.
fn check_decision(plan: &Plan, known: &[&str]) -> Result<(), ApiError> {
    let impact = &plan.impact;
    if impact.approvals != ["Human confirmation"]
        || impact.affected_players != Some(1)
        || impact.warnings.iter().any(|w| !known.contains(&w.as_str()))
        || impact.cost.is_some()
        || impact.migration.is_some()
        || crate::confirm::lifetime(plan).is_zero()
    {
        return Err(changed());
    }
    Ok(())
}

fn check_issue(plan: &Plan, input: &Value) -> Result<(), ApiError> {
    check_decision(plan, &[PERMANENT_WARNING])?;
    same_terms(&plan.impact.changes["proposal"], input)
        .then_some(())
        .ok_or_else(changed)
}

fn check_open(plan: &Plan, input: &Value) -> Result<(), ApiError> {
    let impact = &plan.impact;
    if impact.changes != json!({"subject":input["subject"],"evidence":0})
        || !impact.approvals.is_empty()
        || !impact.warnings.is_empty()
        || impact.affected_players.is_some()
        || impact.cost.is_some()
        || impact.migration.is_some()
    {
        return Err(changed());
    }
    Ok(())
}

#[derive(Deserialize)]
struct Filed {
    case_id: CaseId,
    created: bool,
}

#[derive(Deserialize)]
struct Ruled {
    verdict: Option<Ruling>,
}

#[derive(Deserialize)]
struct Ruling {
    response: String,
    #[serde(default)]
    allow_another: bool,
}

async fn view(client: &Client, id: CaseId) -> Result<View, ApiError> {
    read(client, GET, &json!({"id":id})).await
}

/// The decision that an earlier attempt with this exact input made. The
/// subject's revision tells it apart from every other decision.
async fn made(client: &Client, input: &Value) -> Result<Option<SanctionId>, ApiError> {
    let expected = input["expected_revision"].as_u64().ok_or_else(changed)?;
    let mut after = 0;
    loop {
        let page: SanctionPage = read(
            client,
            "sanction.list",
            &json!({"subject":input["subject"],"after":after}),
        )
        .await?;
        if let Some(found) = page
            .items
            .iter()
            .find(|item| Some(item.issuance.revision) == expected.checked_add(1))
        {
            return if json!(found.case_id) == input["case_id"]
                && json!(found.issuance.reason) == input["reason"]
                && json!(found.original.kind) == input["kind"]
            {
                Ok(Some(found.original.id))
            } else {
                Err(changed())
            };
        }
        match page.next_after {
            Some(next) if next > after => after = next,
            _ => return Ok(None),
        }
    }
}

async fn issue(
    client: &Client,
    input: &Value,
    reviewed: Option<&Plan>,
    durations: bool,
) -> Result<SanctionId, ApiError> {
    let (plan, input) = match reviewed {
        Some(plan) => (plan.clone(), input.clone()),
        None => {
            if let Some(id) = made(client, input).await? {
                return Ok(id);
            }
            sanctions::plan(client, ISSUE, input.clone(), durations).await?
        }
    };
    check_issue(&plan, &input)?;
    let receipt = client
        .clone()
        .confirm(&plan.digest)
        .apply::<Receipt>(ISSUE, &input, plan.plan_id, None)
        .await?;
    Ok(receipt.output.id)
}

/// The same plan again returns the receipt of a report that was saved
/// already. Only an expired plan needs a new one. The server then finds the
/// same statement and does not save it twice.
async fn save(
    client: &Client,
    reviewed: &Reviewed<'_>,
    again: bool,
) -> Result<(CaseId, bool), ApiError> {
    let (input, plan) = (reviewed.input, reviewed.plan);
    let first = client
        .apply::<Filed>(OPEN, input, plan.plan_id, None)
        .await
        .map(|filed| (filed.output.case_id, filed.output.created));
    match first {
        Err(error) if again && !uncertain(&error) => {
            let plan = client.plan(OPEN, input).await?;
            check_open(&plan, input)?;
            let filed = client
                .apply::<Filed>(OPEN, input, plan.plan_id, None)
                .await?
                .output;
            Ok((filed.case_id, filed.created))
        }
        result => result,
    }
}

impl Steps {
    pub(crate) fn subject(&self) -> PlayerRef {
        match self {
            Self::New { subject, .. } => *subject,
            Self::Report(decision) | Self::Appeal { decision, .. } => decision.subject,
        }
    }

    pub(crate) fn case(&self) -> Option<CaseId> {
        match self {
            Self::New { .. } => None,
            Self::Report(decision) | Self::Appeal { decision, .. } => Some(decision.id),
        }
    }

    fn check(&self, reviewed: &Reviewed<'_>) -> Result<(), ApiError> {
        let Reviewed {
            operation,
            input,
            plan,
            ..
        } = *reviewed;
        // The shared dialog checks elapsed time immediately before dispatch.
        // Reject an invalid server interval before any dependent write.
        if crate::confirm::lifetime(plan).is_zero() {
            return Err(changed());
        }
        let known = match self {
            Self::New { subject, issue } => {
                operation == OPEN
                    && input["subject"] == json!(subject)
                    && issue["subject"] == json!(subject)
                    && issue["reason"] == input["reason"]
                    && check_open(plan, input).is_ok()
            }
            Self::Report(decision) if operation == ISSUE => {
                input["subject"] == json!(decision.subject)
                    && input["case_id"] == json!(decision.id)
                    && check_issue(plan, input).is_ok()
            }
            Self::Report(decision) => {
                operation == RESOLVE
                    && input["id"] == json!(decision.id)
                    && input["expected_revision"] == json!(decision.revision)
                    && input["change"].get("resolve").is_some()
                    && check_edit(plan, input, true).is_ok()
            }
            Self::Appeal { decision, .. } => {
                operation == CLAIM
                    && *input == decision.claim()
                    && check_edit(plan, input, false).is_ok()
            }
        };
        known.then_some(()).ok_or_else(changed)
    }

    /// Called only by the explicit staff confirmation, whose text names every
    /// step. The error says what exists now and what does not.
    pub(crate) async fn run(
        &self,
        client: &Client,
        reviewed: Reviewed<'_>,
        progress: &mut Progress,
    ) -> Result<Value, String> {
        let again = std::mem::replace(&mut progress.started, true);
        if !again && let Err(error) = self.check(&reviewed) {
            progress.started = false;
            return Err(problem(&error));
        }
        let Said { player, done } = reviewed.said;
        match self {
            Self::New { issue: input, .. } => {
                let (id, new) = match progress.saved {
                    Some(saved) => saved,
                    None => save(client, &reviewed, again).await.map_err(|e| {
                        if uncertain(&e) {
                            return format!(
                                "Studio got no answer whether the report is saved. {player} is not {done} yet."
                            );
                        }
                        format!(
                            "The report wasn’t saved, so {player} is not {done} yet. {}",
                            problem(&e)
                        )
                    })?,
                };
                progress.saved = Some((id, new));
                let mut input = input.clone();
                input["case_id"] = json!(id);
                let half = |e: ApiError| {
                    if uncertain(&e) {
                        format!(
                            "The report is saved. Studio got no answer whether {player} is {done}. Trying again does nothing twice."
                        )
                    } else {
                        format!(
                            "The report is saved, but {player} is not {done} yet. {}",
                            problem(&e)
                        )
                    }
                };
                // Somebody else wrote a report in the meantime and this one
                // joined it. Leave that report to be read.
                if !new {
                    let id = self
                        .decide(client, &input, None, &reviewed, progress)
                        .await
                        .map_err(half)?;
                    return Ok(json!({"id":id}));
                }
                let case = view(client, id).await.map_err(half)?.case;
                if case.status == "resolved" {
                    return closed(&case, progress.issued).ok_or_else(|| half(changed()));
                }
                let decision = Decision {
                    id,
                    subject: case.subject,
                    revision: case.revision,
                    open: case.status == "open",
                };
                let revision = decision.take(client).await.map_err(half)?;
                let issued = self
                    .decide(client, &input, None, &reviewed, progress)
                    .await
                    .map_err(half)?;
                close_with(client, id, revision, issued, &input["reason"])
                    .await
                    .map_err(|e| still_open(player, done, &e))
            }
            Self::Report(decision) if reviewed.operation == ISSUE => {
                let half = |e: ApiError| {
                    if uncertain(&e) {
                        format!(
                            "Studio got no answer whether {player} is {done}. Trying again does nothing twice."
                        )
                    } else {
                        format!("{player} is not {done} yet. {}", problem(&e))
                    }
                };
                let decision = match decision.resume(client, again).await.map_err(half)? {
                    Resumed::Closed(case) => {
                        return closed(&case, progress.issued).ok_or_else(|| half(changed()));
                    }
                    Resumed::At(decision) => decision,
                };
                let revision = decision.take(client).await.map_err(half)?;
                let plan = (!again).then_some(reviewed.plan);
                let issued = self
                    .decide(client, reviewed.input, plan, &reviewed, progress)
                    .await
                    .map_err(half)?;
                close_with(
                    client,
                    decision.id,
                    revision,
                    issued,
                    &reviewed.input["reason"],
                )
                .await
                .map_err(|e| still_open(player, done, &e))
            }
            Self::Report(decision) => {
                let half = |e: ApiError| {
                    if uncertain(&e) {
                        "Studio got no answer whether the report is closed. Trying again does nothing twice.".to_owned()
                    } else {
                        format!("The report is still open. {}", problem(&e))
                    }
                };
                let decision = match decision.resume(client, again).await.map_err(half)? {
                    Resumed::Closed(case) => {
                        let same = case
                            .closed_with()
                            .is_some_and(|end| end == reviewed.input["change"]["resolve"]);
                        return same
                            .then(|| json!({"case":{"id":case.id}}))
                            .ok_or_else(|| "This report is closed already.".into());
                    }
                    Resumed::At(decision) => decision,
                };
                let mut input = reviewed.input.clone();
                input["expected_revision"] = json!(decision.take(client).await.map_err(half)?);
                close(client, &input).await.map_err(half)
            }
            Self::Appeal { decision, decide } => {
                let half = |e: ApiError| {
                    if uncertain(&e) {
                        "Studio got no answer whether the appeal is decided. Trying again does nothing twice.".to_owned()
                    } else {
                        format!("The appeal is not decided yet. {}", problem(&e))
                    }
                };
                let appeal: AppealId =
                    serde_json::from_value(decide["id"].clone()).map_err(|_| half(changed()))?;
                if again {
                    let ruled: Ruled = read(client, "moderation.appeal.get", &json!({"id":appeal}))
                        .await
                        .map_err(half)?;
                    if let Some(verdict) = ruled.verdict {
                        return (verdict.response.trim()
                            == decide["response"].as_str().unwrap_or_default().trim()
                            && verdict.allow_another == (decide["allow_another"] == true))
                            .then(|| json!({"appeal":appeal}))
                            .ok_or_else(|| "Somebody else decided this appeal.".into());
                    }
                }
                let decision = match decision.resume(client, again).await.map_err(half)? {
                    Resumed::Closed(_) => return Err(half(changed())),
                    Resumed::At(decision) => decision,
                };
                let mut input = decide.clone();
                input["expected_revision"] =
                    json!(decision.take_appeal(client, appeal).await.map_err(half)?);
                rule(client, input, reviewed.durations).await.map_err(half)
            }
        }
    }

    async fn decide(
        &self,
        client: &Client,
        input: &Value,
        plan: Option<&Plan>,
        reviewed: &Reviewed<'_>,
        progress: &mut Progress,
    ) -> Result<SanctionId, ApiError> {
        let id = match progress.issued {
            Some(id) => id,
            None => issue(client, input, plan, reviewed.durations).await?,
        };
        progress.issued = Some(id);
        Ok(id)
    }
}

fn still_open(player: &str, done: &str, error: &ApiError) -> String {
    if uncertain(error) {
        return format!("{player} is {done}. Studio got no answer whether the report is closed.");
    }
    format!(
        "{player} is {done}, but the report is still open. {}",
        problem(error)
    )
}

fn closed(case: &super::Case, issued: Option<SanctionId>) -> Option<Value> {
    let end = case.closed_with()?;
    (issued.is_some() && end["resolution"]["sanctioned"] == json!(issued))
        .then(|| json!({"case":{"id":case.id}}))
}

async fn rule(client: &Client, input: Value, durations: bool) -> Result<Value, ApiError> {
    let (plan, input) = sanctions::plan(client, DECIDE, input, durations).await?;
    check_decision(&plan, &[APPEAL_WARNING, PERMANENT_WARNING])?;
    let changes = &plan.impact.changes;
    let (planned, asked) = (&changes["outcome"], &input["outcome"]);
    let same = match (planned.get("reduce"), asked.get("reduce")) {
        (Some(planned), Some(asked)) => same_terms(planned, asked),
        _ => planned == asked,
    };
    if !same
        || changes["appeal"] != input["id"]
        || changes.get("allow_another") != input.get("allow_another")
    {
        return Err(changed());
    }
    Ok(client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(DECIDE, &input, plan.plan_id, None)
        .await?
        .output)
}

async fn close(client: &Client, input: &Value) -> Result<Value, ApiError> {
    let plan = client.plan(RESOLVE, input).await?;
    check_edit(&plan, input, true)?;
    Ok(client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(RESOLVE, input, plan.plan_id, None)
        .await?
        .output)
}

async fn close_with(
    client: &Client,
    id: CaseId,
    revision: u64,
    sanction: SanctionId,
    reason: &Value,
) -> Result<Value, ApiError> {
    let input = json!({"id":id,"expected_revision":revision,
        "change":{"resolve":{"resolution":{"sanctioned":sanction},"note":reason}}});
    close(client, &input).await
}

enum Resumed {
    At(Decision),
    Closed(Box<super::Case>),
}

impl Decision {
    pub(crate) fn new(id: CaseId, subject: PlayerRef, revision: u64, open: bool) -> Self {
        Self {
            id,
            subject,
            revision,
            open,
        }
    }

    pub(crate) fn case(self) -> CaseId {
        self.id
    }

    pub(super) fn claim(self) -> Value {
        json!({"id":self.id,"expected_revision":self.revision,"change":"claim"})
    }

    /// Close without any consequence for the player, or with what was decided.
    pub(super) fn close(self, resolution: &Value, note: &str) -> Value {
        json!({"id":self.id,"expected_revision":self.revision,
            "change":{"resolve":{"resolution":resolution,"note":note}}})
    }

    /// The report as an earlier attempt left it. Anything but our own claim
    /// since the question needs a new look.
    async fn resume(self, client: &Client, again: bool) -> Result<Resumed, ApiError> {
        if !again {
            return Ok(Resumed::At(self));
        }
        let case = view(client, self.id).await?.case;
        let taken = self.open && self.revision.checked_add(1) == Some(case.revision);
        match case.status.as_str() {
            "resolved" => Ok(Resumed::Closed(Box::new(case))),
            "claimed" if taken || case.revision == self.revision => Ok(Resumed::At(Self {
                revision: case.revision,
                open: false,
                ..self
            })),
            "open" if case.revision == self.revision => Ok(Resumed::At(self)),
            _ => Err(changed()),
        }
    }

    async fn taken(self, client: &Client) -> Result<super::Case, ApiError> {
        // Claim is idempotent for the current assignee. Requiring its receipt
        // before issue also keeps a second moderator from deciding a case
        // which they saw as claimed but do not own.
        let input = self.claim();
        let plan = client.plan(CLAIM, &input).await?;
        check_edit(&plan, &input, false)?;
        let case = client
            .apply::<View>(CLAIM, &input, plan.plan_id, None)
            .await?
            .output
            .case;
        if case.id != self.id
            || case.subject != self.subject
            || case.status != "claimed"
            || self.revision.checked_add(u64::from(self.open)) != Some(case.revision)
        {
            return Err(changed());
        }
        Ok(case)
    }

    async fn take(self, client: &Client) -> Result<u64, ApiError> {
        let case = self.taken(client).await?;
        case.pending()
            .is_none()
            .then_some(case.revision)
            .ok_or_else(changed)
    }

    async fn take_appeal(self, client: &Client, appeal: AppealId) -> Result<u64, ApiError> {
        let case = self.taken(client).await?;
        (case.pending() == Some(appeal))
            .then_some(case.revision)
            .ok_or_else(changed)
    }
}
