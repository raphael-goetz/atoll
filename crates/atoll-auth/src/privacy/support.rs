//! Apply independent lifetimes to support conversations, messages and notes.

use atoll_moderation::support::privacy::{self as owner, Key, Protection};
use atoll_types::ApiError;
use serde_json::Value;

use super::{Disposition, Retention, Source, Target, handlers::project_rows};

const NAME: &str = "support";

fn subject(who: Target) -> owner::Subject {
    owner::Subject {
        network: who.subject.network,
        player: who.subject.player,
        reference: who.reference,
        account: who.account,
    }
}

fn protection(limits: &Retention, key: Key) -> Result<Protection, ApiError> {
    Ok(match limits.disposition(NAME, &key)? {
        Disposition::Ordinary => Protection::Ordinary,
        Disposition::Protected => Protection::Held,
        Disposition::Purge => Protection::Pending,
    })
}

fn cutoffs(limits: &Retention) -> Result<owner::Cutoffs, ApiError> {
    Ok(owner::Cutoffs {
        conversations: limits.cutoff(limits.policy.support)?,
        messages: limits.cutoff(limits.policy.messages)?,
        notes: limits.cutoff(limits.policy.staff_notes)?,
    })
}

pub(super) fn source() -> Source {
    Source {
        name: NAME,
        tables: owner::TABLES,
        discover: |tx, who| owner::discover(tx, subject(who)),
        export: |tx, who, limits| {
            let rows = owner::export(tx, subject(who), cutoffs(limits)?, |key| {
                protection(limits, key)
            })?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["role", "at", "ended_at", "messages"]),
        erase: |tx, who, limits, _| {
            let done = owner::erase(tx, subject(who), limits.now, |key| protection(limits, key))?;
            for key in done {
                limits.complete(tx, NAME, &key)?;
            }
            Ok(())
        },
        preview: |tx, limits| owner::preview(tx, cutoffs(limits)?, |key| protection(limits, key)),
        retain: |tx, limits| {
            let affected = owner::retain(tx, limits.now, cutoffs(limits)?, |key| {
                protection(limits, key)
            })?;
            for key in &affected {
                limits.complete(tx, NAME, key)?;
            }
            Ok(affected.len())
        },
    }
}
