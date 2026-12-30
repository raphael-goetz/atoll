//! Reports and cases. Each change runs in one write transaction that checks the
//! case revision, appends one timeline event and stores preserved evidence, so
//! two staff members claiming at once leave exactly one assignee. Callers
//! supply verified identities and live capability checks.

use std::{collections::BTreeSet, time::Duration};

use atoll_store::{
    ReadTransaction, Reversibility, StoreMigration, Table, WriteTransaction,
    insights::{self, Fact},
};
use atoll_types::{
    AccountId, ApiError, AppealId, CaseId, ErrorCode, NetworkId, Timestamp,
    chat::{CaseSnapshot, MessageId, Outcome},
    moderation::SanctionId,
    players::PlayerRef,
    sanctions::Explain,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod privacy;

pub(crate) const CASES: Table<(NetworkId, CaseId), Case> = Table::new("moderation.cases", 1);
// One open case per subject. Later reports about the same player join it.
pub(crate) const OPEN: Table<(NetworkId, PlayerRef), CaseId> =
    Table::new("moderation.cases.open", 1);
// Recent filing times per reporter, pruned on every report.
const QUOTA: Table<(NetworkId, Reporter), Vec<Timestamp>> = Table::new("moderation.cases.quota", 1);

/// Reports one reporter may file in [`REPORT_WINDOW`].
pub const REPORT_LIMIT: usize = 5;
/// Rolling window for [`REPORT_LIMIT`].
pub const REPORT_WINDOW: Duration = Duration::from_secs(600);
/// Maximum reason length in characters.
pub const MAX_REASON: usize = 256;
/// Maximum comment length in characters.
pub const MAX_COMMENT: usize = 1024;
/// Maximum preserved messages per report.
pub const MAX_EVIDENCE: usize = 16;
/// Maximum statements per case. Further reports are refused until resolution.
pub const MAX_STATEMENTS: usize = 64;

/// Who filed a statement. A player reference never reveals an account.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Reporter {
    /// An authenticated player, in game or through a linked web session.
    Player(PlayerRef),
    /// A staff account.
    Staff(AccountId),
}

/// Lifecycle state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Waiting for a staff member.
    Open,
    /// One staff member owns the case.
    Claimed,
    /// Closed with a recorded outcome.
    Resolved,
}

/// Triage order. Report counts raise priority but never impose a sanction.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    /// One or two independent reporters.
    Normal,
    /// Three or more independent reporters.
    High,
}

/// Whether a report preserved any source context.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceStatus {
    /// At least one message was preserved.
    Preserved,
    /// No eligible source remained. Nothing was fabricated.
    Unavailable,
}

/// How staff closed the case.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Resolution {
    /// The reports did not justify action.
    NoAction,
    /// A sanction decided through the sanction registry.
    Sanctioned(SanctionId),
}

/// One immutable timeline entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// A statement opened or joined the case.
    Reported {
        /// Binds preserved snapshots to this statement.
        statement: CaseId,
        /// Filing identity.
        reporter: Reporter,
        /// Literal reason. Render as plain text.
        reason: String,
        /// Whether the statement preserved context.
        evidence: EvidenceStatus,
    },
    /// One message was preserved under a statement.
    EvidenceAttached {
        /// Source message.
        message: MessageId,
        /// Digest from the preservation.
        digest: String,
    },
    /// A staff member cited an evidence reference when opening the case,
    /// such as a message ID, a log line or a screenshot link. It follows the
    /// staff statement that cites it. Render as plain text.
    EvidenceReferenced {
        /// Literal reference. Empty once the evidence period ended.
        reference: String,
    },
    /// Retention or an erasure removed every preserved snapshot and cited
    /// reference. The `evidence_attached` entries keep only message IDs and
    /// digests.
    EvidenceErased {
        /// Number of snapshots and references removed.
        count: u32,
    },
    /// A staff member took ownership.
    Claimed {
        /// New assignee.
        by: AccountId,
    },
    /// A staff note. Never shown to players.
    Commented {
        /// Author.
        by: AccountId,
        /// Literal text.
        text: String,
    },
    /// The assignee closed the case.
    Resolved {
        /// Closing staff member.
        by: AccountId,
        /// Outcome.
        resolution: Resolution,
        /// Literal closing note.
        note: String,
    },
    /// The sanctioned player appealed a sanction of this case. The case
    /// reopens. The statement stays in the appeal record, not the timeline.
    AppealFiled {
        /// Appeal record.
        appeal: AppealId,
        /// Appealed sanction.
        sanction: SanctionId,
        /// Older timeline entries did not record the filing channel.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        via: Option<crate::appeals::Via>,
    },
    /// Erasure settled the appeal without a ruling on the sanction.
    AppealSettledByErasure {
        /// Appeal record.
        appeal: AppealId,
    },
    /// An independent reviewer decided the appeal. The last decision closes the case.
    AppealDecided {
        /// Appeal record.
        appeal: AppealId,
        /// Confirming reviewer.
        by: AccountId,
        /// Outcome applied to the sanction.
        outcome: crate::appeals::Outcome,
    },
    /// Ownership moved without the previous assignee: a moderator took over
    /// from someone who can no longer moderate, or a directory manager
    /// reassigned or released the case.
    Reassigned {
        /// Who made the change.
        by: AccountId,
        /// Previous assignee, absent when the case was open.
        from: Option<AccountId>,
        /// New assignee, absent when the case was released.
        to: Option<AccountId>,
    },
}

