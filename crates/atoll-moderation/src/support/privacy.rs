//! Retention and erasure for support conversations (ADR 0013).
//!
//! A conversation expires from its end or, if still open, its last change.
//! Messages and notes also have their own limits from the time of writing.
//! The player's erasure removes the conversation in any state.
//! A staff member's erasure replaces their account and releases what they
//! own. A privacy hold defers all of this.

use std::collections::BTreeSet;

use atoll_store::{ReadTransaction, WriteTransaction};
use atoll_types::{AccountId, ApiError, NetworkId, OperationId, TicketId, Timestamp};
use serde_json::{Value, json};

use super::{
    Action, Author, COUNTERS, CURRENT, KEYS, MESSAGES, NOTES, PENDING, QUOTA, TICKETS, Ticket,
    WAITING, WINDOW, advance, announce, delete, load, range, save, staff_message,
};
pub use crate::decisions::privacy::{Protection, Subject};

/// Stable conversation key used for retention exceptions.
pub type Key = (NetworkId, TicketId);

/// Records at or before these instants have expired.
#[derive(Clone, Copy)]
pub struct Cutoffs {
    /// Ended or inactive conversations.
    pub conversations: Timestamp,
    /// Player messages and staff replies.
    pub messages: Timestamp,
    /// Private staff notes.
    pub notes: Timestamp,
}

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
fn find(
    tx: &impl ReadTransaction,
    who: Subject,
    cutoffs: Option<Cutoffs>,
) -> Result<(Vec<Key>, Vec<Key>), ApiError> {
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
            if row.value.from == Author::Staff(account)
                && cutoffs.is_none_or(|c| row.value.at > c.messages)
            {
                staff.push(key);
            }
            Ok(())
        })?;
        tx.visit(NOTES, |(key, _), row| {
            if row.value.by == account && cutoffs.is_none_or(|c| row.value.at > c.notes) {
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
    let (own, staff) = find(tx, who, None)?;
    Ok(!own.is_empty()
        || !staff.is_empty()
        || tx.get(QUOTA, &(who.network, who.reference))?.is_some())
}

/// Include the player's own messages and the staff member's role in other
/// conversations. Replies and notes can name other people.
pub fn export(
    tx: &impl ReadTransaction,
    who: Subject,
    cutoffs: Cutoffs,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Vec<Value>, ApiError> {
    let (own, staff) = find(tx, who, Some(cutoffs))?;
    let mut rows = vec![];
    for key in own {
        let ticket = load(tx, key)?.value;
        if expired(&ticket, cutoffs) || protection(key)? == Protection::Pending {
            continue;
        }
        let messages: Vec<_> = range(tx, key, 0, ticket.last)?
            .into_iter()
            .filter(|(_, message)| message.at > cutoffs.messages && message.from == Author::Player)
            .map(|(_, message)| json!({"at":message.at, "body":message.body}))
            .collect();
        rows.push(json!({"role":"player","at":ticket.opened_at,
            "ended_at":ticket.ended_at,
            "messages":messages}));
    }
    for key in staff {
        let ticket = load(tx, key)?.value;
        if !expired(&ticket, cutoffs) && protection(key)? != Protection::Pending {
            rows.push(json!({"role":"staff","at":ticket.opened_at}));
        }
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
            // Erasure is not new activity in the player's conversation.
            ticket.updated_at = before.value.updated_at;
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
        note.body.clear();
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
    let (own, staff) = find(tx, who, None)?;
    let mut done = vec![];
    for key in own {
        if protection(key)? != Protection::Held {
            delete(tx, key)?;
            done.push(key);
        }
    }
    if let Some(account) = who.account {
        for key in staff {
            match protection(key)? {
                Protection::Held => continue,
                Protection::Pending => delete(tx, key)?,
                Protection::Ordinary => replace(tx, key, account, now)?,
            }
            done.push(key);
        }
    }
    tx.delete(QUOTA, &(who.network, who.reference), None)?;
    Ok(done)
}

fn expired(ticket: &Ticket, cutoffs: Cutoffs) -> bool {
    ticket.ended_at.unwrap_or(ticket.updated_at) <= cutoffs.conversations
}

#[derive(Default)]
struct Work {
    delete: BTreeSet<Key>,
    changed: BTreeSet<Key>,
    messages: Vec<(Key, u64)>,
    notes: Vec<(Key, OperationId)>,
}

fn due(
    tx: &impl ReadTransaction,
    cutoffs: Cutoffs,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Work, ApiError> {
    let mut work = Work::default();
    let mut held = BTreeSet::new();
    tx.visit(TICKETS, |key, row| {
        match protection(key)? {
            Protection::Held => {
                held.insert(key);
            }
            Protection::Ordinary if !expired(&row.value, cutoffs) => {}
            Protection::Pending | Protection::Ordinary => {
                work.delete.insert(key);
            }
        }
        Ok(())
    })?;
    tx.visit(MESSAGES, |(key, seq), row| {
        if row.value.at <= cutoffs.messages
            && !row.value.body.is_empty()
            && !held.contains(&key)
            && !work.delete.contains(&key)
        {
            work.messages.push((key, seq));
            work.changed.insert(key);
        }
        Ok(())
    })?;
    tx.visit(NOTES, |(key, id), row| {
        if row.value.at <= cutoffs.notes
            && !row.value.body.is_empty()
            && !held.contains(&key)
            && !work.delete.contains(&key)
        {
            work.notes.push((key, id));
            work.changed.insert(key);
        }
        Ok(())
    })?;
    Ok(work)
}

/// Count conversations selected by the same predicate as [retain].
pub fn preview(
    tx: &impl ReadTransaction,
    cutoffs: Cutoffs,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<usize, ApiError> {
    let work = due(tx, cutoffs, protection)?;
    Ok(work.delete.len() + work.changed.len())
}

/// Delete expired conversations. Within active ones keep empty sequence slots
/// and request keys so a retry cannot reinsert an expired message or note.
/// Return the affected conversations, including any released holds.
pub fn retain(
    tx: &mut impl WriteTransaction,
    now: Timestamp,
    cutoffs: Cutoffs,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Vec<Key>, ApiError> {
    let work = due(tx, cutoffs, protection)?;
    let mut idle = vec![];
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
    for key in &work.delete {
        delete(tx, *key)?;
    }
    for key in work.messages {
        let mut row = tx.get(MESSAGES, &key)?.ok_or_else(super::missing)?;
        row.value.body.clear();
        if matches!(row.value.from, Author::Staff(_)) {
            row.value.from = Author::Staff(AccountId::generate());
        }
        tx.put(MESSAGES, &key, &row.value, Some(row.version))?;
    }
    for key in work.notes {
        let mut row = tx.get(NOTES, &key)?.ok_or_else(super::missing)?;
        row.value.body.clear();
        row.value.by = AccountId::generate();
        tx.put(NOTES, &key, &row.value, Some(row.version))?;
    }
    for &key in &work.changed {
        let ticket = load(tx, key)?.value;
        if staff_message(tx, key, ticket.player_delivered, ticket.last)?.is_none() {
            tx.delete(PENDING, &(key.0, (ticket.player, key.1)), None)?;
        }
        announce(tx, key.0)?;
    }
    for key in idle {
        tx.delete(QUOTA, &key, None)?;
    }
    Ok(work.delete.into_iter().chain(work.changed).collect())
}
