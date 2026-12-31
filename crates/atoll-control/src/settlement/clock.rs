//! Durable named alarms for network parts.
//!
//! The deadline index and the alarm it points to change in the same writer
//! as the proposal. Only the network ID goes to the outbox. The clock reads
//! its next deadline and outbox cursor together, so even a change before it
//! starts waiting interrupts the sleep. No guest or player must stay online.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow,
    time::Duration,
};

use super::Pins;
use atoll_store::{
    Error, EventStream, ReadTransaction, Result, Storage, Store, Table, WriteTransaction, WriteTx,
};
use atoll_types::{NetworkId, ReleaseId, Timestamp, players::PlayerRef};
use serde::{Deserialize, Serialize};
use tokio::task::{JoinSet, spawn_blocking};

/// Event kind sent only to the part that scheduled the alarm.
pub const EVENT: &str = "atoll.clock.wake";
const CHANGED: &str = "parts.clock.changed";

// Bound storage per part and avoid letting one failing part occupy the clock.
const MAX_ALARMS: u32 = 64;
const MAX_NAME_BYTES: usize = 96;
const MAX_BODY_BYTES: usize = 8 * 1024;
const MAX_RUNNING: usize = 8;
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(30);
// A part can set its next alarm from the last one, also for a time that has
// passed. Without a pause it would write without end.
const PAUSE_MS: u64 = 30_000;

type Name = (String, String);
type Deadline = (String, String, String);
const ALARMS: Table<(NetworkId, Name), Scheduled> = Table::new("parts.alarms", 1);
const DEADLINES: Table<(NetworkId, Deadline), ()> = Table::new("parts.alarm_deadlines", 1);
const COUNTS: Table<(NetworkId, String), u32> = Table::new("parts.alarm_counts", 1);

/// Alarm storage covered by the privacy registry.
pub const TABLES: &[&str] = &[ALARMS.name, DEADLINES.name, COUNTS.name];

/// One occurrence. Replacing an alarm, even at the same time and with
/// identical data, gives the new occurrence a different delivery ID.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Alarm {
    /// Owning network.
    pub network: NetworkId,
    /// Permanent part ID from the checked installation.
    pub part: String,
    /// Part-local alarm name.
    pub name: String,
    /// Original deadline in UTC milliseconds. Never changed by a retry.
    pub at: u64,
    /// Private data returned to the scheduling part.
    pub body: String,
    /// Stable host delivery ID for receipt lookup.
    pub id: String,
    /// Host-selected entry at scheduling time. The body cannot change it.
    #[serde(default)]
    pub pins: Option<Pins>,
}

impl Alarm {
    /// Version one of the catalogue's wake event.
    pub fn event_body(&self) -> serde_json::Value {
        serde_json::json!({"name": self.name, "body": self.body})
    }

    fn key(&self) -> (NetworkId, Name) {
        (self.network, (self.part.clone(), self.name.clone()))
    }
}

#[derive(Serialize, Deserialize)]
struct Scheduled {
    alarm: Alarm,
    next: u64,
    failures: u8,
}

impl Scheduled {
    fn index(&self) -> (NetworkId, Deadline) {
        let alarm = &self.alarm;
        // The store orders JSON-encoded keys. Pad milliseconds so that
        // deadlines sort numerically even across a power of ten.
        (
            alarm.network,
            (
                format!("{:020}", self.next),
                alarm.part.clone(),
                alarm.name.clone(),
            ),
        )
    }
}

fn now_ms() -> u64 {
    u64::try_from(Timestamp::now().into_jiff().as_millisecond()).unwrap_or_default()
}

fn remove(tx: &mut WriteTx, scheduled: &Scheduled) -> Result<()> {
    let alarm = &scheduled.alarm;
    let key = (alarm.network, alarm.part.clone());
    let remaining = tx
        .get(COUNTS, &key)?
        .and_then(|row| row.value.checked_sub(1))
        .ok_or(Error::Corrupt("missing alarm count"))?;
    if remaining == 0 {
        tx.delete(COUNTS, &key, None)?;
    } else {
        tx.put(COUNTS, &key, &remaining, None)?;
    }
    tx.delete(DEADLINES, &scheduled.index(), None)?;
    tx.delete(ALARMS, &alarm.key(), None)?;
    tx.append(CHANGED, alarm.network)?;
    Ok(())
}

/// Apply an authorized wake effect in the proposal's transaction. No time
/// means cancel. A cancellation for an absent name succeeds without a write.
/// An alarm rings 30 seconds after it was set at the earliest.
pub fn set(
    tx: &mut WriteTx,
    network: NetworkId,
    part: &str,
    name: &str,
    at: Option<u64>,
    body: &str,
) -> Result<()> {
    set_with_pins(tx, network, part, name, at, body, None)
}

