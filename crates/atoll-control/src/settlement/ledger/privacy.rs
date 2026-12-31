//! Player privacy for balances and movement history. The delivery receipt
//! and the spent movement key survive erasure without account identities.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow,
};

use atoll_store::{BlobId, ReadTransaction, Result, WriteTransaction, WriteTx};
use atoll_types::NetworkId;
use serde_json::{Value, json};

use super::{BALANCES, MOVEMENTS, Movement, Owner, PAYMENTS, REVERSALS, payments};

/// Tables covered by the ledger privacy source.
pub const TABLES: &[&str] = &[BALANCES.name, MOVEMENTS.name, REVERSALS.name, PAYMENTS.name];

/// Every movement endpoint has a balance, even after spending the last unit.
/// Erasure removes the balance and its endpoint references together.
pub fn discover(tx: &impl ReadTransaction, network: NetworkId, player: &str) -> Result<bool> {
    let owner = Owner::Player(player.into());
    let mut found = false;
    tx.visit_group_from(BALANCES, &network, None, |account, _| {
        if account.owner == owner {
            found = true;
            return Ok(ControlFlow::Break(()));
        }
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(found)
}

/// Return the player's balances and unexpired activity. Omit the other side,
/// internal record keys, movement names, receipts and enrolment identities.
pub fn export(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: &str,
    cutoff_ms: u64,
) -> Result<Vec<Value>> {
    let owner = Owner::Player(player.into());
    let mut rows = Vec::new();
    tx.visit_group(BALANCES, &network, |account, row| {
        if account.owner == owner {
            rows.push(json!({"currency":account.currency, "balance":row.value}));
        }
        Ok(())
    })?;
    tx.visit_group(MOVEMENTS, &network, |_, row| {
        let Some(m) = row.value.filter(|m| m.at_ms > cutoff_ms) else {
            return Ok(());
        };
        let direction = if m.from.as_ref() == Some(&owner) {
            "debit"
        } else if m.to.as_ref() == Some(&owner) {
            "credit"
        } else {
            return Ok(());
        };
        rows.push(json!({
            "kind":m.kind, "part":m.part, "at_ms":m.at_ms,
            "currency":m.currency, "amount":m.amount, "direction":direction,
        }));
        Ok(())
    })?;
    Ok(rows)
}

/// Remove player accounts and their references. Keep the other party's
/// history, but close the reversal window so an account cannot reappear.
pub fn erase(tx: &mut WriteTx, network: NetworkId, player: &str) -> Result<()> {
    erase_matching(
        tx,
        network,
        |owner| matches!(owner, Owner::Player(id) if id == player),
    )
}

/// Apply the same erasure to all record accounts selected by the owner of the
/// records. One pass over the network covers the whole set of selected keys.
pub fn erase_records(
    tx: &mut WriteTx,
    network: NetworkId,
    records: &BTreeSet<String>,
) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    erase_matching(
        tx,
        network,
        |owner| matches!(owner, Owner::Record(id) if records.contains(id)),
    )
}

fn erase_matching(
    tx: &mut WriteTx,
    network: NetworkId,
    matches: impl Fn(&Owner) -> bool,
) -> Result<()> {
    let mut accounts = Vec::new();
    tx.visit_group(BALANCES, &network, |account, row| {
        if matches(&account.owner) {
            accounts.push((account, row.version));
        }
        Ok(())
    })?;
    if accounts.is_empty() {
        return Ok(());
    }
    for (account, version) in accounts {
        tx.delete(BALANCES, &(network, account), Some(version))?;
    }
    let mut changed = Vec::new();
    let mut gone = Gone::new();
    tx.visit_group(MOVEMENTS, &network, |receipt, row| {
        if let Some(mut m) = row.value {
            let from = m.from.as_ref().is_some_and(&matches);
            let to = m.to.as_ref().is_some_and(&matches);
            if from || to {
                if from {
                    m.from = None;
                }
                if to {
                    m.to = None;
                }
                let keep = m.from.is_some() || m.to.is_some();
                if !keep {
                    *gone.entry((network, m.part.clone())).or_default() += 1;
                }
                changed.push((receipt, row.version, keep.then_some(m)));
            }
        }
        Ok(())
    })?;
    for (receipt, version, movement) in changed {
        let key = (network, receipt);
        tx.put(MOVEMENTS, &key, &movement, Some(version))?;
        tx.delete(REVERSALS, &key, None)?;
    }
    forget(tx, gone)
}

// Movements that lose their details, by part.
type Gone = BTreeMap<(NetworkId, String), u64>;

fn forget(tx: &mut WriteTx, gone: Gone) -> Result<()> {
    for (key, count) in gone {
        let left = payments(tx, key.0, &key.1)?.saturating_sub(count);
        if left == 0 {
            tx.delete(PAYMENTS, &key, None)?;
        } else {
            tx.put(PAYMENTS, &key, &left, None)?;
        }
    }
    Ok(())
}

fn due(
    tx: &impl ReadTransaction,
    cutoff_ms: u64,
    mut visit: impl FnMut((NetworkId, BlobId), u64, Movement),
) -> Result<()> {
    tx.visit(MOVEMENTS, |key, row| {
        if let Some(movement) = row.value.filter(|m| m.at_ms <= cutoff_ms) {
            visit(key, row.version, movement);
        }
        Ok(())
    })
}

/// Count movement details eligible for pruning, across networks.
pub fn expired(tx: &impl ReadTransaction, cutoff_ms: u64) -> Result<usize> {
    let mut count = 0;
    due(tx, cutoff_ms, |_, _, _| count += 1)?;
    Ok(count)
}

/// Replace expired history with spent receipt keys. A live balance does
/// not expire just because its last payment is old.
pub fn retain(tx: &mut WriteTx, cutoff_ms: u64) -> Result<usize> {
    let mut keys = Vec::new();
    let mut gone = Gone::new();
    due(tx, cutoff_ms, |key, version, movement| {
        *gone.entry((key.0, movement.part)).or_default() += 1;
        keys.push((key, version));
    })?;
    for (key, version) in &keys {
        tx.put(MOVEMENTS, key, &None, Some(*version))?;
        tx.delete(REVERSALS, key, None)?;
    }
    forget(tx, gone)?;
    Ok(keys.len())
}
