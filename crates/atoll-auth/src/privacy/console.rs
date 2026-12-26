//! Console bodies must be matched before the player profile is removed.

use atoll_control::console_privacy::{self as owner, Subject};
use serde_json::Value;

use super::{Source, Target, handlers::project_rows};
use crate::players;

pub(super) fn subject(who: Target, names: &[String]) -> Subject<'_> {
    Subject {
        network: who.subject.network,
        player: who.subject.player,
        reference: who.reference,
        account: who.account,
        names,
    }
}

pub(super) fn source() -> Source {
    Source {
        name: "console",
        tables: owner::TABLES,
        discover: |tx, who| {
            let names = players::known_names(tx, who.subject)?;
            owner::discover(tx, &subject(who, &names))
        },
        export: |tx, who, limits| {
            let names = players::known_names(tx, who.subject)?;
            let rows = owner::export(tx, &subject(who, &names), limits.now)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["accepted_at"]),
        erase: |tx, who, _, _| {
            let names = players::known_names(tx, who.subject)?;
            owner::erase(tx, &subject(who, &names))
        },
        preview: |tx, limits| owner::expired(tx, limits.now),
        retain: |tx, limits| owner::retain(tx, limits.now),
    }
}
