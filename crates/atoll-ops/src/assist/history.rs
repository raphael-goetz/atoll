//! The stored history of a case's triage: annotations, failures, review
//! counts, and the export, erasure and retention of all of them.

use std::collections::BTreeSet;

use atoll_moderation::cases as case_store;
use atoll_store::{ReadTransaction, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp, players::PlayerRef,
};
use serde_json::json;

use super::{ANNOTATIONS, ATTEMPTS, Annotation, Attempts, Decisions, Failure, MAX_HISTORY};

/// Most failed attempts kept per case. The oldest goes first.
const MAX_FAILURES: usize = 16;

pub(super) fn full() -> ApiError {
    ApiError::new(
        ErrorCode::RateLimited,
        "This case already holds the maximum number of annotations",
    )
}

/// Remember a failed attempt of a case.
pub(super) fn fail(attempts: &mut Attempts, failure: Failure) {
    attempts.failures.push(failure);
    let extra = attempts.failures.len().saturating_sub(MAX_FAILURES);
    attempts.failures.drain(..extra);
}

/// Count staff decisions about the annotations of the review period.
pub(super) fn decisions(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
) -> Result<Decisions, ApiError> {
    let since = now.checked_sub(super::REVIEW_PERIOD);
    let mut counts = Decisions {
        days: 30,
        ..Decisions::default()
    };
    tx.visit_group(ANNOTATIONS, &network, |_, row| {
        for annotation in row.value {
            match annotation.review {
                Some(review) if since.is_none_or(|since| annotation.at >= since) => {
                    if review.accepted {
                        counts.accepted += 1;
                    } else {
                        counts.overridden += 1;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    })?;
    Ok(counts)
}

// Storage failures must stop the sweep. Only an absent case is an orphan.
fn case_record(
    tx: &impl ReadTransaction,
    network: NetworkId,
    case: CaseId,
) -> Result<Option<case_store::Case>, ApiError> {
    match case_store::get(tx, network, case) {
        Ok(case) => Ok(Some(case)),
        Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Cases about the player with annotations or attempts, and the annotations.
fn own_cases(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<Vec<(CaseId, Vec<Annotation>)>, ApiError> {
    let mut cases = BTreeSet::new();
    tx.visit_group(ANNOTATIONS, &network, |case, _| {
        cases.insert(case);
        Ok(())
    })?;
    tx.visit_group(ATTEMPTS, &network, |case, _| {
        cases.insert(case);
        Ok(())
    })?;
    let mut found = Vec::new();
    for case in cases {
        if case_record(tx, network, case)?.is_some_and(|c| c.subject == player) {
            let history = tx.get(ANNOTATIONS, &(network, case))?.map(|row| row.value);
            found.push((case, history.unwrap_or_default()));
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
        return Err(full());
    }
    annotation.number = history.last().map_or(0, |a| a.number.saturating_add(1));
    let number = annotation.number;
    history.push(annotation);
    tx.put(ANNOTATIONS, &key, &history, None)?;
    Ok(number)
}

/// Whether any case of the player carries annotations or attempts.
pub fn discover(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<bool, ApiError> {
    Ok(!own_cases(tx, network, player)?.is_empty())
}

/// The player's annotations, without requester or reviewer identities. The
/// summary stays out: it retells reports of other people, which the export of
/// a case leaves out too. An annotation made from preserved chat shows only
/// that it exists, as for every reader without the evidence duty.
pub fn export(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    cutoff: Timestamp,
) -> Result<Vec<serde_json::Value>, ApiError> {
    Ok(own_cases(tx, network, player)?
        .into_iter()
        .flat_map(|(_, history)| history)
        .filter(|a| a.at > cutoff)
        .map(|a| {
            let mut row = json!({
                "advisory": true,
                "at": a.at,
                "model": a.model,
                "evidence": a.evidence,
                "accepted": a.review.map(|r| r.accepted),
            });
            if !a.evidence {
                row["score"] = json!(a.assessment.score);
                row["labels"] = json!(a.assessment.labels);
                row["uncertainty"] = json!(a.assessment.uncertainty);
            }
            row
        })
        .collect())
}

/// Dates and roles of the verified account, across all networks. A discovery
/// pass supplies no cutoff and includes expired entries awaiting collection.
pub fn staff_activity(
    tx: &impl ReadTransaction,
    account: AccountId,
    cutoff: Option<Timestamp>,
) -> Result<Vec<serde_json::Value>, ApiError> {
    let account = account.to_string();
    let mut activity = vec![];
    let eligible = |at| cutoff.is_none_or(|since| at > since);
    // A deleted case expires its derived activity immediately. Discovery
    // must still find orphaned rows so an erasure can clean them up.
    let mut record = |(network, case), rows: Vec<serde_json::Value>| -> Result<(), ApiError> {
        if !rows.is_empty() && (cutoff.is_none() || case_record(tx, network, case)?.is_some()) {
            activity.extend(rows);
        }
        Ok(())
    };
    tx.visit(ANNOTATIONS, |key, history| {
        let mut rows = vec![];
        for item in history.value.into_iter().filter(|item| eligible(item.at)) {
            if item.requested_by == account {
                rows.push(json!({"role":"requester","at":item.at}));
            }
            if let Some(review) = item.review
                && review.by == account
            {
                rows.push(json!({"role":"reviewer","at":review.at,"accepted":review.accepted}));
            }
        }
        record(key, rows)?;
        Ok(())
    })?;
    tx.visit(ATTEMPTS, |key, row| {
        let mut rows = vec![];
        if let Some(request) = row.value.request
            && request.requested_by == account
            && eligible(request.at)
        {
            rows.push(json!({"role":"request","at":request.at}));
        }
        for failure in row.value.failures {
            if failure.requested_by == account && eligible(failure.at) {
                rows.push(json!({"role":"failed_request","at":failure.at}));
            }
        }
        record(key, rows)?;
        Ok(())
    })?;
    Ok(activity)
}

/// Break staff attribution without deleting another player's annotations.
/// Removing the newest request also fences any outstanding provider reply.
pub fn erase_staff(tx: &mut WriteTx, account: AccountId) -> Result<(), ApiError> {
    let account = account.to_string();
    let mut updates = Vec::new();
    tx.visit(ANNOTATIONS, |key, mut row| {
        let mut changed = false;
        for item in &mut row.value {
            if item.requested_by == account {
                item.requested_by = "erased".into();
                changed = true;
            }
            if let Some(review) = &mut item.review
                && review.by == account
            {
                review.by = "erased".into();
                changed = true;
            }
        }
        if changed {
            updates.push((key, row));
        }
        Ok(())
    })?;
    for (key, row) in updates {
        tx.put(ANNOTATIONS, &key, &row.value, Some(row.version))?;
    }
    let mut updates = Vec::new();
    tx.visit(ATTEMPTS, |key, mut row| {
        let attempts = &mut row.value;
        let before = attempts.failures.len();
        attempts.failures.retain(|f| f.requested_by != account);
        let removed = attempts
            .request
            .as_ref()
            .is_some_and(|r| r.requested_by == account);
        if removed {
            attempts.request = None;
        }
        if removed || before != attempts.failures.len() {
            updates.push((key, row));
        }
        Ok(())
    })?;
    for (key, row) in updates {
        if row.value.request.is_none() && row.value.failures.is_empty() {
            tx.delete(ATTEMPTS, &key, Some(row.version))?;
        } else {
            tx.put(ATTEMPTS, &key, &row.value, Some(row.version))?;
        }
    }
    Ok(())
}

/// Delete every annotation and attempt of the player's cases. Returns the
/// number of annotations. A running job of such a case can no longer publish.
pub fn erase(tx: &mut WriteTx, network: NetworkId, player: PlayerRef) -> Result<usize, ApiError> {
    let found = own_cases(tx, network, player)?;
    for (case, _) in &found {
        erase_case(tx, network, *case)?;
    }
    Ok(found.iter().map(|(_, h)| h.len()).sum())
}

/// Delete every annotation and attempt of one case, for example because the
/// case was redacted for a reporter: a summary may retell what they wrote.
pub fn erase_case(tx: &mut WriteTx, network: NetworkId, case: CaseId) -> Result<(), ApiError> {
    tx.delete(ANNOTATIONS, &(network, case), None)?;
    tx.delete(ATTEMPTS, &(network, case), None)?;
    Ok(())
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
        let orphan = case_record(tx, network, case)?.is_none();
        let keep: Vec<Annotation> = if orphan {
            Vec::new()
        } else {
            history.iter().filter(|a| a.at > cutoff).cloned().collect()
        };
        let dropped = history.len() - keep.len();
        if dropped > 0 {
            out.push(((network, case), keep, dropped));
        }
    }
    Ok(out)
}

/// A case key, the attempts to keep and how many entries were dropped.
type PrunedAttempts = ((NetworkId, CaseId), Attempts, usize);

fn stale_attempts(
    tx: &impl ReadTransaction,
    cutoff: Timestamp,
) -> Result<Vec<PrunedAttempts>, ApiError> {
    let mut rows = Vec::new();
    tx.visit(ATTEMPTS, |key, row| {
        rows.push((key, row.value));
        Ok(())
    })?;
    let count = |a: &Attempts| a.failures.len() + usize::from(a.request.is_some());
    let mut out = Vec::new();
    for (key, mut attempts) in rows {
        let before = count(&attempts);
        if case_record(tx, key.0, key.1)?.is_none() {
            attempts = Attempts::default();
        } else {
            attempts.failures.retain(|failure| failure.at > cutoff);
            // The one-hour job deadline is shorter than any retention period.
            if let Some(request) = &attempts.request
                && request.at <= cutoff
            {
                attempts.request = None;
            }
        }
        let dropped = before - count(&attempts);
        if dropped > 0 {
            out.push((key, attempts, dropped));
        }
    }
    Ok(out)
}

/// Annotations and attempts older than `cutoff` or of deleted cases.
pub fn expired(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize, ApiError> {
    let annotations: usize = stale(tx, cutoff)?.iter().map(|(_, _, n)| n).sum();
    let attempts: usize = stale_attempts(tx, cutoff)?.iter().map(|(_, _, n)| n).sum();
    Ok(annotations + attempts)
}

/// Delete annotations and attempts older than `cutoff` and those of deleted
/// cases. Numbers of the remaining annotations stay unchanged.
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
    for (key, keep, dropped) in stale_attempts(tx, cutoff)? {
        if keep.request.is_none() && keep.failures.is_empty() {
            tx.delete(ATTEMPTS, &key, None)?;
        } else {
            tx.put(ATTEMPTS, &key, &keep, None)?;
        }
        total += dropped;
    }
    Ok(total)
}

#[test]
fn erasing_a_requester_fences_their_running_job_and_preserves_unrelated_attempts()
-> atoll_store::Result<()> {
    use super::{FailureReason, Request};
    use crate::jobs::JobId;
    use atoll_store::{Storage, Store};

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let now = Timestamp::now();
    let key = (NetworkId::generate(), CaseId::generate());
    let account = AccountId::generate();
    let other = AccountId::generate();
    let attempts = Attempts {
        request: Some(Request {
            job_id: JobId::generate(),
            requested_by: account.to_string(),
            at: now,
            chat: true,
        }),
        failures: [account, other]
            .map(|id| Failure {
                job_id: JobId::generate(),
                requested_by: id.to_string(),
                at: now,
                reason: FailureReason::TimedOut,
            })
            .into(),
    };
    store.write(|tx| {
        tx.put(ATTEMPTS, &key, &attempts, Some(0))?;
        assert_eq!(staff_activity(tx, account, None)?.len(), 2);
        let before = now.checked_sub(std::time::Duration::from_secs(1)).unwrap();
        assert!(staff_activity(tx, account, Some(before))?.is_empty());
        assert!(staff_activity(tx, account, Some(now))?.is_empty());
        erase_staff(tx, account)?;
        erase_staff(tx, account)?;
        assert!(staff_activity(tx, account, None)?.is_empty());
        let remaining = tx.get(ATTEMPTS, &key)?.unwrap().value;
        assert!(remaining.request.is_none());
        assert_eq!(remaining.failures.len(), 1);
        assert_eq!(remaining.failures[0].requested_by, other.to_string());
        erase_staff(tx, other)?;
        assert!(tx.get(ATTEMPTS, &key)?.is_none());
        Ok(())
    })
}
