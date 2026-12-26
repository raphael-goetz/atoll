//! Retention and erasure for appeals (ADR 0013). Statements and responses
//! are personal data of the appealing player. A pending appeal keeps its
//! record. A decided appeal goes once its decision passes the retention
//! cutoff, or on the player's erasure. A staff member's erasure replaces
//! their account in decided verdicts. A privacy hold defers both.
//! The caller supplies the clock and the cutoff.

use atoll_store::{ReadTransaction, WriteTransaction};
use atoll_types::{AccountId, ApiError, AppealId, NetworkId, Timestamp};
use serde_json::{Value, json};

use super::{APPEALS, Appeal, BY_SANCTION};
pub use crate::decisions::privacy::{ErasureAction, Protection, Subject};

/// Stable appeal key used for retention exceptions.
pub type Key = (NetworkId, AppealId);

/// Appeal records and the per-sanction index.
pub const TABLES: &[&str] = &[APPEALS.name, BY_SANCTION.name];

/// Results to record with an erasure.
#[derive(Default)]
pub struct Outcome {
    /// Pending appeals that still need the subject's data.
    pub deferred: Vec<Key>,
    /// Appeals deleted or redacted for the subject.
    pub removed: Vec<Key>,
}

fn own(network: NetworkId, appeal: &Appeal, who: Subject) -> bool {
    network == who.network && appeal.subject == who.reference
}

fn staff(appeal: &Appeal, who: Subject) -> bool {
    who.account.is_some_and(|id| {
        appeal
            .verdict
            .as_ref()
            .is_some_and(|v| v.requested_by == id || v.confirmed_by == id)
            || appeal.excluded.contains(&id)
    })
}

/// Whether any appeal names the subject.
pub fn discover(tx: &impl ReadTransaction, who: Subject) -> Result<bool, ApiError> {
    let mut found = false;
    tx.visit(APPEALS, |(network, _), row| {
        found |= own(network, &row.value, who) || staff(&row.value, who);
        Ok(())
    })?;
    Ok(found)
}

/// The player's own statements and outcomes, and a staff member's role.
pub fn export(
    tx: &impl ReadTransaction,
    who: Subject,
    cutoff: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Vec<Value>, ApiError> {
    let mut rows = vec![];
    tx.visit(APPEALS, |key, row| {
        let network = key.0;
        let appeal = row.value;
        if due(&appeal, cutoff, Protection::Ordinary) || protection(key)? == Protection::Pending {
            return Ok(());
        }
        if own(network, &appeal, who) {
            rows.push(json!({"role":"appellant","at":appeal.filed_at,
                "statement":appeal.statement,
                "outcome":appeal.verdict.as_ref().map(|v| v.outcome)}));
        } else if staff(&appeal, who) {
            rows.push(json!({"role":"staff","at":appeal.filed_at}));
        }
        Ok(())
    })?;
    Ok(rows)
}

fn delete(tx: &mut impl WriteTransaction, key: Key, version: u64) -> Result<(), ApiError> {
    let appeal = tx.get(APPEALS, &key)?.ok_or_else(super::missing)?.value;
    tx.delete(APPEALS, &key, Some(version))?;
    let index = (key.0, appeal.sanction);
    if let Some(row) = tx.get(BY_SANCTION, &index)? {
        let mut ids = row.value;
        ids.retain(|id| *id != key.1);
        if ids.is_empty() {
            tx.delete(BY_SANCTION, &index, Some(row.version))?;
        } else {
            tx.put(BY_SANCTION, &index, &ids, Some(row.version))?;
        }
    }
    Ok(())
}

/// Delete the subject's decided appeals and replace their staff identity in
/// other decided appeals. Pending appeals are deferred unless held.
pub fn erase(
    tx: &mut impl WriteTransaction,
    who: Subject,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Outcome, ApiError> {
    erase_with(tx, who, protection, |_, action| Ok(action))
}

/// Erase using the recorded action when restoring an earlier snapshot.
pub fn erase_with(
    tx: &mut impl WriteTransaction,
    who: Subject,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
    decide: impl Fn(Key, ErasureAction) -> Result<ErasureAction, ApiError>,
) -> Result<Outcome, ApiError> {
    let mut outcome = Outcome::default();
    let mut touched = vec![];
    tx.visit(APPEALS, |key, row| {
        if own(key.0, &row.value, who) || staff(&row.value, who) {
            touched.push(key);
        }
        Ok(())
    })?;
    for key in touched {
        let row = tx.get(APPEALS, &key)?.ok_or_else(super::missing)?;
        let disposition = protection(key)?;
        let held = disposition == Protection::Held;
        let proposed = if held || row.value.verdict.is_none() {
            ErasureAction::Keep
        } else if disposition == Protection::Pending || own(key.0, &row.value, who) {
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
            delete(tx, key, row.version)?;
        } else {
            let mut appeal = row.value;
            let replacement = AccountId::generate();
            if let Some(verdict) = &mut appeal.verdict {
                for party in [&mut verdict.requested_by, &mut verdict.confirmed_by] {
                    if who.account == Some(*party) {
                        *party = replacement;
                    }
                }
            }
            for party in &mut appeal.excluded {
                if who.account == Some(*party) {
                    *party = replacement;
                }
            }
            tx.put(APPEALS, &key, &appeal, Some(row.version))?;
        }
        outcome.removed.push(key);
    }
    Ok(outcome)
}

fn due(appeal: &Appeal, cutoff: atoll_types::Timestamp, protection: Protection) -> bool {
    let Some(verdict) = &appeal.verdict else {
        return false;
    };
    match protection {
        Protection::Held => false,
        Protection::Pending => true,
        Protection::Ordinary => verdict.decided_at <= cutoff,
    }
}

/// Count appeals selected by the same predicate as [retain].
pub fn preview(
    tx: &impl ReadTransaction,
    cutoff: atoll_types::Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<usize, ApiError> {
    let mut count = 0;
    tx.visit(APPEALS, |key, row| {
        count += usize::from(due(&row.value, cutoff, protection(key)?));
        Ok(())
    })?;
    Ok(count)
}

/// Delete appeals decided at or before `cutoff`, or whose hold was released.
pub fn retain(
    tx: &mut impl WriteTransaction,
    cutoff: atoll_types::Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Vec<Key>, ApiError> {
    let mut work = vec![];
    tx.visit(APPEALS, |key, row| {
        if due(&row.value, cutoff, protection(key)?) {
            work.push((key, row.version));
        }
        Ok(())
    })?;
    for (key, version) in &work {
        delete(tx, *key, *version)?;
    }
    Ok(work.into_iter().map(|(key, _)| key).collect())
}
