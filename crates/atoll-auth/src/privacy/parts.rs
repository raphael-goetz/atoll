//! Network services use opaque player references. Erasure of a linked staff
//! account alone must never remove an unrelated player's data after restore.

use atoll_control::settlement::{clock, ledger::privacy as money, receipts, records};
use atoll_types::ApiError;
use serde_json::{Value, json};

use super::{Retention, Source, handlers::project_rows, unavailable};

pub(super) fn alarms() -> Source {
    Source {
        name: "part_alarms",
        tables: clock::TABLES,
        discover: |tx, who| {
            Ok(clock::alarms_for_player(tx, who.subject.network, who.reference)? > 0)
        },
        export: |tx, who, _| {
            let count = clock::alarms_for_player(tx, who.subject.network, who.reference)?;
            Ok((count > 0).then_some(Value::from(count)))
        },
        // Alarm names and bodies can both include other players.
        redact: |_, count| Ok(json!({"pending": count.as_u64().ok_or_else(unavailable)?})),
        erase: |tx, who, limits, _| {
            if !limits.account_only() {
                clock::erase_player(tx, who.subject.network, who.reference)?;
            }
            Ok(())
        },
        // The clock stores only outstanding work. A past deadline means
        // delivery is due. Cancellation or acknowledgement removes the row.
        preview: |_, _| Ok(0),
        retain: |_, _| Ok(0),
    }
}

pub(super) fn deliveries() -> Source {
    Source {
        name: "part_receipts",
        tables: receipts::TABLES,
        discover: |tx, who| Ok(receipts::discover(tx, who.subject.network, who.reference)?),
        export: |tx, who, limits| {
            let rows = receipts::export(
                tx,
                who.subject.network,
                who.reference,
                limits.cutoff(limits.policy.history)?,
            )?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["consumer", "at"]),
        erase: |tx, who, limits, _| {
            if !limits.account_only() {
                receipts::erase(tx, who.subject.network, who.reference)?;
            }
            Ok(())
        },
        preview: |tx, limits| {
            Ok(receipts::expired(
                tx,
                limits.cutoff(limits.policy.history)?,
            )?)
        },
        retain: |tx, limits| Ok(receipts::retain(tx, limits.cutoff(limits.policy.history)?)?),
    }
}

pub(super) fn state() -> Source {
    Source {
        name: "part_records",
        tables: records::TABLES,
        discover: |tx, who| Ok(records::discover(tx, who.subject.network, who.reference)?),
        export: |tx, who, limits| {
            let rows = records::export(tx, who.subject.network, who.reference, limits.now)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        // The owner resolves marked fields on this snapshot, including
        // shared records whose key and value must stay out of the archive.
        redact: |_, rows| {
            project_rows(
                rows,
                &["part", "state", "key", "schema", "value", "changed_at"],
            )
        },
        erase: |tx, who, limits, _| {
            if !limits.account_only() {
                records::erase(tx, who.subject.network, who.reference)?;
            }
            Ok(())
        },
        preview: |tx, limits| Ok(records::expired(tx, limits.now)?),
        retain: |tx, limits| Ok(records::retain(tx, limits.now)?),
    }
}

// Balances are live state. Movement history follows the network history
// policy, including the exact cutoff, at the clock resolution of the ledger.
fn history_ms(limits: &Retention) -> Result<u64, ApiError> {
    let cutoff = limits.cutoff(limits.policy.history)?;
    u64::try_from(cutoff.into_jiff().as_millisecond()).map_err(|_| unavailable())
}

pub(super) fn ledger() -> Source {
    Source {
        name: "part_ledger",
        tables: money::TABLES,
        discover: |tx, who| {
            Ok(money::discover(
                tx,
                who.subject.network,
                &who.reference.to_string(),
            )?)
        },
        export: |tx, who, limits| {
            let rows = money::export(
                tx,
                who.subject.network,
                &who.reference.to_string(),
                history_ms(limits)?,
            )?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| {
            project_rows(
                rows,
                &[
                    "currency",
                    "balance",
                    "amount",
                    "direction",
                    "at_ms",
                    "part",
                    "kind",
                ],
            )
        },
        erase: |tx, who, limits, _| {
            if !limits.account_only() {
                money::erase(tx, who.subject.network, &who.reference.to_string())?;
            }
            Ok(())
        },
        preview: |tx, limits| Ok(money::expired(tx, history_ms(limits)?)?),
        retain: |tx, limits| Ok(money::retain(tx, history_ms(limits)?)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        players::Subject,
        privacy::{Target, retention::days},
    };
    use atoll_control::settlement::ledger::Ledger;
    use atoll_store::{Storage, Store};
    use atoll_types::{NetworkId, PlayerId, Timestamp, players::PlayerRef};
    use std::time::Duration;

    #[test]
    fn ledger_history_expires_without_spending_the_balance() -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let who = Target {
            subject: Subject {
                network,
                player: PlayerId(Default::default()),
            },
            reference: PlayerRef::generate(),
            account: None,
        };
        let source = ledger();
        let at: Timestamp = "2026-03-01T12:00:00Z".parse().unwrap();
        let cutoff = at.checked_add(days(1)).unwrap();
        let before = cutoff.checked_sub(Duration::from_millis(1)).unwrap();
        store.write(|tx| {
            let reward = serde_json::from_value(json!({
                "grants": [{"kind":"currency", "currency":"test:tokens", "amount":4}]
            }))?;
            let ms = u64::try_from(at.into_jiff().as_millisecond()).unwrap();
            Ledger::new(network, "test.part", 10, ms).pay(
                tx,
                "member",
                "completion",
                &who.reference.to_string(),
                &reward,
            )?;
            Ok(())
        })?;
        let check = |now, due| {
            store.read(|tx| {
                let mut limits = Retention::load(tx, now)?;
                limits.policy.history = 1;
                let rows = (source.export)(tx, who, &limits)?.unwrap();
                let rows = (source.redact)(who, rows)?;
                let rows = rows.as_array().unwrap();
                assert!(rows.iter().any(|row| row["balance"] == 4));
                assert_eq!(rows.iter().any(|row| row["amount"] == 4), now < cutoff);
                assert_eq!((source.preview)(tx, &limits)?, due);
                Ok(())
            })
        };
        check(before, 0)?;
        check(cutoff, 1)?;
        store.write(|tx| {
            let mut limits = Retention::load(tx, cutoff)?;
            limits.policy.history = 1;
            assert_eq!((source.retain)(tx, &limits)?, 1);
            Ok(())
        })?;
        check(cutoff, 0)
    }
}