/// Keep the same entry graph even when the network publishes a replacement
/// before this alarm wakes. Cancel and replace release the previous pin.
pub fn set_with_pins(
    tx: &mut WriteTx,
    network: NetworkId,
    part: &str,
    name: &str,
    at: Option<u64>,
    body: &str,
    pins: Option<&Pins>,
) -> Result<()> {
    let first = now_ms().saturating_add(PAUSE_MS);
    let times = at.map(|at| (at, at.max(first)));
    schedule(tx, network, part, name, times, body, pins)
}

// The deadline that the part chose and the first moment to deliver it.
fn schedule(
    tx: &mut WriteTx,
    network: NetworkId,
    part: &str,
    name: &str,
    times: Option<(u64, u64)>,
    body: &str,
    pins: Option<&Pins>,
) -> Result<()> {
    if name.trim().is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
        return Err(crate::invalid("name", "Choose an alarm name of up to 96 bytes").into());
    }
    let key = (network, (part.to_owned(), name.to_owned()));
    let previous = tx.get(ALARMS, &key)?;
    let Some((at, next)) = times else {
        if let Some(row) = previous {
            remove(tx, &row.value)?;
        }
        return Ok(());
    };
    if body.len() > MAX_BODY_BYTES {
        return Err(crate::invalid("body", "Keep the alarm message within 8 KiB").into());
    }
    if let Some(pins) = pins {
        atoll_kraken::retention::require_retained(tx, network, pins.release)?;
    }
    if let Some(row) = previous {
        tx.delete(DEADLINES, &row.value.index(), None)?;
    } else {
        let owner = (network, part.to_owned());
        let count = tx.get(COUNTS, &owner)?.map_or(0, |row| row.value);
        if count >= MAX_ALARMS {
            return Err(crate::invalid("name", "A part can have up to 64 alarms").into());
        }
        tx.put(COUNTS, &owner, &(count + 1), None)?;
    }
    // A committed outbox sequence cannot recur, including after cancellation.
    let id = format!("clock/{}", tx.append(CHANGED, network)?);
    let scheduled = Scheduled {
        alarm: Alarm {
            network,
            part: part.to_owned(),
            name: name.to_owned(),
            at,
            body: body.to_owned(),
            pins: pins.cloned(),
            id,
        },
        next,
        failures: 0,
    };
    tx.put(ALARMS, &key, &scheduled, None)?;
    tx.put(DEADLINES, &scheduled.index(), &(), Some(0))?;
    Ok(())
}

