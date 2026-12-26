//! Operator access to running instances. Console commands are durable,
//! bounded and fenced by generation. Log and workspace reads are relayed to the
//! owning node, located here under the caller's group boundary.

pub mod console_privacy;

use std::time::Duration;

use atoll_store::{ReadTransaction, Store, Table, WriteTransaction, WriteTx};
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

const CONSOLE: Table<(NetworkId, InstanceId), Vec<Queued>> = Table::new("control.console", 1);

/// Commands retained per instance, delivered or not.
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

impl Queued {
    fn expired(&self, now: Timestamp) -> bool {
        now.duration_since(self.accepted_at)
            .is_some_and(|age| age >= CONSOLE_TTL)
    }

    fn deliverable(&self, cursor: &ConsoleCursor, now: Timestamp) -> bool {
        self.generation == cursor.generation
            && self.sequence > cursor.after
            && !self.command.is_empty()
            && !self.expired(now)
    }
}

pub(crate) struct PendingCommand {
    key: (NetworkId, InstanceId),
    queue: Vec<Queued>,
}

impl PendingCommand {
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
            if item.expired(now) {
                item.command.clear();
            }
        }
        let recent = queue
            .iter()
            .filter(|q| {
                now.duration_since(q.accepted_at)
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
            sequence: queue.last().map_or(1, |q| q.sequence + 1),
            accepted_at: now,
        };
        queue.push(Queued {
            generation: self.generation,
            sequence: receipt.sequence,
            command: command.into(),
            accepted_at: now,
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
    /// Evaluate at an explicit time. Hosts use [Query::query].
    pub fn at(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Vec<ConsoleDelivery>, ApiError> {
        if self.cursors.len() > MAX_CURSORS {
            return Err(invalid("cursors", "Report up to 1024 generations"));
        }
        let s = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
        let mut out = Vec::new();
        for cursor in &self.cursors {
            let Some(a) = s.desired.assignments.get(&cursor.instance_id) else {
                continue;
            };
            if a.node_id != self.node_id
                || a.generation != cursor.generation
                || a.intent != Intent::Run
                || !running(a.phase(&s.observed))
            {
                continue;
            }
            let queue = tx
                .get(CONSOLE, &(self.network_id, cursor.instance_id))?
                .map(|row| row.value)
                .unwrap_or_default();
            out.extend(
                queue
                    .into_iter()
                    .filter(|q| q.deliverable(cursor, now))
                    .map(|queued| ConsoleDelivery {
                        instance_id: cursor.instance_id,
                        queued,
                    }),
            );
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