/// A timeline entry in revision order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    /// Case revision this entry produced.
    pub revision: u64,
    /// Authority time.
    pub at: Timestamp,
    /// What happened.
    pub kind: EventKind,
}

/// A durable case. Preserved snapshots survive chat buffer rotation.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Case {
    /// Stable reference returned to the reporter.
    pub id: CaseId,
    /// Reported player.
    pub subject: PlayerRef,
    /// Optimistic concurrency token. Claims and edits must supply it.
    pub revision: u64,
    /// Lifecycle state.
    pub status: Status,
    /// Triage order.
    pub priority: Priority,
    /// Current owner.
    pub assignee: Option<AccountId>,
    /// Time of the first report.
    pub created_at: Timestamp,
    /// Preserved chat, bound to this case and referenced by its statements.
    pub evidence: Vec<CaseSnapshot>,
    /// Every change in revision order.
    pub timeline: Vec<Event>,
}

/// A report statement prepared by a trusted adapter.
pub struct Filing {
    /// Fresh identity used when freezing the snapshots below.
    pub statement: CaseId,
    /// Authenticated reporter.
    pub reporter: Reporter,
    /// Reported player.
    pub subject: PlayerRef,
    /// Reason supplied by the reporter.
    pub reason: String,
    /// Snapshots frozen for `statement`. Empty records an unavailable status.
    pub evidence: Vec<CaseSnapshot>,
    /// Authority time.
    pub at: Timestamp,
}

/// Reference returned to the reporter. It reveals no other statement.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Filed {
    /// Case holding the statement.
    pub case_id: CaseId,
    /// False when the statement joined an existing open case.
    pub created: bool,
    /// Whether this statement preserved context.
    pub evidence: EvidenceStatus,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

pub(crate) fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Case not found")
}

pub(crate) fn conflict() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "The case changed. Refresh it and retry with the current revision",
    )
}

pub(crate) fn text(value: &str, max: usize) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(invalid("Supply a short plain-text reason"));
    }
    Ok(value.into())
}

/// Redacted case reference shared by registry and in-game audit records.
pub fn audit_reference(id: CaseId) -> String {
    blake3::hash(&id.into_ulid().to_bytes())
        .to_hex()
        .to_string()
}

fn digest(snapshot: &CaseSnapshot) -> Result<String, ApiError> {
    serde_json::to_vec(&(snapshot.case_id, snapshot.frozen_at, &snapshot.evidence))
        .map(|bytes| blake3::hash(&bytes).to_hex().to_string())
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Could not seal chat evidence"))
}

/// Recompute a snapshot digest. False means the preserved copy was altered.
pub fn verify(snapshot: &CaseSnapshot) -> bool {
    digest(snapshot).is_ok_and(|value| value == snapshot.digest)
}

