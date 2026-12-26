//! Network-scoped admission and matchmaking data.

use atoll_control::admission_privacy as owner;
use atoll_store::ReadTransaction;
use atoll_types::{ApiError, Timestamp};
use serde_json::Value;

use super::{Source, Target, handlers::project_rows};

pub(super) fn erasable(tx: &impl ReadTransaction, who: Target) -> Result<(), ApiError> {
    owner::erasable(
        tx,
        who.subject.network,
        who.subject.player,
        Timestamp::now(),
    )
}

pub(super) fn source() -> Source {
    Source {
        name: "admission",
        tables: owner::TABLES,
        discover: |tx, who| owner::discover(tx, who.subject.network, who.subject.player),
        export: |tx, who, limits| {
            let rows = owner::export(tx, who.subject.network, who.subject.player, limits.now)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| {
            project_rows(
                rows,
                &[
                    "activity",
                    "status",
                    "role",
                    "arrived",
                    "expires",
                    "rank",
                    "team",
                    "rating",
                    "latency_ms",
                    "phase",
                ],
            )
        },
        erase: |tx, who, limits, _| {
            owner::erase(tx, who.subject.network, who.subject.player, limits.now)
        },
        preview: |tx, limits| owner::expired(tx, limits.now),
        retain: |tx, limits| owner::retain(tx, limits.now),
    }
}
