//! Retention and erasure for cases and their preserved evidence (ADR 0013).
//!
//! An open or claimed case keeps its evidence. Once resolved, preserved
//! snapshots stay for the evidence period and are then erased: the
//! snapshots go, while the timeline keeps each `evidence_attached` message
//! ID and digest and gains one `evidence_erased` entry. The whole case
//! record goes after the longer case period. Staff notes expire independently
//! from the time of writing. A privacy hold defers all three.

use atoll_store::{ReadTransaction, WriteTransaction};
use atoll_types::{AccountId, ApiError, CaseId, NetworkId, Timestamp, players::PlayerRef};
use serde_json::{Value, json};

use super::{CASES, Case, EventKind, OPEN, QUOTA, REPORT_WINDOW, Reporter, Status, push};
pub use crate::decisions::privacy::{ErasureAction, Protection, Subject};

/// Stable case key used for retention exceptions.
pub type Key = (NetworkId, CaseId);

/// Case store, open-case index and report quotas.
pub const TABLES: &[&str] = &[CASES.name, OPEN.name, QUOTA.name];

/// Results to record with an erasure, never part of a player archive.
#[derive(Default)]
pub struct Outcome {
    /// Unresolved cases that still need the subject's data.
    pub deferred: Vec<Key>,
    /// Cases deleted or redacted for the subject.
    pub removed: Vec<Key>,
}

/// Counts from one retention sweep.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Swept {
    /// Resolved cases whose preserved snapshots were erased.
    pub evidence_erased: Vec<Key>,
    /// Resolved cases deleted entirely.
    pub cases_deleted: Vec<Key>,
    /// Cases whose comment or closing text expired in this sweep.
    pub notes_erased: Vec<Key>,
    /// Report quota rows that no longer hold a recent filing.
    pub quotas_pruned: usize,
}

impl Swept {
    /// Total affected records.
    pub fn len(&self) -> usize {
        self.evidence_erased.len()
            + self.cases_deleted.len()
            + self.notes_erased.len()
            + self.quotas_pruned
    }

    /// True when the sweep changed nothing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Case {
    /// Time of the resolution, if the case is resolved.
    pub fn resolved_at(&self) -> Option<Timestamp> {
        if self.status != Status::Resolved {
            return None;
        }
        self.timeline.iter().rev().find_map(|event| {
            matches!(
                event.kind,
                EventKind::Resolved { .. }
                    | EventKind::AppealDecided { .. }
                    | EventKind::AppealSettledByErasure { .. }
            )
            .then_some(event.at)
        })
    }
}

fn recipient(case: &Case, who: PlayerRef) -> bool {
    case.evidence.iter().any(|snapshot| {
        snapshot
            .evidence
            .dispatch
            .displayed
            .iter()
            .any(|d| d.recipients.contains(&who))
    })
}

fn reporter(network: NetworkId, case: &Case, who: Subject) -> bool {
    case.timeline.iter().any(|event| match &event.kind {
        EventKind::Reported { reporter, .. } => is(network, *reporter, who),
        _ => false,
    })
}

fn is(network: NetworkId, reporter: Reporter, who: Subject) -> bool {
    match reporter {
        Reporter::Player(id) => network == who.network && id == who.reference,
        Reporter::Staff(id) => who.account == Some(id),
    }
}

fn staff(case: &Case, who: Subject) -> bool {
    let Some(account) = who.account else {
        return false;
    };
    case.assignee == Some(account)
        || case.timeline.iter().any(|event| match &event.kind {
            EventKind::Claimed { by }
            | EventKind::Commented { by, .. }
            | EventKind::Resolved { by, .. }
            | EventKind::AppealDecided { by, .. } => *by == account,
            EventKind::Reassigned { by, from, to } => {
                *by == account || *from == Some(account) || *to == Some(account)
            }
            _ => false,
        })
}

fn related(network: NetworkId, case: &Case, who: Subject) -> bool {
    (network == who.network && (case.subject == who.reference || recipient(case, who.reference)))
        || reporter(network, case, who)
        || staff(case, who)
}

/// Include resolved cases, quotas and evidence that lists the subject.
pub fn discover(tx: &impl ReadTransaction, who: Subject) -> Result<bool, ApiError> {
    let mut found = false;
    tx.visit(QUOTA, |(network, reporter), _| {
        found |= is(network, reporter, who);
        Ok(())
    })?;
    tx.visit(CASES, |(network, _), row| {
        found |= related(network, &row.value, who);
        Ok(())
    })?;
    Ok(found)
}

