//! Webhook ownership is attribution. Authorization comes from the current
//! scope and grants. Removing an account must not drop a network subscription.

use atoll_store::{ReadTransaction, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, Timestamp};
use serde_json::{Value, json};

use super::{DELIVERIES, DESTINATIONS, DeliveryKey, PENDING, Status};

/// Delivery rows and their scheduling index share a lifetime.
pub const TABLES: &[&str] = &[DESTINATIONS.name, DELIVERIES.name, PENDING.name];

/// Find destinations created by a verified installation account.
pub fn discover(tx: &impl ReadTransaction, account: AccountId) -> Result<bool, ApiError> {
    let owner = account.to_string();
    let mut found = false;
    tx.visit(DESTINATIONS, |_, row| {
        found |= row.value.view.owner == owner;
        Ok(())
    })?;
    Ok(found)
}

/// Exclude addresses, keys, user-written labels, routing and event payloads.
pub fn export(tx: &impl ReadTransaction, account: AccountId) -> Result<Vec<Value>, ApiError> {
    let owner = account.to_string();
    let mut rows = Vec::new();
    tx.visit(DESTINATIONS, |_, row| {
        let view = row.value.view;
        if view.owner == owner {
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
        if row.value.view.owner == owner {
            row.value.view.owner = "unassigned".into();
            tx.put(DESTINATIONS, &id, &row.value, Some(row.version))?;
        }
    }
    Ok(())
}

fn due(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<Vec<(DeliveryKey, bool)>, ApiError> {
    let mut keys = Vec::new();
    tx.visit(DELIVERIES, |key, row| {
        // Preserve the lease and retry contract. An explicit replay opens
        // another cycle and moves the history deadline with it.
        if row.value.updated_at <= cutoff
            && !matches!(row.value.status, Status::InFlight | Status::Queued)
        {
            keys.push((key, row.value.status == Status::Failed));
        }
        Ok(())
    })?;
    Ok(keys)
}

/// Count terminal deliveries due for removal.
pub fn expired(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize, ApiError> {
    Ok(due(tx, cutoff)?.len())
}

/// Remove the attempts, envelope and index together. The durable intake
/// cursor prevents expired events from being delivered again.
pub fn retain(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize, ApiError> {
    let keys = due(tx, cutoff)?;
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
