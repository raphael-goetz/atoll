//! Console bodies are short-lived delivery data. Keep the sequence and time
//! after clearing a body so erasure cannot rewind a cursor or reset a rate limit.

use atoll_store::{ReadTransaction, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, NetworkId, PlayerId, Timestamp, players::PlayerRef};
use serde_json::{Value, json};

use super::{CONSOLE, Queued};

/// Queued console commands and delivery metadata.
pub const TABLES: &[&str] = &[CONSOLE.name];

/// Verified identifiers and retained names in one network.
pub struct Subject<'a> {
    /// Network of the player's profile.
    pub network: NetworkId,
    /// Game UUID, with or without hyphens in a command.
    pub player: PlayerId,
    /// Opaque network-scoped player reference.
    pub reference: PlayerRef,
    /// Installation account when confirmed.
    pub account: Option<AccountId>,
    /// Current and historical player names.
    pub names: &'a [String],
}

impl Subject<'_> {
    fn mentioned(&self, command: &str) -> bool {
        // A player can have the same name as a command. Only search arguments,
        // including quoted text and selectors such as @a[name=...].
        let Some((_, arguments)) = command.split_once(char::is_whitespace) else {
            return false;
        };
        arguments
            .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'))
            .filter(|s| !s.is_empty())
            .any(|token| {
                token.parse::<PlayerId>().is_ok_and(|id| id == self.player)
                    || token.parse::<PlayerRef>() == Ok(self.reference)
                    || self
                        .account
                        .is_some_and(|id| token.parse::<AccountId>() == Ok(id))
                    || self
                        .names
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(token))
            })
    }
}

/// Discover references even if the body is overdue for removal.
pub fn discover(tx: &impl ReadTransaction, who: &Subject<'_>) -> Result<bool, ApiError> {
    let mut found = false;
    tx.visit_group(CONSOLE, &who.network, |_, row| {
        found |= row.value.iter().any(|item| who.mentioned(&item.command));
        Ok(())
    })?;
    Ok(found)
}

/// Matching acceptance times only. Arguments may name other players or include secrets.
pub fn export(
    tx: &impl ReadTransaction,
    who: &Subject<'_>,
    now: Timestamp,
) -> Result<Vec<Value>, ApiError> {
    let mut times = Vec::new();
    tx.visit_group(CONSOLE, &who.network, |_, row| {
        for item in row.value {
            if !item.expired(now) && who.mentioned(&item.command) {
                times.push(json!({"accepted_at": item.accepted_at}));
            }
        }
        Ok(())
    })?;
    Ok(times)
}

fn clear(
    tx: &mut WriteTx,
    matches: impl Fn(NetworkId, &Queued) -> bool,
) -> Result<usize, ApiError> {
    let mut changed = Vec::new();
    let mut count = 0;
    tx.visit(CONSOLE, |key, mut row| {
        let before = count;
        for item in &mut row.value {
            if !item.command.is_empty() && matches(key.0, item) {
                item.command.clear();
                count += 1;
            }
        }
        if count > before {
            changed.push((key, row));
        }
        Ok(())
    })?;
    for (key, row) in changed {
        tx.put(CONSOLE, &key, &row.value, Some(row.version))?;
    }
    Ok(count)
}

/// Clear matching lines in the player's network, including expired bodies.
pub fn erase(tx: &mut WriteTx, who: &Subject<'_>) -> Result<(), ApiError> {
    clear(tx, |network, item| {
        network == who.network && who.mentioned(&item.command)
    })?;
    Ok(())
}

/// Count bodies which can no longer be delivered.
pub fn expired(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
    let mut count = 0;
    tx.visit(CONSOLE, |_, row| {
        count += row
            .value
            .iter()
            .filter(|item| !item.command.is_empty() && item.expired(now))
            .count();
        Ok(())
    })?;
    Ok(count)
}

/// Remove stale text even if no operator sends another command.
pub fn retain(tx: &mut WriteTx, now: Timestamp) -> Result<usize, ApiError> {
    clear(tx, |_, item| item.expired(now))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_store::{Storage, Store};
    use atoll_types::InstanceId;

    use super::*;
    use crate::{CONSOLE_TTL, ConsoleCursor};

    #[test]
    fn forgets_only_matching_arguments_without_reusing_a_sequence() -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let account = AccountId::generate();
        let who = Subject {
            network: NetworkId::generate(),
            player: PlayerId(uuid::Uuid::from_u128(123)),
            reference: PlayerRef::generate(),
            account: Some(account),
            names: &["Subject".into(), "say".into()],
        };
        let instance_id = InstanceId::generate();
        let cursor = ConsoleCursor {
            instance_id,
            generation: 1,
            after: 0,
        };
        let key = (who.network, instance_id);
        let other = (NetworkId::generate(), InstanceId::generate());
        let now = Timestamp::now();
        let due = now.checked_add(CONSOLE_TTL).unwrap();
        let commands = [
            "say unrelated".into(),
            "give SubjectTwo stone".into(),
            "tell @a[name=sUbJeCt] private".into(),
            format!("op {}", who.player),
            format!("kick {}", who.player.0.simple()),
            format!("say {}", who.reference),
            format!("say {account}"),
        ];
        let queue: Vec<_> = commands
            .into_iter()
            .enumerate()
            .map(|(i, command)| Queued {
                generation: 1,
                sequence: i as u64 + 1,
                command,
                accepted_at: now,
            })
            .collect();
        store.write(|tx| {
            tx.put(CONSOLE, &key, &queue, None)?;
            tx.put(CONSOLE, &other, &queue, None)?;
            assert!(discover(tx, &who)?);
            assert_eq!(export(tx, &who, now)?, vec![json!({"accepted_at": now}); 5]);
            assert!(export(tx, &who, due)?.is_empty());
            erase(tx, &who)?;
            erase(tx, &who)?;
            assert!(!discover(tx, &who)?);
            assert_eq!(tx.get(CONSOLE, &other)?.unwrap().value, queue);
            let entries = tx.get(CONSOLE, &key)?.unwrap().value;
            assert_eq!(entries[..2], queue[..2]);
            assert!(
                entries[2..]
                    .iter()
                    .all(|q| q.command.is_empty() && !q.deliverable(&cursor, now))
            );
            assert_eq!(entries.last().unwrap().sequence, 7);
            assert_eq!(entries.last().unwrap().accepted_at, now);
            assert!(entries[0].deliverable(&cursor, now));
            assert!(!entries[0].deliverable(&cursor, due));
            Ok(())
        })?;
        drop(store);
        let store = Store::open(dir.path())?;
        store.write(|tx| {
            let before = now
                .checked_add(CONSOLE_TTL - Duration::from_millis(1))
                .unwrap();
            assert_eq!(expired(tx, before)?, 0);
            assert_eq!(expired(tx, due)?, 9);
            assert_eq!(retain(tx, due)?, 9);
            assert_eq!(retain(tx, due)?, 0);
            for key in [key, other] {
                let entries = tx.get(CONSOLE, &key)?.unwrap().value;
                assert!(entries.iter().all(|q| q.command.is_empty()));
                assert_eq!(entries.last().unwrap().sequence, 7);
            }
            Ok(())
        })
    }
}
