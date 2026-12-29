//! Operator access to running instances. Console commands are durable,
//! bounded and fenced by generation. Log and workspace reads are relayed to the
//! owning node, located here under the caller's group boundary.

pub mod console_privacy;

use std::{collections::BTreeMap, time::Duration};

use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, GroupId, Impact, InstanceId, NetworkId, NodeId, Timestamp,
    instances::{ConsoleCommand, ConsoleReceipt, console_command},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Boundary, Change, Intent, Phase, Prepared, Query, conflict, invalid, missing,
    repository::{HISTORY, Snapshot},
};

const CONSOLE: Table<(NetworkId, InstanceId), Vec<StoredLine>> = Table::new("control.console", 1);

/// Receipt history per instance, including delivered and expired lines.
pub const CONSOLE_RETAINED: usize = 32;
/// Commands accepted per instance within [CONSOLE_WINDOW].
pub const CONSOLE_BURST: usize = 5;
/// Sliding window of the console rate limit.
pub const CONSOLE_WINDOW: Duration = Duration::from_secs(10);
/// A node never delivers a command older than this.
pub const CONSOLE_TTL: Duration = Duration::from_secs(60);
/// Most generations a node may ask about in one exchange.
pub const MAX_CURSORS: usize = 1024;

/// One accepted console line. The text stays out of plans, audit and events.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Queued {
    /// Process lifetime the command was addressed to.
    pub generation: u64,
    /// Per-instance delivery order, starting at one.
    pub sequence: u64,
    /// Normalized command without a leading slash.
    pub command: String,
    /// Controller acceptance time.
    pub accepted_at: Timestamp,
}

// Keep the original row shape readable. Only pending lines leave the store.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StoredLine {
    #[serde(flatten)]
    line: Queued,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<Disposition>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Disposition {
    Delivered,
    Expired,
}

impl StoredLine {
    fn expired(&self, now: Timestamp) -> bool {
        now.duration_since(self.line.accepted_at)
            .is_some_and(|age| age >= CONSOLE_TTL)
    }

    fn forget(&mut self, now: Timestamp, delivered: bool) -> bool {
        if self.outcome.is_some() {
            return false;
        }
        let outcome = if self.expired(now) {
            Disposition::Expired
        } else if delivered {
            Disposition::Delivered
        } else {
            return false;
        };
        self.line.command.clear();
        self.outcome = Some(outcome);
        true
    }
}

/// Remove expired text even for a retired instance whose node never polls again.
/// An idle sweep uses only a read transaction.
pub fn expire_console(store: &Store, now: Timestamp) -> atoll_store::Result<()> {
    let keys = store.read(|tx| {
        let mut keys = Vec::new();
        tx.visit(CONSOLE, |key, row| {
            if row
                .value
                .iter()
                .any(|q| q.outcome.is_none() && q.expired(now))
            {
                keys.push(key);
            }
            Ok(())
        })?;
        Ok(keys)
    })?;
    if keys.is_empty() {
        return Ok(());
    }
    store.write(|tx| {
        for key in keys {
            if let Some(mut row) = tx.get(CONSOLE, &key)? {
                for q in &mut row.value {
                    q.forget(now, false);
                }
                tx.put(CONSOLE, &key, &row.value, None)?;
            }
        }
        Ok(())
    })
}

pub(crate) struct PendingCommand {
    key: (NetworkId, InstanceId),
    queue: Vec<StoredLine>,
}

impl PendingCommand {
    pub(crate) fn record_game(
        &self,
        tx: &mut WriteTx,
        desired: &crate::Desired,
    ) -> Result<(), ApiError> {
        if let Some(last) = self.queue.last() {
            crate::results::starts::console(tx, desired, self.key.1, &last.line)?;
        }
        Ok(())
    }

    pub(crate) fn commit(&self, tx: &mut WriteTx) -> Result<(), ApiError> {
        tx.put(CONSOLE, &self.key, &self.queue, None)?;
        Ok(())
    }
}

fn running(phase: Phase) -> bool {
    matches!(phase, Phase::Starting | Phase::Ready | Phase::Allocated)
}