impl Case {
    /// Whether the case still holds snapshots or evidence references.
    pub fn has_evidence(&self) -> bool {
        !self.evidence.is_empty()
            || self.timeline.iter().any(|event| {
                matches!(&event.kind, EventKind::EvidenceReferenced { reference }
                    if !reference.is_empty())
            })
    }

    /// Verify the content, case binding and separately recorded attachment digest.
    pub fn intact(&self, snapshot: &CaseSnapshot) -> bool {
        snapshot.case_id == self.id
            && snapshot.evidence.dispatch.record.sender == self.subject
            && verify(snapshot)
            && self.timeline.iter().any(|event| {
                matches!(&event.kind, EventKind::EvidenceAttached { message, digest }
                    if *message == snapshot.evidence.dispatch.record.id && *digest == snapshot.digest)
            })
    }

    fn duplicate(&self, filing: &Filing, reason: &str) -> Option<EvidenceStatus> {
        // Attachments follow the statement that cites them. A repeated reason
        // with a new source is a new statement, even for the same reporter.
        let mut previous = None;
        let mut matching = false;
        let mut sources = BTreeSet::new();
        for event in &self.timeline {
            match &event.kind {
                EventKind::Reported {
                    reporter,
                    reason: other,
                    evidence,
                    ..
                } => {
                    matching = *reporter == filing.reporter && other == reason;
                    if matching {
                        previous = Some(*evidence);
                    }
                }
                EventKind::EvidenceAttached { message, .. } if matching => {
                    sources.insert(*message);
                }
                _ => {}
            }
        }
        previous.filter(|_| {
            filing
                .evidence
                .iter()
                .all(|s| sources.contains(&s.evidence.dispatch.record.id))
        })
    }
}

fn eligible(filing: &Filing, snapshot: &CaseSnapshot) -> bool {
    let Reporter::Player(reporter) = filing.reporter else {
        return false;
    };
    let dispatch = &snapshot.evidence.dispatch;
    let record = &dispatch.record;
    snapshot.case_id == filing.statement
        && record.sender == filing.subject
        && record.channel == "public"
        && record.at <= snapshot.frozen_at
        && snapshot.evidence.held_text.is_none()
        && record.outcomes.contains(&Outcome::Delivered)
        && !record
            .outcomes
            .iter()
            .any(|outcome| matches!(outcome, Outcome::Held | Outcome::Rejected(_)))
        && dispatch
            .displayed
            .iter()
            .map(|d| d.recipients.len())
            .sum::<usize>()
            == record.delivered as usize
        && dispatch
            .displayed
            .iter()
            .any(|d| d.recipients.contains(&reporter))
        && verify(snapshot)
}

pub(crate) fn push(case: &mut Case, at: Timestamp, kind: EventKind) -> Result<(), ApiError> {
    case.revision = case
        .revision
        .checked_add(1)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Case revision exhausted"))?;
    case.timeline.push(Event {
        revision: case.revision,
        at,
        kind,
    });
    Ok(())
}

// All lifecycle changes, including appeals, update the unresolved count in
// the same transaction. Privacy edits only redact already resolved cases.
pub(crate) fn save(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    case: &Case,
    version: Option<u64>,
    at: Timestamp,
) -> Result<(), ApiError> {
    tx.put(CASES, &(network, case.id), case, version)?;
    insights::case(
        tx,
        network,
        case.id,
        case.revision,
        case.created_at,
        case.status != Status::Resolved,
        at,
    )?;
    Ok(())
}

fn charge(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    reporter: Reporter,
    at: Timestamp,
) -> Result<(), ApiError> {
    let key = (network, reporter);
    let row = tx.get(QUOTA, &key)?;
    let version = row.as_ref().map_or(Some(0), |row| Some(row.version));
    let mut recent: Vec<Timestamp> = row
        .map(|row| row.value)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| at.duration_since(*t).is_some_and(|age| age < REPORT_WINDOW) || *t > at)
        .collect();
    if recent.len() >= REPORT_LIMIT {
        return Err(ApiError::new(
            ErrorCode::RateLimited,
            "Too many reports. Try again later",
        ));
    }
    recent.push(at);
    tx.put(QUOTA, &key, &recent, version)?;
    Ok(())
}

