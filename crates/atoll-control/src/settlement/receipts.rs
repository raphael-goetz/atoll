//! One answer per delivery, consuming recipe and affected enrolment.
//! Keep only the opaque receipt key when privacy removes the answer.

use std::ops::ControlFlow;

use atoll_store::{BlobId, ReadTransaction, Result, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId, Timestamp, players::PlayerRef};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Answer, Caller, DeliveryRequest};

type Key = (NetworkId, BlobId);
const RECEIPTS: Table<Key, Option<Receipt>> = Table::new("parts.receipts", 1);

/// Tables covered by the part receipt privacy source.
pub const TABLES: &[&str] = &[RECEIPTS.name];

#[derive(Serialize, Deserialize)]
struct Receipt {
    fingerprint: BlobId,
    consumer: String,
    at: Timestamp,
    subject: Option<PlayerRef>,
    caller: Option<PlayerRef>,
    answer: Answer,
}

fn key(request: &DeliveryRequest) -> Result<Key> {
    // A round fans out to multiple players and entries. Neither a release
    // change nor a different active generation makes the same round new.
    let bytes = serde_json::to_vec(&(
        request.network,
        &request.consumer,
        &request.trigger.id,
        request.subject,
        request.pins.as_ref().map(|pins| pins.root.id),
    ))?;
    Ok((request.network, BlobId::digest(&bytes)))
}

/// The name of one delivery. It is opaque, so it can stay on a list when the
/// player's data is erased.
pub fn id(request: &DeliveryRequest) -> Result<BlobId> {
    Ok(key(request)?.1)
}

/// Whether this delivery is done. It stays done without its answer.
pub fn served(tx: &impl ReadTransaction, network: NetworkId, id: BlobId) -> Result<bool> {
    Ok(tx.get(RECEIPTS, &(network, id))?.is_some())
}

fn fingerprint(request: &DeliveryRequest) -> Result<BlobId> {
    let mut value = serde_json::to_value((
        &request.caller,
        &request.trigger,
        &request.arguments,
        request.pins.as_ref().map(|pins| &pins.family),
    ))?;
    value.sort_all_objects();
    Ok(BlobId::digest(&serde_json::to_vec(&value)?))
}

/// Look up the original answer after authorization. Check again in the
/// writer before applying effects, since a concurrent delivery can win.
/// A removed answer or a different request under the same ID fails closed.
pub fn replay(tx: &impl ReadTransaction, request: &DeliveryRequest) -> Result<Option<Answer>> {
    let Some(row) = tx.get(RECEIPTS, &key(request)?)? else {
        return Ok(None);
    };
    let receipt = row.value.ok_or_else(|| {
        ApiError::new(
            ErrorCode::Conflict,
            "The answer to this delivery has expired",
        )
    })?;
    if receipt.fingerprint != fingerprint(request)? {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "This delivery ID was already used with different details",
        )
        .into());
    }
    Ok(Some(receipt.answer))
}

/// Save the first accepted answer in the same writer as the changes, audit
/// and outbox. Propagate a conflict to roll back all accompanying effects.
pub fn save(
    tx: &mut WriteTx,
    request: &DeliveryRequest,
    answer: &Answer,
    at: Timestamp,
) -> Result<()> {
    let receipt = Receipt {
        fingerprint: fingerprint(request)?,
        consumer: request.consumer.clone(),
        at,
        subject: request.subject,
        caller: match &request.caller {
            Caller::Player(player) => Some(*player),
            _ => None,
        },
        answer: answer.clone(),
    };
    tx.put(RECEIPTS, &key(request)?, &Some(receipt), Some(0))?;
    Ok(())
}

impl Receipt {
    fn participant(&self, player: PlayerRef) -> bool {
        self.subject == Some(player) || self.caller == Some(player)
    }

    fn mentions(&self, player: PlayerRef, id: &str) -> bool {
        self.participant(player)
            || referenced(&self.answer.output, id)
            || self.answer.messages.iter().any(|text| text.contains(id))
    }
}

// Operation outputs can include a different player, including as a map key.
// Remove that private copy too, without exporting another person's activity.
fn referenced(value: &Value, id: &str) -> bool {
    match value {
        Value::String(text) => text.contains(id),
        Value::Array(values) => values.iter().any(|v| referenced(v, id)),
        Value::Object(fields) => fields
            .iter()
            .any(|(k, v)| k.contains(id) || referenced(v, id)),
        _ => false,
    }
}