impl Change for ConsoleCommand {
    type Output = ConsoleReceipt;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<ConsoleReceipt>, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        let command = console_command(&self.command)
            .map_err(|_| invalid("command", "Send one printable command of at most 256 bytes"))?;
        let s = Snapshot::load(tx, self.network_id)?;
        let a = s
            .desired
            .assignments
            .get(&self.instance_id)
            .filter(|a| a.group_id == self.group_id)
            .ok_or_else(|| missing("Unknown instance"))?;
        if a.generation != self.generation {
            return Err(conflict("The instance restarted. Reload it before sending"));
        }
        if a.intent != Intent::Run || !running(a.phase(&s.observed)) {
            return Err(conflict("Console commands require a running instance"));
        }
        let key = (self.network_id, self.instance_id);
        let mut queue = tx
            .get(CONSOLE, &key)?
            .map(|row| row.value)
            .unwrap_or_default();
        for item in &mut queue {
            item.forget(now, false);
        }
        let recent = queue
            .iter()
            .filter(|q| {
                now.duration_since(q.line.accepted_at)
                    .is_some_and(|d| d < CONSOLE_WINDOW)
            })
            .count();
        if recent >= CONSOLE_BURST {
            let mut error = ApiError::new(
                ErrorCode::RateLimited,
                "Console rate limit reached. Wait a few seconds",
            );
            error.retryable = true;
            return Err(error);
        }
        let receipt = ConsoleReceipt {
            instance_id: self.instance_id,
            generation: self.generation,
            sequence: queue.last().map_or(1, |q| q.line.sequence + 1),
            accepted_at: now,
        };
        queue.push(StoredLine {
            line: Queued {
                generation: self.generation,
                sequence: receipt.sequence,
                command: command.into(),
                accepted_at: now,
            },
            outcome: None,
        });
        let excess = queue.len().saturating_sub(CONSOLE_RETAINED);
        queue.drain(..excess);
        // Neither the command nor its sequence enters the reviewed impact, so
        // concurrent operators do not invalidate each other's plans.
        let impact = Impact {
            resources: vec![self.instance_id.to_string()],
            changes: json!({"console": {"instance": self.instance_id, "generation": self.generation}}),
            recovery: vec!["Console commands cannot be recalled. Follow instance.logs for the server's response.".into()],
            ..Impact::default()
        };
        let mut prepared = s.prepare(receipt, impact);
        prepared.observed = json!({"instance": self.instance_id, "generation": self.generation});
        prepared.console = Some(Box::new(PendingCommand { key, queue }));
        Ok(prepared)
    }
}

/// The node's last spooled console sequence for one of its generations.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConsoleCursor {
    /// Assigned replica.
    pub instance_id: InstanceId,
    /// Current process lifetime on this node.
    pub generation: u64,
    /// Highest sequence already handed to the process. Zero for none.
    pub after: u64,
}

/// A command for a node to hand to one of its processes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConsoleDelivery {
    /// Assigned replica.
    pub instance_id: InstanceId,
    /// The accepted command.
    #[serde(flatten)]
    pub queued: Queued,
}

/// Collect undelivered console commands for one enrolled node. Only the
/// node bound to the calling credential may read them, and only for
/// nonterminal generations assigned to it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConsoleBacklog {
    /// Owning network.
    pub network_id: NetworkId,
    /// Must be bound to the calling node credential.
    pub node_id: NodeId,
    /// Generations the node currently supervises.
    #[serde(default)]
    pub cursors: Vec<ConsoleCursor>,
}

impl Query for ConsoleBacklog {
    type Output = Vec<ConsoleDelivery>;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        self.at(tx, scope, Timestamp::now())
    }
}