/// File one statement. A statement about a player with an open case joins
/// that case. An identical repeat from the same reporter changes nothing.
/// The snapshots must be frozen for `filing.statement` and verify intact.
pub fn report(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    filing: Filing,
) -> Result<Filed, ApiError> {
    file(tx, network, filing, &[])
}

/// Maximum evidence references per staff statement.
pub const MAX_REFERENCES: usize = 16;
/// Maximum length of one evidence reference in characters.
pub const MAX_REFERENCE: usize = 256;

/// Open a case as staff, or add a staff statement to the subject's open case,
/// with literal evidence references. Staff statements are not rate limited.
pub fn open(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    staff: AccountId,
    subject: PlayerRef,
    reason: String,
    references: &[String],
    at: Timestamp,
) -> Result<Filed, ApiError> {
    if references.len() > MAX_REFERENCES {
        return Err(invalid("evidence: cite at most 16 references"));
    }
    let references = references
        .iter()
        .map(|value| {
            text(value, MAX_REFERENCE)
                .map_err(|_| invalid("evidence: each reference must be short plain text"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let filing = Filing {
        statement: CaseId::generate(),
        reporter: Reporter::Staff(staff),
        subject,
        reason,
        evidence: vec![],
        at,
    };
    file(tx, network, filing, &references)
}

fn file(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    filing: Filing,
    references: &[String],
) -> Result<Filed, ApiError> {
    let reason = text(&filing.reason, MAX_REASON)?;
    if filing.reporter == Reporter::Player(filing.subject) {
        return Err(invalid("Players cannot report themselves"));
    }
    if filing.evidence.len() > MAX_EVIDENCE || filing.evidence.iter().any(|s| !eligible(&filing, s))
    {
        return Err(invalid("Evidence does not match this report"));
    }
    let open = tx.get(OPEN, &(network, filing.subject))?;
    let existing = match &open {
        Some(row) => Some(
            tx.get(CASES, &(network, row.value))?
                .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Open case index damaged"))?,
        ),
        None => None,
    };
    if let Some(row) = &existing
        && references.is_empty()
        && let Some(evidence) = row.value.duplicate(&filing, &reason)
    {
        return Ok(Filed {
            case_id: row.value.id,
            created: false,
            evidence,
        });
    }
    if matches!(filing.reporter, Reporter::Player(_)) {
        charge(tx, network, filing.reporter, filing.at)?;
    }
    let (mut case, version) = match existing {
        Some(row) => (row.value, Some(row.version)),
        None => (
            Case {
                id: filing.statement,
                subject: filing.subject,
                revision: 0,
                status: Status::Open,
                priority: Priority::Normal,
                assignee: None,
                created_at: filing.at,
                evidence: vec![],
                timeline: vec![],
            },
            Some(0),
        ),
    };
    let statements = case
        .timeline
        .iter()
        .filter(|e| matches!(e.kind, EventKind::Reported { .. }))
        .count();
    if statements >= MAX_STATEMENTS {
        return Err(ApiError::new(
            ErrorCode::RateLimited,
            "This case already holds the maximum number of reports",
        ));
    }
    let evidence = status(&filing.evidence);
    push(
        &mut case,
        filing.at,
        EventKind::Reported {
            statement: filing.statement,
            reporter: filing.reporter,
            reason,
            evidence,
        },
    )?;
    if statements > 0 {
        insights::record(
            tx,
            network,
            (case.id, case.revision),
            filing.at,
            Fact::RepeatReport,
        )?;
    }
    for reference in references {
        push(
            &mut case,
            filing.at,
            EventKind::EvidenceReferenced {
                reference: reference.clone(),
            },
        )?;
    }
    let mut attached = BTreeSet::new();
    for mut snapshot in filing.evidence {
        let message = snapshot.evidence.dispatch.record.id;
        if !attached.insert(message) {
            continue;
        }
        snapshot.case_id = case.id;
        // A relay preserves the display but each proxy records its own audience.
        let incoming = &snapshot.evidence.dispatch;
        let mut matched = None;
        for old in case
            .evidence
            .iter()
            .filter(|s| s.evidence.dispatch.record.id == message)
        {
            let prior = &old.evidence.dispatch;
            if !case.intact(old)
                || prior
                    .displayed
                    .iter()
                    .map(|d| &d.display)
                    .ne(incoming.displayed.iter().map(|d| &d.display))
            {
                return Err(invalid("The source differs from the preserved evidence"));
            }
            if prior.record == incoming.record && prior.displayed == incoming.displayed {
                matched = Some(old.digest.clone());
                break;
            }
        }
        let digest = if let Some(value) = matched {
            value
        } else {
            snapshot.digest = digest(&snapshot)?;
            let value = snapshot.digest.clone();
            case.evidence.push(snapshot);
            value
        };
        push(
            &mut case,
            filing.at,
            EventKind::EvidenceAttached { message, digest },
        )?;
    }
    let mut reporters: Vec<Reporter> = case
        .timeline
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::Reported { reporter, .. } => Some(reporter),
            _ => None,
        })
        .collect();
    reporters.sort();
    reporters.dedup();
    let escalated = reporters.len() >= 3 && case.priority != Priority::High;
    if reporters.len() >= 3 {
        case.priority = Priority::High;
    }
    let created = open.is_none();
    if created {
        tx.put(OPEN, &(network, case.subject), &case.id, Some(0))?;
    }
    if created || escalated {
        let change = if created {
            crate::notify::CaseChange::Opened
        } else {
            crate::notify::CaseChange::Escalated
        };
        crate::notify::case(tx, network, &case, change, filing.at)?;
    }
    save(tx, network, &case, version, filing.at)?;
    Ok(Filed {
        case_id: case.id,
        created,
        evidence,
    })
}

fn status(evidence: &[CaseSnapshot]) -> EvidenceStatus {
    if evidence.is_empty() {
        EvidenceStatus::Unavailable
    } else {
        EvidenceStatus::Preserved
    }
}

/// Read one case.
pub fn get(tx: &impl ReadTransaction, network: NetworkId, id: CaseId) -> Result<Case, ApiError> {
    Ok(tx.get(CASES, &(network, id))?.ok_or_else(missing)?.value)
}

/// Visit every case of a network, in storage order, until one is refused. This decodes all closed
/// cases too. Use [`visit_unresolved`] for the others.
pub fn visit(
    tx: &impl ReadTransaction,
    network: NetworkId,
    mut f: impl FnMut(&Case) -> Result<(), ApiError>,
) -> Result<(), ApiError> {
    tx.visit_group(CASES, &network, |_, row| Ok(f(&row.value)?))?;
    Ok(())
}

/// Visit the open and claimed cases of a network, oldest first. The cost does
/// not grow with the closed ones.
pub fn visit_unresolved(
    tx: &impl ReadTransaction,
    network: NetworkId,
    mut f: impl FnMut(&Case),
) -> Result<(), ApiError> {
    for id in insights::open_cases(tx, network)? {
        if let Some(row) = tx.get(CASES, &(network, id))?
            && row.value.status != Status::Resolved
        {
            f(&row.value);
        }
    }
    Ok(())
}

/// Every case change maintains the index of unresolved cases. A case that has
/// not changed since that index exists is not in it, so add those once.
pub const INDEX_UNRESOLVED: StoreMigration = StoreMigration {
    id: "moderation.unresolved-cases-v1",
    summary: "List open and claimed cases that have not changed for long",
    reversibility: Reversibility::Rollback,
    batch: |tx, _| {
        let mut missing = Vec::new();
        tx.visit(CASES, |(network, id), row| {
            let case = row.value;
            if case.status != Status::Resolved {
                missing.push((network, id, case.revision, case.created_at));
            }
            Ok(())
        })?;
        let now = Timestamp::now();
        for (network, id, revision, created) in missing {
            // Does nothing for a case that the index already follows.
            insights::case(tx, network, id, revision, created, true, now)?;
        }
        Ok(None)
    },
};

/// Newest cases first, optionally in one state. `limit` is 1 to 100.
pub fn list(
    tx: &impl ReadTransaction,
    network: NetworkId,
    status: Option<Status>,
    limit: u16,
) -> Result<Vec<Case>, ApiError> {
    if !(1..=100).contains(&limit) {
        return Err(invalid("Supply a limit from 1 to 100"));
    }
    let mut cases = Vec::new();
    let mut select = |case: &Case| {
        if status.is_none_or(|status| status == case.status) {
            cases.push(case.clone());
        }
    };
    match status {
        Some(Status::Open | Status::Claimed) => visit_unresolved(tx, network, &mut select)?,
        Some(Status::Resolved) | None => visit(tx, network, |case| {
            select(case);
            Ok(())
        })?,
    }
    cases.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
    cases.truncate(usize::from(limit));
    Ok(cases)
}

/// A staff change to one case.
pub enum Edit {
    /// Take ownership of an open case.
    Claim,
    /// Take ownership from this assignee. The caller verified in the same
    /// transaction that they can no longer moderate the network.
    TakeOver(AccountId),
    /// Add a staff note.
    Comment(String),
    /// Close the case as its assignee.
    Resolve(Resolution, String),
}

/// Apply a revision-checked edit. A stale revision returns a recoverable
/// conflict. Retrying a successful claim returns the case unchanged.
pub fn edit(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    id: CaseId,
    expected_revision: u64,
    staff: AccountId,
    change: Edit,
    at: Timestamp,
) -> Result<Case, ApiError> {
    let row = tx.get(CASES, &(network, id))?.ok_or_else(missing)?;
    let mut case = row.value;
    if matches!(change, Edit::Claim | Edit::TakeOver(_))
        && case.status == Status::Claimed
        && case.assignee == Some(staff)
    {
        return Ok(case);
    }
    if case.revision != expected_revision {
        return Err(conflict());
    }
    let appeals = crate::appeals::pending_all(tx, network, &case)?;
    match change {
        Edit::Claim => {
            // Older versions closed the case on the first verdict. Let a
            // reviewer reclaim it if another appeal still needs a decision.
            if case.status == Status::Claimed
                || (case.status == Status::Resolved && appeals.is_empty())
            {
                return Err(conflict());
            }
            independent(&appeals, staff)?;
            case.status = Status::Claimed;
            case.assignee = Some(staff);
            push(&mut case, at, EventKind::Claimed { by: staff })?;
        }
        Edit::TakeOver(from) => {
            if case.status != Status::Claimed || case.assignee != Some(from) {
                return Err(conflict());
            }
            independent(&appeals, staff)?;
            hand_over(&mut case, staff, Some(staff), at)?;
        }
        Edit::Comment(text) => {
            let text = self::text(&text, MAX_COMMENT)?;
            push(&mut case, at, EventKind::Commented { by: staff, text })?;
        }
        Edit::Resolve(resolution, note) => {
            if case.status != Status::Claimed || case.assignee != Some(staff) {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "Claim the case before resolving it",
                ));
            }
            if !appeals.is_empty() {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "Decide the pending appeal through moderation.appeal.decide",
                ));
            }
            if let Resolution::Sanctioned(id) = resolution {
                let sanction = crate::decisions::explain(tx, network, Explain { id })?.sanction;
                if sanction.case_id != case.id || sanction.original.subject != case.subject {
                    return Err(invalid("The sanction does not belong to this case"));
                }
            }
            let note = text(&note, MAX_COMMENT)?;
            case.status = Status::Resolved;
            push(
                &mut case,
                at,
                EventKind::Resolved {
                    by: staff,
                    resolution,
                    note,
                },
            )?;
            close(tx, network, &case)?;
        }
    }
    save(tx, network, &case, Some(row.version), at)?;
    Ok(case)
}

