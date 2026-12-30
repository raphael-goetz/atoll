//! Appeals against sanctions. Players file through a linked session, in game,
//! or with a [ban code](web). Each appeal joins the case that
//! owns the sanction: filing reopens the case and staff claim it with the
//! ordinary case claim. An independent reviewer decides it. A reduction or
//! a lift is an ordinary sanction decision through [decisions::commit], so
//! edge replicas apply it from the network journal without a reconnect.
//!
//! One pending appeal per sanction. Linked sessions and game commands use
//! [MAX_APPEALS] and [COOLDOWN]. A code permits one filing and, only with
//! the reviewer's permission, one follow-up.
//! Both parties of the issuance (requester and confirming staff member) are
//! excluded from claiming and deciding, whatever their role. A sanction
//! proposed by an agent or an automation always has a confirming staff
//! member and the delegating account, so the same rule covers it.

use std::time::Duration;

use atoll_store::{ReadTransaction, Table, WriteTransaction};
use atoll_types::{
    AccountId, ApiError, AppealId, CaseId, ErrorCode, NetworkId, Timestamp,
    moderation::{Explanation, Restriction, SanctionId, SanctionKind},
    players::PlayerRef,
    sanctions::{Explain, Receipt, Reduce, Revoke, Sanction},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    cases::{self, CASES, Case, EventKind, Priority, Status},
    decisions::{self, Actor, Change, Confirmation, Managers},
    feed,
};

pub mod privacy;
pub mod web;

pub(crate) const APPEALS: Table<(NetworkId, AppealId), Appeal> =
    Table::new("moderation.appeals", 1);
// Appeals per sanction in filing order.
const BY_SANCTION: Table<(NetworkId, SanctionId), Vec<AppealId>> =
    Table::new("moderation.appeals.sanction", 1);
// How a sanction was appealed whose appeal is deleted. Without this it would
// look as if nobody had appealed it yet. The row goes with the sanction.
pub(crate) const APPEALED: Table<(NetworkId, SanctionId), Via> =
    Table::new("moderation.appeals.past", 1);

/// Maximum statement length in characters.
pub const MAX_STATEMENT: usize = 1024;
/// Maximum player-facing response length in characters.
pub const MAX_RESPONSE: usize = 1024;
/// Appeals one sanction can receive over its lifetime.
pub const MAX_APPEALS: usize = 3;
/// Waiting time after a decision before the same sanction can be appealed again.
pub const COOLDOWN: Duration = Duration::from_secs(14 * 24 * 3600);

/// Where the player filed the appeal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// A linked web session, which works while banned.
    Web,
    /// The in-game `/appeal` command, which works while muted or confined.
    Game,
    /// Someone with the ban code. No proof of the sender's identity.
    Code,
}

/// What the reviewer decided for the sanction.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AppealOutcome")]
pub enum Outcome {
    /// The sanction stays unchanged.
    Uphold,
    /// The restriction ends earlier, at this exclusive instant.
    Reduce {
        /// New end, earlier than the current end.
        expires_at: Timestamp,
    },
    /// The sanction is withdrawn.
    Lift,
}

/// A recorded decision.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Verdict {
    /// Outcome applied to the sanction.
    pub outcome: Outcome,
    /// Staff member, or the account that delegated the proposal.
    pub requested_by: AccountId,
    /// Staff member who confirmed the decision.
    pub confirmed_by: AccountId,
    /// Transaction time.
    pub decided_at: Timestamp,
    /// Reasoned outcome shown to the player. Render as plain text.
    pub response: String,
    /// Subject revision of the sanction change, absent for an uphold.
    pub sanction_revision: Option<u64>,
    /// The reviewer invited a second filing with the same code.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_another: bool,
}

/// One appeal. Statements and responses are personal data owned by
/// [privacy].
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Appeal {
    /// Stable reference returned to the player.
    pub id: AppealId,
    /// Appealed sanction.
    pub sanction: SanctionId,
    /// Case holding the appeal timeline.
    pub case_id: CaseId,
    /// Sanctioned player.
    pub subject: PlayerRef,
    /// Literal statement. Render as plain text.
    pub statement: String,
    /// Filing channel.
    pub via: Via,
    /// Filed with the reviewer's one additional permission.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub second_web_appeal: bool,
    /// Filing time.
    pub filed_at: Timestamp,
    /// Staff accounts that may never claim or decide this appeal.
    pub excluded: Vec<AccountId>,
    /// When erasure settled an undecided appeal. Only held records survive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_by_erasure: Option<Timestamp>,
    /// Absent while pending or settled by erasure.
    pub verdict: Option<Verdict>,
}

