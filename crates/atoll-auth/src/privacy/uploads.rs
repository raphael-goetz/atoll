//! Pending file transfers are bound to an installation account.

use atoll_ops::uploads::privacy as owner;
use serde_json::Value;

use super::{Source, handlers::project_rows};

pub(super) fn source() -> Source {
    Source {
        name: "uploads",
        tables: owner::TABLES,
        discover: |tx, who| match who.account {
            Some(id) => owner::discover(tx, id),
            None => Ok(false),
        },
        export: |tx, who, limits| {
            let Some(id) = who.account else {
                return Ok(None);
            };
            let rows = owner::export(tx, id, limits.now)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["kind", "created", "expires", "bytes"]),
        erase: |tx, who, _, _| {
            if let Some(id) = who.account {
                owner::erase(tx, id)?;
            }
            Ok(())
        },
        preview: |tx, limits| owner::expired(tx, limits.now),
        retain: |tx, limits| owner::retain(tx, limits.now),
    }
}