// The issuer of an appealed sanction never handles its appeal.
fn independent(appeals: &[crate::appeals::Appeal], staff: AccountId) -> Result<(), ApiError> {
    if appeals
        .iter()
        .any(|appeal| appeal.excluded.contains(&staff))
    {
        return Err(crate::appeals::not_independent());
    }
    Ok(())
}

fn hand_over(
    case: &mut Case,
    by: AccountId,
    to: Option<AccountId>,
    at: Timestamp,
) -> Result<(), ApiError> {
    let from = case.assignee.take();
    case.assignee = to;
    case.status = if to.is_some() {
        Status::Claimed
    } else {
        Status::Open
    };
    push(case, at, EventKind::Reassigned { by, from, to })
}

/// Check that an unresolved case can go to `to`, or back to the open cases.
pub fn check_reassign(
    tx: &impl ReadTransaction,
    network: NetworkId,
    case: &Case,
    to: Option<AccountId>,
) -> Result<(), ApiError> {
    if case.status == Status::Resolved {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "The case is resolved. Only an open or claimed case has an assignee to change",
        ));
    }
    match to {
        Some(staff) if case.status == Status::Claimed && case.assignee == Some(staff) => {
            Err(invalid("assignee: this account already handles the case"))
        }
        Some(staff) => independent(&crate::appeals::pending_all(tx, network, case)?, staff),
        None if case.status == Status::Open => Err(invalid(
            "assignee: nobody handles this case, so it cannot be released",
        )),
        None => Ok(()),
    }
}