impl Appeal {
    /// Whether a staff decision is still possible.
    pub fn pending(&self) -> bool {
        self.verdict.is_none() && self.settled_by_erasure.is_none()
    }
}

/// Appeal state as the player sees it, without staff identities.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PlayerAppeal {
    /// Appeal reference.
    pub id: AppealId,
    /// Appealed sanction.
    pub sanction: SanctionId,
    /// The player's own statement.
    pub statement: String,
    /// Filing time.
    pub filed_at: Timestamp,
    /// When erasure settled an undecided appeal. Only held records survive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_by_erasure: Option<Timestamp>,
    /// Absent while pending or settled by erasure.
    pub outcome: Option<Outcome>,
    /// Reasoned outcome, absent while pending.
    pub response: Option<String>,
    /// Decision time, absent while pending.
    pub decided_at: Option<Timestamp>,
}

impl From<&Appeal> for PlayerAppeal {
    fn from(appeal: &Appeal) -> Self {
        Self {
            id: appeal.id,
            sanction: appeal.sanction,
            statement: appeal.statement.clone(),
            filed_at: appeal.filed_at,
            settled_by_erasure: appeal.settled_by_erasure,
            outcome: appeal.verdict.as_ref().map(|v| v.outcome),
            response: appeal.verdict.as_ref().map(|v| v.response.clone()),
            decided_at: appeal.verdict.as_ref().map(|v| v.decided_at),
        }
    }
}

/// One of the player's own sanctions with its appeals.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Standing {
    /// Sanction reference to appeal.
    pub sanction: SanctionId,
    /// Restriction type.
    pub kind: SanctionKind,
    /// Start of the restriction.
    pub starts_at: Timestamp,
    /// Current end, absent when open-ended.
    pub expires_at: Option<Timestamp>,
    /// False once lifted or expired.
    pub active: bool,
    /// Player-facing explanation recorded with the sanction.
    pub explanation: Explanation,
    /// Whether a new appeal is accepted now.
    pub appealable: bool,
    /// Appeals in filing order.
    pub appeals: Vec<PlayerAppeal>,
}

/// Refusal for an issuer of the appealed sanction.
pub fn not_independent() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "The issuer of a sanction cannot handle its appeal",
    )
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Unknown appeal or sanction")
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

/// Redacted appeal reference for audit records.
pub fn audit_reference(id: AppealId) -> String {
    blake3::hash(&id.into_ulid().to_bytes())
        .to_hex()
        .to_string()
}

/// Read one appeal.
pub fn get(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: AppealId,
) -> Result<Appeal, ApiError> {
    Ok(tx.get(APPEALS, &(network, id))?.ok_or_else(missing)?.value)
}

pub(crate) fn for_sanction(
    tx: &impl ReadTransaction,
    network: NetworkId,
    sanction: SanctionId,
) -> Result<Vec<Appeal>, ApiError> {
    let ids = tx
        .get(BY_SANCTION, &(network, sanction))?
        .map(|row| row.value)
        .unwrap_or_default();
    let mut appeals = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(row) = tx.get(APPEALS, &(network, id))? {
            appeals.push(row.value);
        }
    }
    Ok(appeals)
}

/// Whether an appeal against this sanction still waits for a decision.
pub(crate) fn undecided(
    tx: &impl ReadTransaction,
    network: NetworkId,
    sanction: SanctionId,
) -> Result<bool, ApiError> {
    Ok(for_sanction(tx, network, sanction)?
        .iter()
        .any(Appeal::pending))
}

/// The most recently filed appeal still pending on this case, if any.
pub fn pending(
    tx: &impl ReadTransaction,
    network: NetworkId,
    case: &Case,
) -> Result<Option<Appeal>, ApiError> {
    Ok(pending_all(tx, network, case)?.pop())
}

