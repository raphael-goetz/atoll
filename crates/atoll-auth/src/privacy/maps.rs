//! Map review and access metadata owned by the map store.

use atoll_ops::privacy::maps;
use atoll_store::ReadTransaction;
use atoll_types::ApiError;
use serde_json::Value;

use super::{Retention, Source, Target, handlers::project_rows};

fn actors(who: Target) -> Vec<String> {
    std::iter::once(who.reference.to_string())
        .chain(who.account.map(|id| id.to_string()))
        .collect()
}

fn cutoffs(limits: &Retention) -> Result<maps::Cutoffs, ApiError> {
    Ok(maps::Cutoffs {
        notes: limits.cutoff(limits.policy.staff_notes)?,
        audit: limits.cutoff(limits.policy.audit)?,
    })
}

pub(super) fn erasable(tx: &impl ReadTransaction, who: Target) -> Result<(), ApiError> {
    maps::erasable(tx, &actors(who))
}

pub(super) fn source() -> Source {
    Source {
        name: "maps",
        tables: maps::TABLES,
        discover: |tx, who| maps::discover(tx, &actors(who)),
        export: |tx, who, limits| {
            let rows = maps::export(tx, &actors(who), cutoffs(limits)?)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["activity", "at", "actions"]),
        erase: |tx, who, _, _| maps::erase(tx, &actors(who)),
        preview: |tx, limits| maps::expired(tx, cutoffs(limits)?),
        retain: |tx, limits| maps::retain(tx, cutoffs(limits)?),
    }
}