/// Project only the subject's own role and dates, and their own reasons.
/// Never serialize other reporters, recipients, evidence or staff notes.
pub fn export(
    tx: &impl ReadTransaction,
    who: Subject,
    case_cutoff: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Vec<Value>, ApiError> {
    let mut rows = vec![];
    tx.visit(CASES, |key, row| {
        let network = key.0;
        let case = row.value;
        // A hold or a longer evidence period can keep an expired case on disk.
        if case.resolved_at().is_some_and(|at| at <= case_cutoff)
            || protection(key)? == Protection::Pending
        {
            return Ok(());
        }
        if network == who.network && case.subject == who.reference {
            rows.push(json!({"role":"subject","created_at":case.created_at,
                "status":case.status}));
        }
        for event in &case.timeline {
            match &event.kind {
                EventKind::Reported {
                    reporter, reason, ..
                } if is(network, *reporter, who) => {
                    rows.push(json!({"role":"reporter","at":event.at,"reason":reason}));
                }
                EventKind::Claimed { by }
                | EventKind::Commented { by, .. }
                | EventKind::Resolved { by, .. }
                | EventKind::AppealDecided { by, .. }
                    if who.account == Some(*by) =>
                {
                    rows.push(json!({"role":"staff","at":event.at}));
                }
                EventKind::Reassigned { by, from, to }
                    if who.account.is_some() && [Some(*by), *from, *to].contains(&who.account) =>
                {
                    rows.push(json!({"role":"staff","at":event.at}));
                }
                _ => {}
            }
        }
        Ok(())
    })?;
    Ok(rows)
}

fn erase_evidence(case: &mut Case, at: Timestamp) -> Result<bool, ApiError> {
    if !case.has_evidence() {
        return Ok(false);
    }
    let mut removed = case.evidence.len();
    case.evidence.clear();
    for event in &mut case.timeline {
        if let EventKind::EvidenceReferenced { reference } = &mut event.kind
            && !reference.is_empty()
        {
            reference.clear();
            removed += 1;
        }
    }
    let count = u32::try_from(removed).unwrap_or(u32::MAX);
    push(case, at, EventKind::EvidenceErased { count })?;
    Ok(true)
}

// Keep the case about someone else, but drop what identifies this subject.
fn redact(
    network: NetworkId,
    case: &mut Case,
    who: Subject,
    now: Timestamp,
) -> Result<(), ApiError> {
    let player = PlayerRef::generate();
    let account = AccountId::generate();
    for event in &mut case.timeline {
        match &mut event.kind {
            EventKind::Reported {
                reporter, reason, ..
            } if is(network, *reporter, who) => {
                *reporter = match reporter {
                    Reporter::Player(_) => Reporter::Player(player),
                    Reporter::Staff(_) => Reporter::Staff(account),
                };
                reason.clear();
            }
            EventKind::Claimed { by } | EventKind::AppealDecided { by, .. }
                if who.account == Some(*by) =>
            {
                *by = account;
            }
            EventKind::Commented { by, text } | EventKind::Resolved { by, note: text, .. }
                if who.account == Some(*by) =>
            {
                *by = account;
                text.clear();
            }
            EventKind::Reassigned { by, from, to } if who.account.is_some() => {
                if who.account == Some(*by) {
                    *by = account;
                }
                for party in [from, to] {
                    if *party == who.account {
                        *party = Some(account);
                    }
                }
            }
            _ => {}
        }
    }
    if case.assignee.is_some() && case.assignee == who.account {
        case.assignee = Some(account);
    }
    // Snapshots list every recipient and cannot be edited without breaking
    // their digest. Erase them as a whole.
    erase_evidence(case, now)?;
    Ok(())
}

/// Delete the subject's resolved cases, and redact resolved cases they
/// reported, received or handled. Unresolved cases are deferred unless held.
pub fn erase(
    tx: &mut impl WriteTransaction,
    who: Subject,
    now: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Outcome, ApiError> {
    erase_with(tx, who, now, protection, |_, action| Ok(action))
}

/// Erase using the recorded action when restoring an earlier snapshot.
pub fn erase_with(
    tx: &mut impl WriteTransaction,
    who: Subject,
    now: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
    decide: impl Fn(Key, ErasureAction) -> Result<ErasureAction, ApiError>,
) -> Result<Outcome, ApiError> {
    let mut outcome = Outcome::default();
    let mut touched = vec![];
    tx.visit(CASES, |key, row| {
        if related(key.0, &row.value, who) {
            touched.push(key);
        }
        Ok(())
    })?;
    for key in touched {
        let row = tx.get(CASES, &key)?.ok_or_else(super::missing)?;
        let mut case = row.value;
        let disposition = protection(key)?;
        let held = disposition == Protection::Held;
        let proposed = if held || case.status != Status::Resolved {
            ErasureAction::Keep
        } else if disposition == Protection::Pending
            || (key.0 == who.network && case.subject == who.reference)
        {
            ErasureAction::Delete
        } else {
            ErasureAction::Redact
        };
        let action = decide(key, proposed)?;
        if action == ErasureAction::Keep {
            if !held {
                outcome.deferred.push(key);
            }
            continue;
        }
        if action == ErasureAction::Delete {
            super::close(tx, key.0, &case)?;
            tx.delete(CASES, &key, Some(row.version))?;
            atoll_store::insights::forget_case(tx, key.0, key.1, case.created_at)?;
        } else {
            redact(key.0, &mut case, who, now)?;
            tx.put(CASES, &key, &case, Some(row.version))?;
        }
        outcome.removed.push(key);
    }
    tx.delete(QUOTA, &(who.network, Reporter::Player(who.reference)), None)?;
    if let Some(id) = who.account {
        let mut quotas = vec![];
        tx.visit(QUOTA, |key, _| {
            if key.1 == Reporter::Staff(id) {
                quotas.push(key);
            }
            Ok(())
        })?;
        for key in quotas {
            tx.delete(QUOTA, &key, None)?;
        }
    }
    Ok(outcome)
}

enum Due {
    Keep,
    Prune { evidence: bool, notes: bool },
    Case,
}

// Keep the event and its revision. Other records refer to timeline revisions.
fn note(kind: &mut EventKind) -> Option<&mut String> {
    match kind {
        EventKind::Commented { text, .. } | EventKind::Resolved { note: text, .. } => Some(text),
        _ => None,
    }
}

fn due(
    case: &mut Case,
    evidence_cutoff: Timestamp,
    case_cutoff: Timestamp,
    notes_cutoff: Timestamp,
    protection: Protection,
) -> Due {
    if protection == Protection::Held {
        return Due::Keep;
    }
    let resolved = case.resolved_at();
    if resolved.is_some_and(|at| {
        protection == Protection::Pending || at <= case_cutoff.min(evidence_cutoff)
    }) {
        return Due::Case;
    }
    let evidence = resolved.is_some_and(|at| at <= evidence_cutoff) && case.has_evidence();
    let notes = case.timeline.iter_mut().any(|event| {
        event.at <= notes_cutoff && note(&mut event.kind).is_some_and(|text| !text.is_empty())
    });
    if evidence || notes {
        Due::Prune { evidence, notes }
    } else {
        Due::Keep
    }
}

fn stale(now: Timestamp, filed: &[Timestamp]) -> bool {
    filed.iter().all(|t| {
        *t <= now
            && now
                .duration_since(*t)
                .is_some_and(|age| age >= REPORT_WINDOW)
    })
}

/// Count records selected by the same predicate as [retain].
pub fn preview(
    tx: &impl ReadTransaction,
    now: Timestamp,
    evidence_cutoff: Timestamp,
    case_cutoff: Timestamp,
    notes_cutoff: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<usize, ApiError> {
    let mut count = 0;
    tx.visit(CASES, |key, mut row| {
        count += match due(
            &mut row.value,
            evidence_cutoff,
            case_cutoff,
            notes_cutoff,
            protection(key)?,
        ) {
            Due::Keep => 0,
            Due::Case => 1,
            Due::Prune { evidence, notes } => usize::from(evidence) + usize::from(notes),
        };
        Ok(())
    })?;
    tx.visit(QUOTA, |_, row| {
        count += usize::from(stale(now, &row.value));
        Ok(())
    })?;
    Ok(count)
}

/// Erase preserved evidence of cases resolved at or before
/// `evidence_cutoff`, delete cases resolved at or before `case_cutoff`
/// (or whose privacy hold was released), and prune idle report quotas.
pub fn retain(
    tx: &mut impl WriteTransaction,
    now: Timestamp,
    evidence_cutoff: Timestamp,
    case_cutoff: Timestamp,
    notes_cutoff: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Swept, ApiError> {
    let mut swept = Swept::default();
    let mut work = vec![];
    tx.visit(CASES, |key, mut row| {
        let action = due(
            &mut row.value,
            evidence_cutoff,
            case_cutoff,
            notes_cutoff,
            protection(key)?,
        );
        if !matches!(action, Due::Keep) {
            work.push((key, action));
        }
        Ok(())
    })?;
    for (key, action) in work {
        let row = tx.get(CASES, &key)?.ok_or_else(super::missing)?;
        if let Due::Prune { evidence, notes } = action {
            let mut case = row.value;
            if evidence && erase_evidence(&mut case, now)? {
                swept.evidence_erased.push(key);
            }
            if notes {
                for event in &mut case.timeline {
                    if event.at <= notes_cutoff
                        && let Some(text) = note(&mut event.kind)
                    {
                        text.clear();
                    }
                }
                swept.notes_erased.push(key);
            }
            tx.put(CASES, &key, &case, Some(row.version))?;
        } else {
            tx.delete(CASES, &key, Some(row.version))?;
            atoll_store::insights::forget_case(tx, key.0, key.1, row.value.created_at)?;
            swept.cases_deleted.push(key);
        }
    }
    let mut idle = vec![];
    tx.visit(QUOTA, |key, row| {
        if stale(now, &row.value) {
            idle.push((key, row.version));
        }
        Ok(())
    })?;
    swept.quotas_pruned = idle.len();
    for (key, version) in idle {
        tx.delete(QUOTA, &key, Some(version))?;
    }
    Ok(swept)
}