/// Find both direct participation and references in retained answers.
pub fn discover(tx: &impl ReadTransaction, network: NetworkId, player: PlayerRef) -> Result<bool> {
    let mut found = false;
    let id = player.to_string();
    tx.visit_group_from(RECEIPTS, &network, None, |_, row| {
        found = row
            .value
            .is_some_and(|receipt| receipt.mentions(player, &id));
        Ok(if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        })
    })?;
    Ok(found)
}

/// Export only the player's own activity, without evidence or guest output.
pub fn export(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    cutoff: Timestamp,
) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    tx.visit_group(RECEIPTS, &network, |_, row| {
        if let Some(receipt) = row.value
            && receipt.at > cutoff
            && receipt.participant(player)
        {
            items.push(json!({"consumer": receipt.consumer, "at": receipt.at}));
        }
        Ok(())
    })?;
    Ok(items)
}

fn retire(tx: &mut WriteTx, keys: Vec<(Key, u64)>) -> Result<usize> {
    let count = keys.len();
    for (key, version) in keys {
        tx.put(RECEIPTS, &key, &None, Some(version))?;
    }
    Ok(count)
}

/// Discard all copies mentioning the player. A retry remains fenced.
pub fn erase(tx: &mut WriteTx, network: NetworkId, player: PlayerRef) -> Result<()> {
    let mut keys = Vec::new();
    let id = player.to_string();
    tx.visit_group(RECEIPTS, &network, |key, row| {
        if row
            .value
            .is_some_and(|receipt| receipt.mentions(player, &id))
        {
            keys.push(((network, key), row.version));
        }
        Ok(())
    })?;
    retire(tx, keys)?;
    Ok(())
}

