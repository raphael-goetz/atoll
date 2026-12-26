//! Webhook destinations belong to the network. Only their creator field
//! links them to a person. Scheduled deliveries contain redacted references.

use atoll_ops::privacy::webhooks;
use serde_json::Value;

use super::{Source, handlers::project_rows};

pub(super) fn source() -> Source {
    Source {
        name: "webhooks",
        tables: webhooks::TABLES,
        discover: |tx, who| match who.account {
            Some(id) => webhooks::discover(tx, id),
            None => Ok(false),
        },
        export: |tx, who, _| {
            let Some(id) = who.account else {
                return Ok(None);
            };
            let rows = webhooks::export(tx, id)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["state", "format"]),
        erase: |tx, who, _, _| {
            if let Some(id) = who.account {
                webhooks::erase(tx, id)?;
            }
            Ok(())
        },
        preview: |tx, limits| {
            webhooks::expired(tx, limits.now, limits.cutoff(limits.policy.webhooks)?)
        },
        retain: |tx, limits| {
            webhooks::retain(tx, limits.now, limits.cutoff(limits.policy.webhooks)?)
        },
    }
}