/// Give an unresolved case to `to`, or release it, as a directory manager.
/// The caller checks the manager's grant and the rights of `to`.
pub fn reassign(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    id: CaseId,
    expected_revision: u64,
    by: AccountId,
    to: Option<AccountId>,
    at: Timestamp,
) -> Result<Case, ApiError> {
    let row = tx.get(CASES, &(network, id))?.ok_or_else(missing)?;
    let mut case = row.value;
    if case.revision != expected_revision {
        return Err(conflict());
    }
    check_reassign(tx, network, &case, to)?;
    hand_over(&mut case, by, to, at)?;
    save(tx, network, &case, Some(row.version), at)?;
    Ok(case)
}

/// Release every case `from` has claimed in this network. Returns their IDs.
pub fn release_claims(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    by: AccountId,
    from: AccountId,
    at: Timestamp,
) -> Result<Vec<CaseId>, ApiError> {
    let mut held = Vec::new();
    visit(tx, network, |case| {
        if case.status == Status::Claimed && case.assignee == Some(from) {
            held.push(case.id);
        }
        Ok(())
    })?;
    for id in &held {
        let row = tx.get(CASES, &(network, *id))?.ok_or_else(missing)?;
        let mut case = row.value;
        hand_over(&mut case, by, None, at)?;
        save(tx, network, &case, Some(row.version), at)?;
    }
    Ok(held)
}