pub(crate) fn pending_all(
    tx: &impl ReadTransaction,
    network: NetworkId,
    case: &Case,
) -> Result<Vec<Appeal>, ApiError> {
    let mut closed = std::collections::BTreeSet::new();
    let mut open = Vec::new();
    for event in case.timeline.iter().rev() {
        match event.kind {
            EventKind::AppealFiled { appeal, .. } if !closed.contains(&appeal) => {
                open.push(get(tx, network, appeal)?);
            }
            EventKind::AppealDecided { appeal, .. }
            | EventKind::AppealSettledByErasure { appeal } => {
                closed.insert(appeal);
            }
            _ => {}
        }
    }
    open.reverse();
    Ok(open)
}

fn current(sanction: &Sanction) -> Option<Restriction> {
    let mut terms = sanction.original.clone();
    if let Some(last) = sanction.adjustments.last() {
        terms.expires_at = Some(last.expires_at?);
    }
    Some(terms)
}

fn issuers(sanction: &Sanction) -> Vec<AccountId> {
    let mut excluded = vec![
        sanction.issuance.requested_by,
        sanction.issuance.confirmed_by,
    ];
    excluded.sort();
    excluded.dedup();
    excluded
}

// Refusal reason for a new appeal, or none when one is accepted now.
fn refusal(
    sanction: &Sanction,
    appeals: &[Appeal],
    filed_by_code: bool,
    now: Timestamp,
) -> Option<(ErrorCode, &'static str)> {
    if current(sanction).is_none() {
        return Some((ErrorCode::InvalidInput, "This sanction was already lifted"));
    }
    if appeals.iter().any(Appeal::pending) {
        return Some((
            ErrorCode::Conflict,
            "An appeal for this sanction is pending",
        ));
    }
    if filed_by_code {
        return Some((
            ErrorCode::RateLimited,
            "Check the ban code to see whether the team invited another appeal",
        ));
    }
    if appeals.len() >= MAX_APPEALS {
        return Some((
            ErrorCode::RateLimited,
            "This sanction cannot be appealed again",
        ));
    }
    let cooling = appeals.iter().filter_map(|a| a.verdict.as_ref()).any(|v| {
        now.duration_since(v.decided_at)
            .is_none_or(|age| age < COOLDOWN)
    });
    cooling.then_some((
        ErrorCode::RateLimited,
        "Wait before appealing this sanction again",
    ))
}

/// Check that `subject` may appeal `sanction` now with this statement.
/// Returns the normalized statement and the sanction.
pub fn eligible(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
    sanction: SanctionId,
    statement: &str,
    now: Timestamp,
) -> Result<(String, Sanction), ApiError> {
    let statement =
        cases::text(statement, MAX_STATEMENT).map_err(|_| invalid("Supply a plain-text appeal"))?;
    let record = match decisions::explain(tx, network, Explain { id: sanction }) {
        Ok(details) if details.sanction.original.subject == subject => details.sanction,
        Ok(_) => return Err(missing()),
        Err(error) if error.code == ErrorCode::NotFound => return Err(missing()),
        Err(error) => return Err(error),
    };
    let appeals = for_sanction(tx, network, sanction)?;
    let filed_by_code = web::filed(tx, network, &record, &appeals)?;
    if let Some((code, message)) = refusal(&record, &appeals, filed_by_code, now) {
        return Err(ApiError::new(code, message));
    }
    Ok((statement, record))
}

/// File an appeal for the authenticated `subject`. A sanction of another
/// player is reported as unknown, so references cannot be probed.
pub fn file(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    subject: PlayerRef,
    sanction: SanctionId,
    statement: &str,
    via: Via,
    now: Timestamp,
) -> Result<PlayerAppeal, ApiError> {
    if via == Via::Code {
        return Err(invalid("Use the code from the ban message"));
    }
    let (statement, record) = eligible(tx, network, subject, sanction, statement, now)?;
    record_filing(tx, network, &record, statement, via, false, now)
}

