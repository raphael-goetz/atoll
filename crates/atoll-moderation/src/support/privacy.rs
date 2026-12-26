//! Retention and erasure for support conversations (ADR 0013).
//!
//! A conversation goes [KEEP] after it ended, or after its last change if it
//! never ended, with its messages and notes. The player's erasure removes it
//! in any state. Notes follow the rule
//! of case notes: they go with the record, and an export never contains them.
//! A staff member's erasure replaces their account and releases what they
//! own. A privacy hold defers all of this.

use atoll_store::{ReadTransaction, WriteTransaction};
use atoll_types::{AccountId, ApiError, NetworkId, TicketId, Timestamp};
use serde_json::{Value, json};

use super::{
    Action, Author, COUNTERS, CURRENT, KEEP, KEYS, MESSAGES, NOTES, PENDING, QUOTA, TICKETS,
    Ticket, WAITING, WINDOW, advance, delete, load, range, save, shown,
};
pub use crate::decisions::privacy::{Protection, Subject};

/// Stable conversation key used for retention exceptions.
pub type Key = (NetworkId, TicketId);

/// Every support table.
pub const TABLES: &[&str] = &[
    TICKETS.name,
    CURRENT.name,
    MESSAGES.name,
    KEYS.name,
    NOTES.name,
    PENDING.name,
    WAITING.name,
    QUOTA.name,
    COUNTERS.name,
];

// Conversations of the player, and those in which the staff account appears.
fn find(tx: &impl ReadTransaction, who: Subject) -> Result<(Vec<Key>, Vec<Key>), ApiError> {
    let (mut own, mut staff) = (vec![], vec![]);
    tx.visit(TICKETS, |key: Key, row| {
        let ticket: Ticket = row.value;
        if key.0 == who.network && ticket.player == who.reference {
            own.push(key);
        } else if who.account.is_some()
            && (ticket.assignee == who.account
                || ticket
                    .history
                    .iter()
                    .any(|c| c.by == who.account || c.assignee == who.account))
        {
            staff.push(key);
        }
        Ok(())
    })?;
    if let Some(account) = who.account {
        tx.visit(MESSAGES, |(key, _): (Key, u64), row| {
            if row.value.from == Author::Staff(account) {
                staff.push(key);
            }
            Ok(())
        })?;
        tx.visit(NOTES, |(key, _), row| {
            if row.value.by == account {
                staff.push(key);
            }
            Ok(())
        })?;
    }
    staff.sort_unstable();
    staff.dedup();
    staff.retain(|key| !own.contains(key));
    Ok((own, staff))
}

/// Whether any conversation names the subject.
pub fn discover(tx: &impl ReadTransaction, who: Subject) -> Result<bool, ApiError> {
    let (own, staff) = find(tx, who)?;
    Ok(!own.is_empty() || !staff.is_empty())
}

/// The player's own conversations as the player saw them, and a staff
/// member's role in others.
pub fn export(tx: &impl ReadTransaction, who: Subject) -> Result<Vec<Value>, ApiError> {
    let (own, staff) = find(tx, who)?;
    let mut rows = vec![];
    for key in own {
        let ticket = load(tx, key)?.value;
        rows.push(json!({"role":"player","at":ticket.opened_at,
            "ended_at":ticket.ended_at,
            "messages":shown(range(tx, key, 0, ticket.last)?)}));
    }
    for key in staff {
        rows.push(json!({"role":"staff","at":load(tx, key)?.value.opened_at}));
    }
    Ok(rows)
}

fn replace(
    tx: &mut impl WriteTransaction,
    key: Key,
    account: AccountId,
    now: Timestamp,
) -> Result<(), ApiError> {
    let before = load(tx, key)?;
    let mut ticket = before.value.clone();
    let replacement = AccountId::generate();
    if ticket.assignee == Some(account) {
        if ticket.state.owned() {
            advance(&mut ticket, Action::Release, None, None, now)?;
        } else {
            // The player's next message makes it unassigned.
            ticket.assignee = None;
        }
    }
    for change in &mut ticket.history {
        for party in [&mut change.by, &mut change.assignee] {
            if *party == Some(account) {
                *party = Some(replacement);
            }
        }
    }
    save(tx, key.0, Some(&before), &ticket)?;
    for (seq, mut message) in range(tx, key, 0, ticket.last)? {
        if message.from == Author::Staff(account) {
            message.from = Author::Staff(replacement);
            tx.put(MESSAGES, &(key, seq), &message, None)?;
        }
    }
    let mut notes = vec![];
    tx.visit_group(NOTES, &key, |id, row| {
        if row.value.by == account {
            notes.push((id, row.value));
        }
        Ok(())
    })?;
    for (id, mut note) in notes {
        note.by = replacement;
        tx.put(NOTES, &(key, id), &note, None)?;
    }
    Ok(())
}

/// Delete the player's conversations and replace the staff account in
/// others. Returns the conversations it changed.
pub fn erase(
    tx: &mut impl WriteTransaction,
    who: Subject,
    now: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Vec<Key>, ApiError> {
    let (own, staff) = find(tx, who)?;
    let mut done = vec![];
    for key in own {
        if protection(key)? != Protection::Held {
            delete(tx, key)?;
            done.push(key);
        }
    }
    if let Some(account) = who.account {
        for key in staff {
            if protection(key)? != Protection::Held {
                replace(tx, key, account, now)?;
                done.push(key);
            }
        }
    }
    tx.delete(QUOTA, &(who.network, who.reference), None)?;
    Ok(done)
}

fn due(ticket: &Ticket, now: Timestamp, protection: Protection) -> bool {
    match protection {
        Protection::Held => false,
        Protection::Pending => true,
        Protection::Ordinary => now
            .duration_since(ticket.ended_at.unwrap_or(ticket.updated_at))
            .is_some_and(|age| age >= KEEP),
    }
}

/// Count conversations selected by the same predicate as [retain].
pub fn preview(
    tx: &impl ReadTransaction,
    now: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<usize, ApiError> {
    let mut count = 0;
    tx.visit(TICKETS, |key, row| {
        count += usize::from(due(&row.value, now, protection(key)?));
        Ok(())
    })?;
    Ok(count)
}

/// Delete conversations that ended or last changed [KEEP] ago, or whose hold
/// was released,
/// and message times that no longer limit anyone.
pub fn retain(
    tx: &mut impl WriteTransaction,
    now: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Vec<Key>, ApiError> {
    let (mut work, mut idle) = (vec![], vec![]);
    tx.visit(TICKETS, |key, row| {
        if due(&row.value, now, protection(key)?) {
            work.push(key);
        }
        Ok(())
    })?;
    tx.visit(QUOTA, |key, row| {
        if row
            .value
            .iter()
            .all(|at| now.duration_since(*at).is_some_and(|age| age >= WINDOW))
        {
            idle.push(key);
        }
        Ok(())
    })?;
    for key in &work {
        delete(tx, *key)?;
    }
    for key in idle {
        tx.delete(QUOTA, &key, None)?;
    }
    Ok(work)
}