impl ConsoleBacklog {
    /// Acknowledge spooled lines and return pending work. Recheck the node
    /// assignment and the current queue under the writer before removing text.
    pub fn exchange(
        &self,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Vec<ConsoleDelivery>, ApiError> {
        let mut changes = Vec::new();
        let pending = store.read(|tx| Ok(self.collect(tx, scope, now, &mut changes)?))?;
        if changes.is_empty() {
            return Ok(pending);
        }
        store
            .write(|tx| {
                changes.clear();
                let pending = self.collect(tx, scope, now, &mut changes)?;
                for change in changes {
                    change.commit(tx)?;
                }
                Ok(pending)
            })
            .map_err(Into::into)
    }

    /// Evaluate at an explicit time without acknowledging delivery.
    pub fn at(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Vec<ConsoleDelivery>, ApiError> {
        self.collect(tx, scope, now, &mut Vec::new())
    }

    fn collect(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
        now: Timestamp,
        changes: &mut Vec<PendingCommand>,
    ) -> Result<Vec<ConsoleDelivery>, ApiError> {
        if self.cursors.len() > MAX_CURSORS {
            return Err(invalid("cursors", "Report up to 1024 generations"));
        }
        let s = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
        let mut out = Vec::new();
        let mut cursors = BTreeMap::new();
        for cursor in &self.cursors {
            let after = cursors
                .entry((cursor.instance_id, cursor.generation))
                .or_insert(0);
            *after = (*after).max(cursor.after);
        }
        for ((instance_id, generation), after) in cursors {
            let Some(a) = s.desired.assignments.get(&instance_id) else {
                continue;
            };
            if a.node_id != self.node_id || a.generation != generation {
                continue;
            }
            let key = (self.network_id, instance_id);
            let Some(row) = tx.get(CONSOLE, &key)? else {
                continue;
            };
            let mut queue = row.value;
            let mut changed = false;
            for stored in &mut queue {
                let current = stored.line.generation == generation;
                changed |= stored.forget(now, current && stored.line.sequence <= after);
                if current
                    && stored.outcome.is_none()
                    // An erasure clears the text and keeps the sequence.
                    && !stored.line.command.is_empty()
                    && a.intent == Intent::Run
                    && running(a.phase(&s.observed))
                {
                    out.push(ConsoleDelivery {
                        instance_id,
                        queued: stored.line.clone(),
                    });
                }
            }
            if changed {
                changes.push(PendingCommand { key, queue });
            }
        }
        Ok(out)
    }
}

/// Find the node that ran one generation of an instance.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocateInstance {
    /// Owning network.
    pub network_id: NetworkId,
    /// Parent group, part of the authorization boundary.
    pub group_id: GroupId,
    /// Selected instance.
    pub instance_id: InstanceId,
    /// Earlier process lifetime. Omit for the current one.
    #[serde(default)]
    pub generation: Option<u64>,
}

/// Where a generation's directories live.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Location {
    /// Host that owns or owned the generation.
    pub node_id: NodeId,
    /// Process lifetime.
    pub generation: u64,
    /// Latest phase of the current generation, or its last recorded phase.
    pub phase: Phase,
}

impl Query for LocateInstance {
    type Output = Location;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Location, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        let s = Snapshot::load(tx, self.network_id)?;
        let a = s
            .desired
            .assignments
            .get(&self.instance_id)
            .filter(|a| a.group_id == self.group_id)
            .ok_or_else(|| missing("Unknown instance"))?;
        match self.generation {
            None => Ok(Location {
                node_id: a.node_id,
                generation: a.generation,
                phase: a.phase(&s.observed),
            }),
            Some(generation) if generation == a.generation => Ok(Location {
                node_id: a.node_id,
                generation,
                phase: a.phase(&s.observed),
            }),
            Some(generation) => tx
                .get(HISTORY, &(self.network_id, self.instance_id))?
                .map(|row| row.value)
                .unwrap_or_default()
                .into_iter()
                .rev()
                .find(|t| t.generation == generation)
                .map(|t| Location {
                    node_id: t.node_id,
                    generation,
                    phase: t.phase,
                })
                .ok_or_else(|| missing("Unknown generation")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_text_expires_without_a_node_and_preserves_receipts()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let key = (NetworkId::generate(), InstanceId::generate());
        let now = Timestamp::now();
        let accepted_at = now.checked_sub(CONSOLE_TTL).ok_or("time")?;
        let old = |sequence| Queued {
            generation: 1,
            sequence,
            accepted_at,
            command: "say example".into(),
        };
        // Open the original row shape without outcome metadata.
        let mut delivered: StoredLine = serde_json::from_value(json!(old(1)))?;
        assert!(delivered.forget(accepted_at, true));
        let expired: StoredLine = serde_json::from_value(json!(old(2)))?;
        let mut pending: StoredLine = serde_json::from_value(json!(old(3)))?;
        pending.line.accepted_at = now;
        store.write(|tx| {
            tx.put(CONSOLE, &key, &vec![delivered, expired, pending], None)?;
            Ok(())
        })?;
        expire_console(&store, now)?;
        expire_console(&store, now)?;
        let rows = store
            .read(|tx| tx.get(CONSOLE, &key))?
            .ok_or("history")?
            .value;
        assert_eq!(rows[0].outcome, Some(Disposition::Delivered));
        assert_eq!(rows[1].outcome, Some(Disposition::Expired));
        for (index, row) in rows[..2].iter().enumerate() {
            assert!(row.line.command.is_empty());
            assert_eq!(row.line.accepted_at, accepted_at);
            assert_eq!(row.line.sequence, index as u64 + 1);
        }
        assert_eq!(rows[2].line.command, "say example");
        assert_eq!(rows[2].outcome, None);
        Ok(())
    }
}