fn record_filing(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    record: &Sanction,
    statement: String,
    via: Via,
    second_web_appeal: bool,
    now: Timestamp,
) -> Result<PlayerAppeal, ApiError> {
    let subject = record.original.subject;
    let sanction = record.original.id;
    let excluded = issuers(record);
    let key = (network, record.case_id);
    let row = tx.get(CASES, &key)?;
    let version = row.as_ref().map_or(Some(0), |row| Some(row.version));
    let mut case = match row {
        Some(row) if row.value.subject == subject => row.value,
        Some(_) => return Err(ApiError::new(ErrorCode::Internal, "Case index damaged")),
        // A sanction issued without a report still gets a case for its appeal.
        None => Case {
            id: record.case_id,
            subject,
            revision: 0,
            status: Status::Open,
            priority: Priority::Normal,
            assignee: None,
            created_at: now,
            evidence: vec![],
            timeline: vec![],
        },
    };
    // Reopen a closed case, and release a claim an issuer still holds.
    if case.status == Status::Resolved || case.assignee.is_some_and(|a| excluded.contains(&a)) {
        case.status = Status::Open;
        case.assignee = None;
    }
    let appeal = Appeal {
        id: AppealId::generate(),
        sanction,
        case_id: case.id,
        subject,
        statement,
        via,
        second_web_appeal,
        filed_at: now,
        excluded,
        settled_by_erasure: None,
        verdict: None,
    };
    cases::push(
        &mut case,
        now,
        EventKind::AppealFiled {
            appeal: appeal.id,
            sanction,
            via: Some(via),
        },
    )?;
    cases::save(tx, network, &case, version, now)?;
    tx.put(APPEALS, &(network, appeal.id), &appeal, Some(0))?;
    let index = tx.get(BY_SANCTION, &(network, sanction))?;
    let index_version = index.as_ref().map_or(Some(0), |row| Some(row.version));
    let mut ids = index.map(|row| row.value).unwrap_or_default();
    ids.push(appeal.id);
    tx.put(BY_SANCTION, &(network, sanction), &ids, index_version)?;
    crate::notify::appeal(tx, network, appeal.id, appeal.case_id, None, now)?;
    Ok(PlayerAppeal::from(&appeal))
}

/// The player's own sanctions, newest first, with their appeals.
pub fn standing(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
    now: Timestamp,
) -> Result<Vec<Standing>, ApiError> {
    let mut found = vec![];
    let mut after = 0;
    loop {
        let page = decisions::list(tx, network, atoll_types::sanctions::List { subject, after })?;
        for sanction in page.items {
            // Address matches of other players never appear in this list.
            if sanction.original.subject != subject {
                continue;
            }
            let appeals = for_sanction(tx, network, sanction.original.id)?;
            let filed_by_code = web::filed(tx, network, &sanction, &appeals)?;
            let terms = current(&sanction);
            found.push(Standing {
                sanction: sanction.original.id,
                kind: sanction.original.kind.clone(),
                starts_at: sanction.original.starts_at,
                expires_at: terms.as_ref().and_then(|t| t.expires_at),
                active: terms.as_ref().is_some_and(|t| {
                    t.starts_at <= now && t.expires_at.is_none_or(|end| end > now)
                }),
                explanation: sanction.original.explanation.clone(),
                appealable: refusal(&sanction, &appeals, filed_by_code, now).is_none(),
                appeals: appeals.iter().map(PlayerAppeal::from).collect(),
            });
        }
        match page.next_after {
            Some(next) => after = next,
            None => break,
        }
    }
    found.reverse();
    Ok(found)
}

/// Visit every appeal of a network, in storage order.
pub fn visit(
    tx: &impl ReadTransaction,
    network: NetworkId,
    mut f: impl FnMut(&Appeal),
) -> Result<(), ApiError> {
    tx.visit_group(APPEALS, &network, |_, row| {
        f(&row.value);
        Ok(())
    })?;
    Ok(())
}

/// Newest appeals first, optionally only pending ones. `limit` is 1 to 100.
pub fn list(
    tx: &impl ReadTransaction,
    network: NetworkId,
    pending_only: bool,
    limit: u16,
) -> Result<Vec<Appeal>, ApiError> {
    if !(1..=100).contains(&limit) {
        return Err(invalid("Supply a limit from 1 to 100"));
    }
    let mut found = vec![];
    tx.visit(APPEALS, |(owner, _), row| {
        if owner == network && (!pending_only || row.value.pending()) {
            found.push(row.value);
        }
        Ok(())
    })?;
    found.sort_by(|a, b| b.filed_at.cmp(&a.filed_at).then(b.id.cmp(&a.id)));
    found.truncate(usize::from(limit));
    Ok(found)
}

