//! The stored history of a case's triage: annotations, failures, review
//! counts, and the export, erasure and retention of all of them.

use std::collections::BTreeSet;

use atoll_moderation::cases as case_store;
use atoll_store::{ReadTransaction, WriteTransaction, WriteTx};
use atoll_types::{ApiError, CaseId, ErrorCode, NetworkId, Timestamp, players::PlayerRef};
use serde_json::json;

use super::{ANNOTATIONS, ATTEMPTS, Annotation, Attempts, Decisions, Failure, MAX_HISTORY};
use crate::jobs;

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
        if case_store::get(tx, network, case).is_ok_and(|c| c.subject == player) {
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
) -> Result<Vec<serde_json::Value>, ApiError> {
    Ok(own_cases(tx, network, player)?
        .into_iter()
        .flat_map(|(_, history)| history)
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
        if case_store::get(tx, key.0, key.1).is_err() {
            attempts = Attempts::default();
        } else {
            attempts.failures.retain(|failure| failure.at >= cutoff);
            if let Some(request) = &attempts.request
                && request.at < cutoff
                && !jobs::active(tx, request.job_id, Timestamp::now())?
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