// A case reopened by an appeal is not in the open index. Never remove the
// entry of a newer case about the same subject.
pub(crate) fn close(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    case: &Case,
) -> Result<(), ApiError> {
    let key = (network, case.subject);
    if let Some(row) = tx.get(OPEN, &key)?
        && row.value == case.id
    {
        tx.delete(OPEN, &key, Some(row.version))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use atoll_store::{Storage, Store};

    use super::*;

    #[test]
    fn a_case_from_before_the_index_joins_the_open_list_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let open = |tx: &mut atoll_store::WriteTx| {
            let subject = PlayerRef::generate();
            let filed = open(
                tx,
                network,
                AccountId::generate(),
                subject,
                "Chat".into(),
                &[],
                now,
            )?;
            get(tx, network, filed.case_id)
        };
        let (known, old, closed) = store
            .write(|tx| {
                let known = open(tx)?;
                // Rows as an older version left them, without the index.
                let mut old = known.clone();
                old.id = CaseId::generate();
                let mut closed = old.clone();
                closed.id = CaseId::generate();
                closed.status = Status::Resolved;
                for case in [&old, &closed] {
                    tx.put(CASES, &(network, case.id), case, None)?;
                }
                Ok((known.id, old.id, closed.id))
            })
            .unwrap();
        let listed = || {
            let mut ids = Vec::new();
            store
                .read(|tx| Ok(visit_unresolved(tx, network, |case| ids.push(case.id))?))
                .unwrap();
            ids.sort();
            ids
        };
        assert_eq!(listed(), [known]);
        let ran = store.run_migrations(&[INDEX_UNRESOLVED]).unwrap();
        assert_eq!(ran.len(), 1);
        let mut expected = vec![known, old];
        expected.sort();
        assert_eq!(listed(), expected);
        assert!(!listed().contains(&closed));
        assert!(
            store
                .run_migrations(&[INDEX_UNRESOLVED])
                .unwrap()
                .is_empty()
        );
    }
}