/// Count the answers due for expiry, excluding existing tombstones.
pub fn expired(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize> {
    let mut count = 0;
    tx.visit(RECEIPTS, |_, row| {
        count += usize::from(row.value.is_some_and(|receipt| receipt.at <= cutoff));
        Ok(())
    })?;
    Ok(count)
}

/// Retire answers at or before the history cutoff.
pub fn retain(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize> {
    let mut keys = Vec::new();
    tx.visit(RECEIPTS, |key, row| {
        if row.value.is_some_and(|receipt| receipt.at <= cutoff) {
            keys.push((key, row.version));
        }
        Ok(())
    })?;
    retire(tx, keys)
}

#[cfg(test)]
mod tests {
    use std::{sync::Barrier, thread, time::Duration};

    use atoll_kraken::RevisionRef;
    use atoll_store::{Error, Storage, Store};
    use atoll_types::{ContentId, ReleaseId};

    use super::*;
    use crate::settlement::{Evidence, Pins, Trigger};

    fn request() -> DeliveryRequest {
        DeliveryRequest {
            network: NetworkId::generate(),
            generation: 1,
            consumer: "league.advance".into(),
            trigger: Trigger {
                id: "round-7".into(),
                kind: "atoll.round.confirmed".into(),
                version: 1,
                source: "arena".into(),
                occurred_at: 20,
                body: json!({"outcome": "win"}),
                proof: Some(Evidence {
                    kind: "atoll.round.result".into(),
                    version: 1,
                    body: json!({"round": 7}),
                }),
            },
            caller: Caller::Part("league.scoring".into()),
            subject: Some(PlayerRef::generate()),
            pins: Some(Pins {
                release: ReleaseId::generate(),
                root: RevisionRef {
                    id: ContentId::generate(),
                    revision: 3,
                },
                family: "league.season".into(),
            }),
            arguments: json!({"score": 5}),
        }
    }

    fn answer(score: u32) -> Answer {
        Answer {
            output: json!({"score": score}),
            messages: vec!["league.won".into()],
            movements: vec!["first-win".into()],
        }
    }

    #[test]
    fn lost_reply_survives_restart_but_a_failed_writer_leaves_no_receipt() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut call = request();
        let at = Timestamp::now();
        {
            let store = Store::open(dir.path())?;
            let failed: Result<()> = store.write(|tx| {
                save(tx, &call, &answer(4), at)?;
                tx.append("league.changed", 4)?;
                Err(Error::Io(std::io::ErrorKind::StorageFull.into()))
            });
            assert!(matches!(failed, Err(Error::Io(_))));
            assert_eq!(store.read(|tx| replay(tx, &call))?, None);
            store.write(|tx| {
                save(tx, &call, &answer(5), at)?;
                tx.append("league.changed", 5)?;
                Ok(())
            })?;
        }

        let store = Store::open(dir.path())?;
        call.generation += 1;
        let pins = call.pins.as_mut().unwrap();
        pins.release = ReleaseId::generate();
        pins.root.revision += 1;
        assert_eq!(store.read(|tx| replay(tx, &call))?, Some(answer(5)));
        let duplicate = store.write(|tx| {
            tx.append("league.changed", 6)?;
            save(tx, &call, &answer(6), at)
        });
        assert!(matches!(duplicate, Err(Error::Conflict { .. })));
        assert_eq!(store.read(|tx| tx.outbox_tail())?, 1);
        Ok(())
    }

    #[test]
    fn simultaneous_first_deliveries_return_the_same_answer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let call = request();
        let ready = Barrier::new(2);
        let deliver = |score| -> Result<Answer> {
            // Both guests prepared before either proposal acquired the writer.
            ready.wait();
            store.write(|tx| {
                if let Some(first) = replay(tx, &call)? {
                    return Ok(first);
                }
                let candidate = answer(score);
                tx.append("league.changed", score)?;
                save(tx, &call, &candidate, Timestamp::now())?;
                Ok(candidate)
            })
        };
        let (a, b) = thread::scope(|scope| {
            let a = scope.spawn(|| deliver(1));
            let b = scope.spawn(|| deliver(2));
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!(a?, b?);
        assert_eq!(store.read(|tx| tx.outbox_tail())?, 1);
        Ok(())
    }

    #[test]
    fn separate_consumers_subjects_and_entries_but_reject_reused_input() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let call = request();
        store.write(|tx| save(tx, &call, &answer(5), Timestamp::now()))?;
        store.read(|tx| {
            let mut other = call.clone();
            other.consumer = "league.bonus".into();
            assert_eq!(replay(tx, &other)?, None);
            let mut other = call.clone();
            other.subject = Some(PlayerRef::generate());
            assert_eq!(replay(tx, &other)?, None);
            let mut other = call.clone();
            other.pins.as_mut().unwrap().root.id = ContentId::generate();
            assert_eq!(replay(tx, &other)?, None);
            let mut other = call.clone();
            other.network = NetworkId::generate();
            assert_eq!(replay(tx, &other)?, None);
            let mut other = call.clone();
            other.trigger.id = "round-8".into();
            assert_eq!(replay(tx, &other)?, None);

            let mut altered = call.clone();
            altered.trigger.proof = None;
            assert!(replay(tx, &altered).is_err());
            let mut altered = call.clone();
            altered.arguments = json!({"score": 6});
            assert!(replay(tx, &altered).is_err());
            let mut altered = call.clone();
            altered.caller = Caller::Clock;
            assert!(replay(tx, &altered).is_err());
            Ok(())
        })
    }

    #[test]
    fn erasure_and_expiry_remove_answers_without_reopening_the_delivery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let now = Timestamp::now();
        let before = now.checked_sub(Duration::from_secs(1)).unwrap();
        let mut call = request();
        let network = call.network;
        let player = call.subject.unwrap();
        let caller = PlayerRef::generate();
        let third = PlayerRef::generate();
        call.caller = Caller::Player(caller);
        let mut first = answer(5);
        first.output = json!({"team": [third]});
        let mut other = call.clone();
        other.network = NetworkId::generate();

        store.write(|tx| {
            save(tx, &call, &first, now)?;
            save(tx, &other, &first, now)?;
            for participant in [caller, player] {
                assert!(discover(tx, network, participant)?);
                assert_eq!(
                    export(tx, network, participant, before)?,
                    vec![json!({"consumer": call.consumer, "at": now})]
                );
            }
            assert!(discover(tx, network, third)?);
            assert!(export(tx, network, third, before)?.is_empty());
            erase(tx, network, third)?;
            for participant in [caller, player, third] {
                assert!(!discover(tx, network, participant)?);
            }
            assert!(replay(tx, &call).is_err());
            assert_eq!(replay(tx, &other)?, Some(first));
            assert_eq!(expired(tx, before)?, 0);
            assert_eq!(expired(tx, now)?, 1);
            assert!(export(tx, other.network, player, now)?.is_empty());
            assert_eq!(retain(tx, now)?, 1);
            assert_eq!(retain(tx, now)?, 0);
            Ok(())
        })?;
        for request in [&call, &other] {
            assert!(store.read(|tx| replay(tx, request)).is_err());
            assert!(store.read(|tx| served(tx, request.network, id(request)?))?);
            assert!(
                store
                    .write(|tx| save(tx, request, &answer(6), now))
                    .is_err()
            );
        }
        Ok(())
    }
}
