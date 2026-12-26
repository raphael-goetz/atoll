//! Map the report and case lifecycle to the installation's retention policy.
//! Preserved snapshots follow `policy.evidence`, counted from resolution.
//! The rest of the case record follows `policy.audit`.

use atoll_moderation::cases::privacy::{self as owner, Key, Protection};
use atoll_ops::{assist, privacy::Grounds};
use atoll_types::ApiError;
use serde_json::Value;

use super::{
    Disposition, Retention, Source, Target, handlers::project_rows, retention::days, unavailable,
};

pub(super) const NAME: &str = "cases";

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
        export: |tx, who, _| {
            let rows = owner::export(tx, subject(who))?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["role", "at", "created_at", "status", "reason"]),
        erase: |tx, who, limits, _| {
            let outcome =
                owner::erase(tx, subject(who), limits.now, |key| protection(limits, key))?;
            // An unresolved case still needs its record. Review it monthly.
            for key in outcome.deferred {
                if limits.disposition(NAME, &key)? == Disposition::Protected {
                    continue;
                }
                let review = limits.now.checked_add(days(30)).ok_or_else(unavailable)?;
                limits.protect(tx, NAME, &key, Grounds::ActiveCase, review, None)?;
            }
            for key in outcome.removed {
                // A summary of the case may retell what the subject wrote.
                assist::erase_case(tx, key.0, key.1)?;
                limits.complete(tx, NAME, &key)?;
            }
            Ok(())
        },
        preview: |tx, limits| {
            owner::preview(
                tx,
                limits.now,
                limits.cutoff(limits.policy.evidence)?,
                limits.cutoff(limits.policy.audit)?,
                |key| protection(limits, key),
            )
        },
        retain: |tx, limits| {
            let swept = owner::retain(
                tx,
                limits.now,
                limits.cutoff(limits.policy.evidence)?,
                limits.cutoff(limits.policy.audit)?,
                |key| protection(limits, key),
            )?;
            for key in &swept.cases_deleted {
                limits.complete(tx, NAME, key)?;
            }
            Ok(swept.len())
        },
    }
}
