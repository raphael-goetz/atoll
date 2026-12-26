//! Undo history of the build tools. A row names its builder by the subject ID
//! of the session: an account, or a player's reference in this network. It
//! follows `policy.history`. Erasure removes the history, not the blocks.

use atoll_store::edits as owner;
use serde_json::Value;

use super::{Source, Target, handlers::project_rows};

fn subjects(who: Target) -> Vec<String> {
    let account = who.account.map(|id| id.to_string());
    account
        .into_iter()
        .chain([who.reference.to_string()])
        .collect()
}

pub(super) fn source() -> Source {
    Source {
        name: "edits",
        tables: owner::TABLES,
        discover: |tx, who| Ok(owner::discover(tx, &subjects(who))?),
        export: |tx, who, limits| {
            let rows = owner::export(tx, &subjects(who), limits.cutoff(limits.policy.history)?)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["at", "state", "bytes"]),
        erase: |tx, who, _, _| {
            owner::erase(tx, &subjects(who))?;
            Ok(())
        },
        preview: |tx, limits| Ok(owner::expired(tx, limits.cutoff(limits.policy.history)?)?),
        retain: |tx, limits| Ok(owner::retain(tx, limits.cutoff(limits.policy.history)?)?),
    }
}
