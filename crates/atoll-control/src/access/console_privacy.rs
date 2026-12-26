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

// Share the command grammar with the node spool. Unknown commands and prose
// have no reliable subject and disappear with the ordinary command TTL.
pub(crate) fn mentions(command: &str, matches: impl Fn(&str) -> bool) -> bool {
    let command = command.trim().trim_start_matches('/');
    let mut words = command.split_whitespace();
    let verb = words.next().unwrap_or_default();
    let verb = verb.strip_prefix("minecraft:").unwrap_or(verb);
    let selector = |word: &str| {
        let Some((kind, fields)) = word.strip_suffix(']').and_then(|w| w.split_once('[')) else {
            return false;
        };
        matches!(kind, "@a" | "@p" | "@s" | "@r" | "@e" | "@n")
            && fields.split(',').any(|field| {
                field
                    .strip_prefix("name=")
                    .is_some_and(|s| matches(s.trim_matches(['"', '\''])))
            })
    };
    let target = |word: &str| selector(word) || matches(word);
    match verb {
        "atoll-item-v1" => words
            .nth(3)
            .is_some_and(|id| id.parse::<PlayerId>().is_ok() && matches(id)),
        "atoll:menu" | "atoll:hud" => command
            .split_once(char::is_whitespace)
            .and_then(|(_, data)| serde_json::from_str::<Value>(data).ok())
            .is_some_and(|payload| {
                ["open", "close", "show", "clear"]
                    .iter()
                    .any(|key| payload[*key]["player"].as_str().is_some_and(&matches))
            }),
        "game" => {
            words.next() == Some("place")
                && words
                    .skip(1)
                    .any(|s| s.parse::<PlayerId>().is_ok() && matches(s))
        }
        "say" | "me" => words.any(selector),
        "give" | "kick" | "ban" | "pardon" | "op" | "deop" | "clear" | "kill" | "msg" | "w"
        | "tell" | "tellraw" | "title" | "tag" | "spawnpoint" | "enchant" | "attribute"
        | "spectate" => words.next().is_some_and(target),
        "gamemode" | "effect" | "experience" | "xp" | "advancement" | "recipe" | "whitelist" => {
            words.nth(1).is_some_and(target)
        }
        "teleport" | "tp" => words
            .take(2)
            .filter(|s| s.parse::<f64>().is_err())
            .any(target),
        "team" if words.next() == Some("join") => words.nth(1).is_some_and(target),
        "scoreboard" if words.next() == Some("players") => words.nth(1).is_some_and(target),
        _ => false,
    }
}

impl Subject<'_> {
    pub(crate) fn mentioned(&self, command: &str) -> bool {
        mentions(command, |token| {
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
            names: &["Subject".into(), "say".into(), "Stone".into(), "day".into()],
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
            "give SubjectTwo minecraft:stone".into(),
            "time set day".into(),
            "say Subject".into(),
            format!("say {}", who.reference),
            format!("say {account}"),
            "tell @a[name=sUbJeCt] private".into(),
            format!("op {}", who.player),
            format!("kick {}", who.player.0.simple()),
            format!("atoll:hud {{\"clear\":{{\"player\":\"{}\"}}}}", who.player),
            "give Subject minecraft:stone".into(),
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
            assert_eq!(entries[..6], queue[..6]);
            assert!(
                entries[6..]
                    .iter()
                    .all(|q| q.command.is_empty() && !q.deliverable(&cursor, now))
            );
            assert_eq!(entries.last().unwrap().sequence, 11);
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
            assert_eq!(expired(tx, due)?, 17);
            assert_eq!(retain(tx, due)?, 17);
            assert_eq!(retain(tx, due)?, 0);
            for key in [key, other] {
                let entries = tx.get(CONSOLE, &key)?.unwrap().value;
                assert!(entries.iter().all(|q| q.command.is_empty()));
                assert_eq!(entries.last().unwrap().sequence, 11);
            }
            Ok(())
        })
    }
}
