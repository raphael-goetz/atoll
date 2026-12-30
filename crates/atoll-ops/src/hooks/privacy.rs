//! Webhook ownership is attribution. Authorization comes from the current
//! scope and grants. Removing an account must not drop a network subscription.

use atoll_store::{ReadTransaction, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, Timestamp};
use serde_json::{Value, json};

use super::{DELIVERIES, DESTINATIONS, DeliveryKey, PENDING, State, Status, worker};

/// Delivery rows and their scheduling index share a lifetime.
pub const TABLES: &[&str] = &[DESTINATIONS.name, DELIVERIES.name, PENDING.name];

fn listens(dest: &super::Destination, owner: &str) -> bool {
    dest.subscriptions
        .listener
        .as_ref()
        .is_some_and(|listener| listener.subject == owner)
}

/// Find destinations created or authorized by a verified installation account.
pub fn discover(tx: &impl ReadTransaction, account: AccountId) -> Result<bool, ApiError> {
    let owner = account.to_string();
    let mut found = false;
    tx.visit(DESTINATIONS, |_, row| {
        found |= row.value.view.owner == owner || listens(&row.value, &owner);
        Ok(())
    })?;
    Ok(found)
}

/// Exclude addresses, keys, user-written labels, routing and event payloads.
pub fn export(tx: &impl ReadTransaction, account: AccountId) -> Result<Vec<Value>, ApiError> {
    let owner = account.to_string();
    let mut rows = Vec::new();
    tx.visit(DESTINATIONS, |_, row| {
        let view = &row.value.view;
        if view.owner == owner || listens(&row.value, &owner) {
            rows.push(json!({"state": view.state, "format": view.format}));
        }
        Ok(())
    })?;
    Ok(rows)
}

/// Unlink the creator without changing the configured delivery or its keys.
pub fn erase(tx: &mut WriteTx, account: AccountId) -> Result<(), ApiError> {
    let owner = account.to_string();
    for (id, mut row) in tx.scan(DESTINATIONS)? {
        let listener = listens(&row.value, &owner);
        if row.value.view.owner == owner || listener {
            if row.value.view.owner == owner {
                row.value.view.owner = "unassigned".into();
            }
            if listener {
                row.value.subscriptions.listener = None;
                if row.value.view.state == State::Active {
                    row.value.view.state = State::Paused;
                    row.value.view.pause_reason =
                        Some("Update the subscription to authorize its events again".into());
                }
            }
            tx.put(DESTINATIONS, &id, &row.value, Some(row.version))?;
        }
    }
    Ok(())
}

fn due(
    tx: &impl ReadTransaction,
    now: Timestamp,
    cutoff: Timestamp,
) -> Result<Vec<(DeliveryKey, bool)>, ApiError> {
    let mut keys = Vec::new();
    tx.visit(DELIVERIES, |key, row| {
        if row.value.updated_at > cutoff {
            return Ok(());
        }
        // The worker handles failures on active destinations. Paused and
        // disabled ones can otherwise retain pending rows forever. Wait for
        // both the 24-hour retry window and the scheduled retry or 30-second
        // lease. An explicit replay starts a fresh window.
        if matches!(row.value.status, Status::InFlight | Status::Queued)
            && (!worker::abandoned(&key, &row.value, now)
                || tx.get(PENDING, &key)?.is_none_or(|due| due.value > now)
                || tx
                    .get(DESTINATIONS, &key.0)?
                    .is_none_or(|dest| dest.value.view.state == State::Active))
        {
            return Ok(());
        }
        keys.push((key, row.value.status == Status::Failed));
        Ok(())
    })?;
    Ok(keys)
}

/// Count terminal deliveries and abandoned inactive retries due for removal.
pub fn expired(
    tx: &impl ReadTransaction,
    now: Timestamp,
    cutoff: Timestamp,
) -> Result<usize, ApiError> {
    Ok(due(tx, now, cutoff)?.len())
}

/// Remove the attempts, envelope and index together. The durable intake
/// cursor prevents expired events from being delivered again.
pub fn retain(tx: &mut WriteTx, now: Timestamp, cutoff: Timestamp) -> Result<usize, ApiError> {
    let keys = due(tx, now, cutoff)?;
    for (key, failed) in &keys {
        if *failed && let Some(mut row) = tx.get(DESTINATIONS, &key.0)? {
            let view = &mut row.value.view;
            view.failed = view.failed.saturating_sub(1);
            tx.put(DESTINATIONS, &key.0, &row.value, Some(row.version))?;
        }
        tx.delete(PENDING, key, None)?;
        tx.delete(DELIVERIES, key, None)?;
    }
    Ok(keys.len())
}
