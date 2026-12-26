use std::{collections::VecDeque, ops::Bound, sync::Arc};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::{Error, Result, WriteTx};

pub(crate) const LOG: TableDefinition<u64, (&str, &[u8])> = TableDefinition::new("__atoll.outbox");

impl WriteTx {
    /// Migrate one bounded batch of legacy outbox audiences. Replace a private
    /// subject with the empty (still private) marker. Preserve topic, event
    /// identity, order, and all public events. The caller transfers the old
    /// bindings to expiry-managed records in this same transaction.
    pub fn detach_outbox_subjects(
        &mut self,
        topic: &str,
        after: u64,
    ) -> Result<(Option<u64>, Vec<serde_json::Value>)> {
        const BATCH: usize = 128;
        let mut log = self.tx.open_table(LOG)?;
        let mut changed = Vec::new();
        let mut detached = Vec::new();
        let mut next = None;
        for (index, item) in log
            .range((Bound::Excluded(after), Bound::Unbounded))?
            .take(BATCH)
            .enumerate()
        {
            let (seq, event) = item?;
            if index + 1 == BATCH {
                next = Some(seq.value());
            }
            let (name, bytes) = event.value();
            if name != topic {
                continue;
            }
            let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
            if value
                .get("subject")
                .and_then(|v| v.as_str())
                .is_some_and(|id| !id.is_empty())
            {
                detached.push(value.clone());
                value["subject"] = "".into();
                changed.push((seq.value(), serde_json::to_vec(&value)?));
            }
        }
        for (seq, bytes) in changed {
            log.insert(seq, (topic, bytes.as_slice()))?;
        }
        Ok((next, detached))
    }
}

/// A committed event. Persist the sequence after processing to resume on
/// reconnect. A consumer that loses its acknowledgement must deduplicate by
/// sequence, which is stable within one store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Monotonically increasing sequence starting at one.
    pub seq: u64,
    /// Application-defined event name.
    pub topic: String,
    /// Application-defined JSON data.
    pub payload: serde_json::Value,
}

/// Ordered catch-up and live delivery from a durable outbox.
pub trait EventStream: Send {
    /// Wait for the next event. Returns `None` after the store closes and all
    /// committed events have been drained. Cancelling this wait loses no events.
    fn recv(&mut self) -> impl Future<Output = Result<Option<Event>>> + Send;
}

pub(crate) fn append(
    tx: &redb::WriteTransaction,
    topic: &str,
    payload: impl Serialize,
) -> Result<u64> {
    let mut log = tx.open_table(LOG)?;
    let previous = log.last()?.map_or(0, |(key, _)| key.value());
    let seq = previous.checked_add(1).ok_or(Error::Exhausted)?;
    let bytes = serde_json::to_vec(&serde_json::to_value(payload)?)?;
    // A deeply nested payload can serialize successfully but exceed the JSON
    // decoder's recursion limit. Never commit an event that blocks replay.
    serde_json::from_slice::<serde_json::Value>(&bytes)?;
    log.insert(seq, (topic, bytes.as_slice()))?;
    Ok(seq)
}

/// Tokio subscription. Holds the database open until dropped. The receiver
/// registers before its first snapshot, so a concurrent commit either appears
/// in that snapshot or makes the subsequent wait ready.
pub struct Subscription {
    db: Arc<Database>,
    commits: watch::Receiver<()>,
    after: u64,
    pending: VecDeque<Event>,
}

impl Subscription {
    pub(crate) fn new(db: Arc<Database>, commits: watch::Receiver<()>, after: u64) -> Self {
        Self {
            db,
            commits,
            after,
            pending: VecDeque::new(),
        }
    }
}

impl EventStream for Subscription {
    async fn recv(&mut self) -> Result<Option<Event>> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                self.after = event.seq;
                return Ok(Some(event));
            }
            let db = self.db.clone();
            let after = self.after;
            self.pending = tokio::task::spawn_blocking(move || batch(&db, after)).await??;
            if self.pending.is_empty() && self.commits.changed().await.is_err() {
                return Ok(None);
            }
        }
    }
}

fn batch(db: &Database, after: u64) -> Result<VecDeque<Event>> {
    let tx = db.begin_read()?;
    let log = tx.open_table(LOG)?;
    log.range((Bound::Excluded(after), Bound::Unbounded))?
        .take(64)
        .map(|entry| {
            let (key, value) = entry?;
            let (topic, bytes) = value.value();
            Ok(Event {
                seq: key.value(),
                topic: topic.to_owned(),
                payload: serde_json::from_slice(bytes)?,
            })
        })
        .collect()
}
