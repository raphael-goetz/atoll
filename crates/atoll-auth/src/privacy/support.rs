//! Map support conversations to the installation's privacy handlers. An ended
//! conversation is deleted 180 days after it ended, whatever the policy says
//! about cases. Staff notes go with it.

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

pub(super) fn source() -> Source {
    Source {
        name: NAME,
        tables: owner::TABLES,
        discover: |tx, who| owner::discover(tx, subject(who)),
        export: |tx, who, _| {
            let rows = owner::export(tx, subject(who))?;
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
        preview: |tx, limits| owner::preview(tx, limits.now, |key| protection(limits, key)),
        retain: |tx, limits| {
            let deleted = owner::retain(tx, limits.now, |key| protection(limits, key))?;
            for key in &deleted {
                limits.complete(tx, NAME, key)?;
            }
            Ok(deleted.len())
        },
    }
}
