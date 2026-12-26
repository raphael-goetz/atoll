//! Privacy source for durable game round results.

use atoll_control::privacy::{self as rounds, Subject};
use atoll_store::ReadTransaction;
use atoll_types::ApiError;
use serde_json::Value;

use super::{Source, Target, handlers::project_rows};
use crate::players;

fn with<T>(
    tx: &impl ReadTransaction,
    who: Target,
    act: impl FnOnce(&Subject<'_>) -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let names = players::known_names(tx, who.subject)?;
    act(&Subject {
        network: who.subject.network,
        player: who.subject.player,
        names: &names,
    })
}

pub(super) fn source() -> Source {
    Source {
        name: "game_results",
        tables: rounds::TABLES,
        discover: |tx, who| with(tx, who, |subject| rounds::discover(tx, subject)),
        export: |tx, who, limits| {
            let cutoff = limits.cutoff(limits.policy.game_results)?;
            let rows = with(tx, who, |subject| rounds::export(tx, subject, cutoff))?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| {
            project_rows(
                rows,
                &[
                    "game",
                    "version",
                    "recorded_at",
                    "outcome",
                    "named_winner",
                    "rank",
                    "score",
                    "stats",
                ],
            )
        },
        erase: |tx, who, limits, _| {
            if limits.account_only() {
                return Ok(());
            }
            let names = players::known_names(tx, who.subject)?;
            rounds::erase(
                tx,
                &Subject {
                    network: who.subject.network,
                    player: who.subject.player,
                    names: &names,
                },
                limits.now,
            )
        },
        preview: |tx, limits| rounds::expired(tx, limits.cutoff(limits.policy.game_results)?),
        retain: |tx, limits| rounds::retain(tx, limits.cutoff(limits.policy.game_results)?),
    }
}
