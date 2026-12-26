//! Library attribution, including embedded textures and builder schematics.

use atoll_ops::assets::privacy as owner;
use serde_json::Value;

use super::{Source, Target, handlers::project_rows};

fn actors(who: Target) -> Vec<String> {
    std::iter::once(who.reference.to_string())
        .chain(who.account.map(|id| id.to_string()))
        .collect()
}

pub(super) fn source() -> Source {
    Source {
        name: "assets",
        tables: owner::TABLES,
        discover: |tx, who| owner::discover(tx, &actors(who)),
        export: |tx, who, limits| {
            let rows = owner::export(tx, &actors(who), limits.cutoff(limits.policy.audit)?)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["at", "use", "bytes"]),
        erase: |tx, who, _, _| owner::erase(tx, &actors(who)),
        preview: |tx, limits| owner::expired(tx, limits.cutoff(limits.policy.audit)?),
        retain: |tx, limits| owner::retain(tx, limits.cutoff(limits.policy.audit)?),
    }
}