/// A reviewer's decision on one appeal.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Decide {
    /// Appeal to decide.
    pub id: AppealId,
    /// Case revision you last observed. A stale value returns a conflict.
    pub expected_revision: u64,
    /// Outcome for the sanction.
    pub outcome: Outcome,
    /// Staff rationale recorded with any sanction change.
    pub reason: String,
    /// Reasoned outcome shown to the player.
    pub response: String,
}

/// Facts a plan pins before confirmation.
pub struct Review {
    /// The pending appeal.
    pub appeal: Appeal,
    /// Current case revision.
    pub case_revision: u64,
    /// Current subject revision of the sanctioned player.
    pub subject_revision: u64,
    /// Whether the sanction change needs the permanent-action grant.
    pub permanent: bool,
    /// Whether the restriction has already run out.
    pub ended: bool,
}

impl Review {
    /// Validate the invitation during planning and again before committing.
    /// The code of a ban that has ended accepts no second appeal.
    pub fn check_retry(&self, outcome: Outcome) -> Result<(), ApiError> {
        if self.appeal.via != Via::Code
            || self.appeal.second_web_appeal
            || self.ended
            || outcome == Outcome::Lift
        {
            return Err(invalid(
                "Only the first web appeal can get another try, and only if the ban continues",
            ));
        }
        Ok(())
    }
}

/// Owned sanction change derived from an outcome, absent for an uphold.
pub enum Amendment {
    /// Shorten the restriction.
    Reduce(Reduce),
    /// Withdraw the sanction.
    Revoke(Revoke),
}

impl Amendment {
    /// Borrow as a decision change.
    pub fn change(&self) -> Change<'_> {
        match self {
            Self::Reduce(r) => Change::Reduce(r),
            Self::Revoke(r) => Change::Revoke(r),
        }
    }
}

fn amendment(appeal: &Appeal, input: &Decide, revision: u64) -> Amendment {
    match input.outcome {
        Outcome::Reduce { expires_at } => Amendment::Reduce(Reduce {
            subject: appeal.subject,
            id: appeal.sanction,
            expected_revision: revision,
            expires_at,
            reason: input.reason.clone(),
        }),
        // An uphold uses the revocation check only to prove authority.
        Outcome::Lift | Outcome::Uphold => Amendment::Revoke(Revoke {
            subject: appeal.subject,
            id: appeal.sanction,
            expected_revision: revision,
            reason: input.reason.clone(),
        }),
    }
}

/// Check a planned decision for `requester` against current state. The
/// requester must hold the claim on the appeal's case and must have
/// authority to change the sanction, even to uphold it.
pub fn inspect(
    tx: &impl ReadTransaction,
    network: NetworkId,
    requester: AccountId,
    input: &Decide,
    now: Timestamp,
) -> Result<Review, ApiError> {
    inspect_by(tx, network, Actor::staff(requester), input, now)
}

/// [inspect] for an actor whose live directory management grant is known.
pub fn inspect_by(
    tx: &impl ReadTransaction,
    network: NetworkId,
    actor: Actor,
    input: &Decide,
    now: Timestamp,
) -> Result<Review, ApiError> {
    let requester = actor.account;
    let appeal = get(tx, network, input.id)?;
    if !appeal.pending() {
        return Err(ApiError::new(ErrorCode::Conflict, "The appeal was decided"));
    }
    if appeal.excluded.contains(&requester) {
        return Err(not_independent());
    }
    cases::text(&input.response, MAX_RESPONSE)
        .map_err(|_| invalid("Supply a plain-text response for the player"))?;
    let case = cases::get(tx, network, appeal.case_id)?;
    if case.revision != input.expected_revision {
        return Err(cases::conflict());
    }
    if case.status != Status::Claimed || case.assignee != Some(requester) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Claim the appeal's case before deciding it",
        ));
    }
    let subject_revision = feed::revision(tx, network, appeal.subject)?;
    let change = amendment(&appeal, input, subject_revision);
    let assessment = decisions::assess(tx, network, actor, change.change(), now)?;
    let end = assessment.before.and_then(|terms| terms.expires_at);
    Ok(Review {
        permanent: assessment.permanent && input.outcome != Outcome::Uphold,
        ended: end.is_some_and(|end| end <= now),
        appeal,
        case_revision: case.revision,
        subject_revision,
    })
}