/// Roots to include in release collection under the same writer. An alarm
/// can be the last reference, even if its part has no state declarations.
pub fn retained_releases(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<BTreeSet<ReleaseId>> {
    let mut releases = BTreeSet::new();
    tx.visit_group(ALARMS, &network, |_, row| {
        if let Some(pins) = row.value.alarm.pins {
            releases.insert(pins.release);
        }
        Ok(())
    })?;
    Ok(releases)
}

/// Consume an occurrence in the writer that records its receipt, before
/// applying any new wake effects. A cancellation or replacement during
/// execution rejects the entire stale proposal, even for the same deadline.
pub fn ack(tx: &mut WriteTx, alarm: &Alarm) -> Result<()> {
    let row = tx
        .get(ALARMS, &alarm.key())?
        .filter(|row| row.value.alarm == *alarm && now_ms() >= alarm.at)
        .ok_or_else(|| crate::conflict("This alarm changed or is not due yet"))?;
    remove(tx, &row.value)
}

/// How many alarms of this part have not rung yet.
pub fn pending(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<u32> {
    let count = tx.get(COUNTS, &(network, part.to_owned()))?;
    Ok(count.map_or(0, |row| row.value))
}

// Alarm failures belong to the occurrence, not the most recent direct
// click. Cancellation, replacement and acknowledgement remove the flag.
pub(super) fn failed(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<usize> {
    // Keys sort by encoded JSON. Space and '!' sort before the closing
    // quote of an empty string. Start below every permitted alarm name.
    let start = (part.to_owned(), " ".repeat(MAX_NAME_BYTES));
    let mut found = 0;
    tx.visit_group_from(ALARMS, &network, Some(&start), |(owner, _), row| {
        if owner != part {
            return Ok(ControlFlow::Break(()));
        }
        found += usize::from(row.value.failures > 0);
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(found)
}

fn next(
    tx: &impl ReadTransaction,
    network: NetworkId,
    busy: &BTreeSet<String>,
) -> Result<Option<Scheduled>> {
    let mut found = None;
    tx.visit_group_from(DEADLINES, &network, None, |(time, part, name), _| {
        if busy.contains(&part) {
            return Ok(ControlFlow::Continue(()));
        }
        let row = tx
            .get(ALARMS, &(network, (part, name)))?
            .filter(|row| format!("{:020}", row.value.next) == time)
            .ok_or(Error::Corrupt("missing scheduled alarm"))?;
        found = Some(row.value);
        Ok(ControlFlow::Break(()))
    })?;
    Ok(found)
}

fn finish(tx: &mut WriteTx, alarm: &Alarm, success: bool, now: u64) -> Result<()> {
    // An atomic ack, cancellation or replacement may have already won.
    let Some(row) = tx
        .get(ALARMS, &alarm.key())?
        .filter(|row| row.value.alarm == *alarm)
    else {
        return Ok(());
    };
    let mut scheduled = row.value;
    if success {
        return remove(tx, &scheduled);
    }
    tx.delete(DEADLINES, &scheduled.index(), None)?;
    let delay = (1_u64 << scheduled.failures.min(9)).min(300);
    scheduled.next = now.saturating_add(delay * 1000).max(alarm.at);
    scheduled.failures = scheduled.failures.saturating_add(1);
    tx.put(ALARMS, &alarm.key(), &scheduled, Some(row.version))?;
    tx.put(DEADLINES, &scheduled.index(), &(), Some(0))?;
    tx.append(CHANGED, alarm.network)?;
    Ok(())
}

async fn wait(store: &Store, network: NetworkId, tail: u64, deadline: Option<u64>) -> Result<()> {
    let mut events = store.subscribe_from(tail);
    let owner = serde_json::to_value(network)?;
    let changed = async {
        while let Some(event) = events.recv().await? {
            if event.topic == CHANGED && event.payload == owner {
                return Ok(());
            }
        }
        Err(Error::Corrupt("alarm subscription closed"))
    };
    let until = deadline.and_then(|at| {
        tokio::time::Instant::now().checked_add(Duration::from_millis(at.saturating_sub(now_ms())))
    });
    if let Some(until) = until {
        tokio::time::timeout_at(until, changed)
            .await
            .unwrap_or(Ok(()))
    } else {
        changed.await
    }
}

/// Run one clock per network. Stop by dropping this future. Pending alarms
/// survive shutdown. Return success from `deliver` only after all consuming
/// recipes have durable receipts, or when none is left to hear the alarm.
/// Use [ack] inside the final settlement transaction to reject a concurrent
/// replacement. Failed attempts retain their original IDs and back off
/// independently of other parts.
///
/// The callback must dispatch guest work off the async runtime. Only one
/// invocation per part can be in flight, with up to eight parts at once.
pub async fn run<F>(
    store: Store,
    network: NetworkId,
    mut deliver: impl FnMut(Alarm) -> F,
) -> Result<()>
where
    F: Future<Output = Result<()>> + Send + 'static,
{
    let mut workers = JoinSet::new();
    let mut running = BTreeMap::<_, Alarm>::new();
    loop {
        let full = running.len() >= MAX_RUNNING;
        let (tail, deadline) = if full {
            (0, None)
        } else {
            let busy = running.values().map(|alarm| alarm.part.clone()).collect();
            let db = store.clone();
            let (tail, first) = spawn_blocking(move || {
                db.read(|tx| Ok((tx.outbox_tail()?, next(tx, network, &busy)?)))
            })
            .await??;
            if let Some(scheduled) = first {
                if scheduled.next <= now_ms() {
                    let alarm = scheduled.alarm;
                    let dispatch = deliver(alarm.clone());
                    let handle = workers.spawn(async move {
                        matches!(
                            tokio::time::timeout(DELIVERY_TIMEOUT, dispatch).await,
                            Ok(Ok(()))
                        )
                    });
                    running.insert(handle.id(), alarm);
                    continue;
                }
                (tail, Some(scheduled.next))
            } else {
                (tail, None)
            }
        };
        tokio::select! {
            result = wait(&store, network, tail, deadline), if !full => result?,
            Some(done) = workers.join_next_with_id(), if !workers.is_empty() => {
                let (id, success) = done.unwrap_or_else(|error| (error.id(), false));
                let alarm = running.remove(&id).ok_or(Error::Corrupt("missing alarm task"))?;
                if !success {
                    tracing::warn!("A part could not handle an alarm. Atoll will retry it.");
                }
                let db = store.clone();
                spawn_blocking(move || db.write(|tx| finish(tx, &alarm, success, now_ms()))).await??;
            }
        }
    }
}

fn mentions(tx: &impl ReadTransaction, network: NetworkId, player: PlayerRef) -> Result<Vec<Name>> {
    let reference = player.to_string().to_ascii_lowercase();
    let mut matched = Vec::new();
    tx.visit_group(ALARMS, &network, |key, row| {
        let alarm = row.value.alarm;
        if alarm.name.to_ascii_lowercase().contains(&reference)
            || alarm.body.to_ascii_lowercase().contains(&reference)
        {
            matched.push(key);
        }
        Ok(())
    })?;
    Ok(matched)
}

/// Count pending alarms mentioning a network-local player reference.
/// Bodies may also refer to others, so exports reveal only the count.
pub fn alarms_for_player(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<usize> {
    Ok(mentions(tx, network, player)?.len())
}

/// Cancel alarms containing this player's reference, including their index
/// entries. An in-flight delivery must still pass [ack] before committing.
pub fn erase_player(tx: &mut WriteTx, network: NetworkId, player: PlayerRef) -> Result<usize> {
    let names = mentions(tx, network, player)?;
    for (part, name) in &names {
        set(tx, network, part, name, None, "")?;
    }
    Ok(names.len())
}

#[cfg(test)]
mod tests;
