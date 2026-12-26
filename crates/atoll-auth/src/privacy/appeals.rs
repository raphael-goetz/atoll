//! Map the appeal lifecycle to the installation's retention policy.
//! A decided appeal, with its statement and response, follows
//! `policy.audit`, counted from the decision, like the case record.

use atoll_moderation::appeals::privacy::{self as owner, Key, Protection};
use atoll_ops::privacy::Grounds;
use atoll_types::ApiError;
use serde_json::Value;

use super::{
    Disposition, Retention, Source, Target, handlers::project_rows, retention::days, unavailable,
};

pub(super) const NAME: &str = "appeals";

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

pub(super) fn source() -> Source {
    Source {
        name: NAME,
        tables: owner::TABLES,
        discover: |tx, who| owner::discover(tx, subject(who)),
        export: |tx, who, limits| {
            let rows = owner::export(
                tx,
                subject(who),
                limits.cutoff(limits.policy.audit)?,
                |key| protection(limits, key),
            )?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["role", "at", "statement", "outcome"]),
        erase: |tx, who, limits, _| {
            let outcome = owner::erase_with(
                tx,
                subject(who),
                |key| protection(limits, key),
                |key, proposed| limits.action(NAME, &key, proposed),
            )?;
            // A pending appeal still needs its statement. Review it monthly.
            for key in outcome.deferred {
                if limits.disposition(NAME, &key)? != Disposition::Ordinary {
                    continue;
                }
                let review = limits.now.checked_add(days(30)).ok_or_else(unavailable)?;
                limits.protect(tx, NAME, &key, Grounds::ActiveCase, review, None)?;
            }
            for key in outcome.removed {
                limits.complete(tx, NAME, &key)?;
            }
            Ok(())
        },
        preview: |tx, limits| {
            owner::preview(tx, limits.cutoff(limits.policy.audit)?, |key| {
                protection(limits, key)
            })
        },
        retain: |tx, limits| {
            let deleted = owner::retain(tx, limits.cutoff(limits.policy.audit)?, |key| {
                protection(limits, key)
            })?;
            for key in &deleted {
                limits.complete(tx, NAME, key)?;
            }
            Ok(deleted.len())
        },
    }
}