/// Result of a committed decision.
pub struct Decided {
    /// The decided appeal.
    pub appeal: Appeal,
    /// Updated case.
    pub case: Case,
    /// Sanction change, absent for an uphold.
    pub amendment: Option<(Amendment, Receipt)>,
}

/// Commit a confirmed decision. Neither party may be an issuer. A reduction
/// or lift commits the sanction change and its journal entry here. The same
/// transaction closes the case if no appeals remain. The caller stages the audit.
pub fn decide(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    confirmation: Confirmation,
    input: &Decide,
    now: Timestamp,
) -> Result<Decided, ApiError> {
    decide_by(tx, network, confirmation, Managers::default(), input, now)
}

/// [decide] with known directory management grants of both parties.
pub fn decide_by(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    confirmation: Confirmation,
    managers: Managers,
    input: &Decide,
    now: Timestamp,
) -> Result<Decided, ApiError> {
    decide_by_with_retry(tx, network, confirmation, managers, input, now, false)
}

/// Decide an appeal and optionally invite the code holder to file once more.
pub fn decide_by_with_retry(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    confirmation: Confirmation,
    managers: Managers,
    input: &Decide,
    now: Timestamp,
    allow_another: bool,
) -> Result<Decided, ApiError> {
    let requester = Actor {
        account: confirmation.requester,
        manages: managers.requester,
    };
    let review = inspect_by(tx, network, requester, input, now)?;
    if review.appeal.excluded.contains(&confirmation.reviewer) {
        return Err(not_independent());
    }
    if allow_another {
        review.check_retry(input.outcome)?;
    }
    let mut appeal = review.appeal;
    let change = amendment(&appeal, input, review.subject_revision);
    let (amendment, revision) = if input.outcome == Outcome::Uphold {
        // The reviewer needs the same authority over the sanction.
        let reviewer = Actor {
            account: confirmation.reviewer,
            manages: managers.reviewer,
        };
        decisions::assess(tx, network, reviewer, change.change(), now)?;
        (None, None)
    } else {
        let parties = Confirmation {
            requester: confirmation.requester,
            reviewer: confirmation.reviewer,
            permanent: confirmation.permanent,
        };
        // An owner may take back a decision of their own, but never judge an
        // appeal against it.
        let managers = Managers {
            owner: false,
            ..managers
        };
        let receipt =
            decisions::commit_inner(tx, network, parties, managers, change.change(), now, true)?;
        let revision = receipt.revision;
        (Some((change, receipt)), Some(revision))
    };
    let response = cases::text(&input.response, MAX_RESPONSE)?;
    appeal.verdict = Some(Verdict {
        outcome: input.outcome,
        requested_by: confirmation.requester,
        confirmed_by: confirmation.reviewer,
        decided_at: now,
        response,
        sanction_revision: revision,
        allow_another,
    });
    tx.put(APPEALS, &(network, appeal.id), &appeal, None)?;
    let key = (network, appeal.case_id);
    let row = tx.get(CASES, &key)?.ok_or_else(cases::missing)?;
    let mut case = row.value;
    cases::push(
        &mut case,
        now,
        EventKind::AppealDecided {
            appeal: appeal.id,
            by: confirmation.reviewer,
            outcome: input.outcome,
        },
    )?;
    if pending_all(tx, network, &case)?.is_empty() {
        case.status = Status::Resolved;
        cases::close(tx, network, &case)?;
    }
    cases::save(tx, network, &case, Some(row.version), now)?;
    atoll_store::insights::record(
        tx,
        network,
        appeal.id,
        now,
        match input.outcome {
            Outcome::Uphold => atoll_store::insights::Fact::Upheld,
            Outcome::Reduce { .. } => atoll_store::insights::Fact::Reduced,
            Outcome::Lift => atoll_store::insights::Fact::Lifted,
        },
    )?;
    crate::notify::appeal(
        tx,
        network,
        appeal.id,
        appeal.case_id,
        Some(&input.outcome),
        now,
    )?;
    Ok(Decided {
        appeal,
        case,
        amendment,
    })
}
