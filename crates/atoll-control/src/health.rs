//! Samples cannot create capacity. A live activation, a failed deployment gate
//! or a server that has recovered also changes the assignment cursor in the
//! observation transaction.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use atoll_store::{BlobId, ReadTransaction, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, Impact, InstanceId, NetworkId, NodeId, OperationId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Boundary, Change, Instance, Intent, Phase, Prepared, Query, RuntimeReport, RuntimeRequirements,
    conflict, forbidden, invalid, missing,
    repository::{HISTORY, Snapshot},
};

/// A server that has been ready for this long has all its restarts again.
const STEADY: Duration = Duration::from_secs(10 * 60);
const SLOTS: i64 = 30;
const SAMPLES: Table<(NetworkId, NodeId, i64), HealthSample> = Table::new("control.health", 1);
const LAST_CURSOR: Table<(NetworkId, NodeId), u64> = Table::new("control.health_cursor", 1);
const LATEST: Table<(NetworkId, NodeId), Timestamp> = Table::new("control.health_latest", 1);
const PARTIAL: Table<(NetworkId, NodeId), PartialInventory> =
    Table::new("control.health_partial", 1);

/// One complete sample, or an ordered piece of a large inventory.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum HeartbeatRequest {
    /// The original wire format for a sample that fits one request.
    Complete(Heartbeat),
    /// Only the last page publishes health or renews any lease.
    Page {
        /// A fresh ID for this collection attempt.
        batch: OperationId,
        /// Number of observations already sent.
        offset: usize,
        /// Whether another page follows.
        more: bool,
        /// Node identity, assignment cursor and consecutive observations.
        sample: Heartbeat,
    },
}

// Keep at most one incomplete collection per enrolled node. A fresh first
// page replaces an interrupted attempt, and no partial sample is routable.
#[derive(Serialize, Deserialize)]
pub(crate) struct PartialInventory {
    batch: OperationId,
    started: Timestamp,
    sample: Heartbeat,
}

impl PartialInventory {
    pub(crate) fn commit(&self, tx: &mut WriteTx) -> Result<(), ApiError> {
        tx.put(
            PARTIAL,
            &(self.sample.network_id, self.sample.node_id),
            self,
            None,
        )?;
        Ok(())
    }
}

impl Change for HeartbeatRequest {
    type Output = Timestamp;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Timestamp>, ApiError> {
        let (batch, offset, more, sample) = match self {
            Self::Complete(sample) => return sample.preview(tx, store, scope, now),
            Self::Page {
                batch,
                offset,
                more,
                sample,
            } => (*batch, *offset, *more, sample),
        };
        let key = (sample.network_id, sample.node_id);
        let state = Snapshot::for_node(tx, scope, key.0, key.1)?;
        if sample.instances.is_empty()
            || offset.saturating_add(sample.instances.len()) > 1024
            || sample
                .instances
                .iter()
                .any(|entry| serde_json::to_vec(entry).map_or(true, |v| v.len() > 16 * 1024))
        {
            return Err(invalid(
                "instances",
                "Send up to 1024 bounded process reports",
            ));
        }
        let previous = tx.get(PARTIAL, &key)?;
        let version = previous.as_ref().map(|row| row.version);
        let partial = if offset == 0 {
            PartialInventory {
                batch,
                started: now,
                sample: sample.clone(),
            }
        } else {
            let mut partial = previous
                .map(|row| row.value)
                .filter(|old| {
                    old.batch == batch
                        && old.sample.generation == sample.generation
                        && old.sample.instances.len() == offset
                        && now
                            .duration_since(old.started)
                            .is_some_and(|age| age < RUNTIME_LEASE)
                })
                .ok_or_else(|| conflict("Restart the interrupted inventory"))?;
            partial
                .sample
                .instances
                .extend_from_slice(&sample.instances);
            partial
        };
        let mut prepared = if more {
            sample.validate(tx, &state)?;
            let mut prepared = state.prepare(
                now,
                Impact {
                    resources: vec![key.1.to_string()],
                    changes: json!({"received": partial.sample.instances.len()}),
                    ..Impact::default()
                },
            );
            prepared.partial = Some(Box::new(partial));
            prepared
        } else {
            // Revalidate the whole collection against current assignments.
            partial.sample.preview(tx, store, scope, now)?
        };
        prepared.observed["partial"] = json!(version);
        Ok(prepared)
    }
}

/// One supervised process, including any interval spent waiting for a retry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstanceHealth {
    /// Replica assigned to this node.
    pub instance_id: InstanceId,
    /// Exact assignment lifetime.
    pub generation: u64,
    /// The process is still alive.
    pub live: bool,
    /// The runtime announced readiness and its endpoint is reachable.
    pub ready: bool,
    /// Observed CPU use in thousandths of a core.
    pub cpu_millis: u32,
    /// Resident memory in bytes.
    pub rss_bytes: u64,
    /// Number of launches since an operator reconciled the server or it last
    /// stayed ready for ten minutes.
    pub attempts: u32,
    /// The host applied hard limits to this process.
    pub limits_enforced: bool,
    /// Rotations across stdout and stderr. Earlier output may have expired.
    #[serde(default)]
    pub log_rotations: u64,
    /// An output pipe or the log sink reported a gap.
    #[serde(default)]
    pub log_error: bool,
    /// Last authenticated child report, retained for diagnostics after link loss.
    /// Only a live, ready process can provide routable capacity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimeReport>,
}

/// A bounded inventory and pressure sample from an enrolled node.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Heartbeat {
    /// Owning network.
    pub network_id: NetworkId,
    /// Must match the caller's registered identity.
    pub node_id: NodeId,
    /// Can verify, retain and restore a world checkpoint before launch.
    #[serde(default)]
    pub world_recovery: bool,
    /// Last assignment cursor processed by this node.
    pub generation: u64,
    /// This agent can fetch assigned service secrets and pass them through stdin.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub service_secrets: bool,
    /// Up to 32 short, non-sensitive placement labels.
    pub labels: Vec<String>,
    /// Machine architecture, without a host name.
    pub architecture: String,
    /// Physical cores where known.
    pub physical_cpus: Option<u32>,
    /// Online logical processors.
    pub logical_cpus: u32,
    /// Host memory in bytes.
    pub total_memory_bytes: u64,
    /// Memory available to applications in bytes.
    pub available_memory_bytes: u64,
    /// Space available on the data volume when known.
    pub available_disk_bytes: Option<u64>,
    /// Fraction of wall time stalled on I/O, in thousandths.
    pub io_pressure_millis: Option<u32>,
    /// Operator-declared link capacity in megabits per second when known.
    pub network_mbps: Option<u64>,
    /// Observed total CPU use in thousandths of a core.
    pub cpu_millis: u32,
    /// Up to 256 distinct cached artifact digests.
    pub cached_digests: Vec<String>,
    /// Up to 1024 observations from active assignments.
    pub instances: Vec<InstanceHealth>,
}

/// One controller-timestamped observation in a ten-second bucket.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HealthSample {
    /// Time of acceptance on the control host.
    pub at: Timestamp,
    /// Inventory and running assignments at the time of the report.
    pub heartbeat: Heartbeat,
}

fn slot(at: Timestamp) -> i64 {
    at.into_jiff().as_second().div_euclid(10).rem_euclid(SLOTS)
}

impl HealthSample {
    pub(crate) fn commit(&self, tx: &mut WriteTx) -> Result<(), ApiError> {
        let h = &self.heartbeat;
        let key = (h.network_id, h.node_id);
        if tx
            .get(LATEST, &key)?
            .is_some_and(|head| self.at < head.value)
        {
            return Err(conflict("Health sample predates the latest observation"));
        }
        tx.put(
            SAMPLES,
            &(h.network_id, h.node_id, slot(self.at)),
            self,
            None,
        )?;
        tx.put(LAST_CURSOR, &key, &h.generation, None)?;
        if tx.get(PARTIAL, &key)?.is_some() {
            tx.delete(PARTIAL, &key, None)?;
        }
        tx.put(LATEST, &key, &self.at, None)?;
        Ok(())
    }
}

// Traverse the newest inventory once per node. A missing assignment must
// never fall back to an older heartbeat, even if its lease would still fit.
pub(crate) struct LatestSample {
    at: Timestamp,
    node_id: NodeId,
    inventory: HashMap<InstanceId, InstanceHealth>,
}

impl LatestSample {
    pub(crate) fn continuous(&self, health: &InstanceHealth, at: Timestamp) -> bool {
        at.duration_since(self.at)
            .is_some_and(|age| age < RUNTIME_LEASE)
            && self
                .inventory
                .get(&health.instance_id)
                .is_some_and(|old| old.generation == health.generation)
    }

    pub(crate) fn take(
        &mut self,
        instance: &Instance,
        transition: &crate::Transition,
    ) -> Option<(Timestamp, InstanceHealth)> {
        let health = self.inventory.remove(&instance.assignment.id)?;
        instance
            .matches_health(transition, self.node_id, self.at, &health)
            .then_some((self.at, health))
    }
}

impl Instance {
    /// Return a fresh, serving runtime, even when full. Check
    /// [RuntimeReport::has_capacity] before admitting another player.
    pub fn serving_runtime(&self, now: Timestamp) -> Option<&RuntimeReport> {
        if now.duration_since(self.runtime_at?)? >= RUNTIME_LEASE {
            return None;
        }
        self.serving(self.runtime.as_ref()?)
    }

    // Keep lease evidence for explanations when the runtime itself has expired.
    fn matches_health(
        &self,
        transition: &crate::Transition,
        node_id: NodeId,
        at: Timestamp,
        health: &InstanceHealth,
    ) -> bool {
        let a = &self.assignment;
        node_id == a.node_id
            && transition.generation == a.generation
            && transition.node_id == a.node_id
            && transition.phase == self.phase
            // Within one generation, a server becomes ready once and then only
            // changes between ready and allocated, with its first and last
            // player. It takes players throughout. A sample in which it was
            // ready therefore counts until the next one or the end of its
            // lease, also if control acknowledged the server only afterwards.
            && (at >= transition.at
                || (matches!(self.phase, Phase::Ready | Phase::Allocated) && health.ready))
            && !self.phase.terminal()
            && health.instance_id == a.id
            && health.generation == a.generation
            && health.live
    }

    fn current_runtime<'a>(
        &self,
        latest: &'a HealthSample,
        now: Timestamp,
    ) -> Option<&'a RuntimeReport> {
        let transition = self.transitions.last()?;
        latest
            .heartbeat
            .instances
            .iter()
            .find(|health| {
                self.matches_health(transition, latest.heartbeat.node_id, latest.at, health)
            })?
            .current_runtime(latest.at, now)
    }

    /// Look up this current assignment in the owner's newest health sample.
    ///
    /// Pass the history returned by [NodeHealth]. A lifecycle phase alone
    /// grants no seats. A missing, stale, full or unconfirmed observation
    /// yields no destination. The caller must still reserve a seat.
    pub fn routable_runtime<'a>(
        &self,
        samples: &'a [HealthSample],
        now: Timestamp,
    ) -> Option<&'a RuntimeReport> {
        let a = &self.assignment;
        let latest = samples
            .iter()
            .filter(|s| s.heartbeat.node_id == a.node_id)
            .max_by_key(|s| s.at)?;
        self.serving(self.current_runtime(latest, now)?)
            .filter(|r| r.has_capacity())
    }

    fn serving<'a>(&self, runtime: &'a RuntimeReport) -> Option<&'a RuntimeReport> {
        (!self.canary
            && self.assignment.intent == Intent::Run
            && matches!(self.phase, Phase::Ready | Phase::Allocated)
            && runtime.phase.accepting()
            && runtime.metrics.tick_count >= 2)
            .then_some(runtime)
    }
}

impl InstanceHealth {
    // Full servers stay visible until the sample expires.
    pub(crate) fn current_runtime(&self, at: Timestamp, now: Timestamp) -> Option<&RuntimeReport> {
        if now.duration_since(at)? >= RUNTIME_LEASE {
            return None;
        }
        let runtime = self.runtime.as_ref()?;
        (!runtime.phase.accepting() || self.ready).then_some(runtime)
    }
}

impl RuntimeReport {
    /// Both connection and participant counts must be known and below their limits.
    pub fn has_capacity(&self) -> bool {
        self.connections.is_some_and(|n| n < self.connection_limit)
            && self
                .participants
                .is_some_and(|n| n < self.participant_limit)
    }
}

/// Maximum lifetime of an authenticated observation for routing or live counts.
pub const RUNTIME_LEASE: Duration = Duration::from_secs(30);

pub(crate) fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_=".contains(&b))
}

impl Heartbeat {
    /// Keep a full inventory under the 256 KiB HTTP limit, including room
    /// for the page header and the plan or apply request envelope.
    pub fn requests(mut self) -> Result<Vec<HeartbeatRequest>, ApiError> {
        const BUDGET: usize = 240 * 1024;
        fn size(value: &impl Serialize) -> Result<usize, ApiError> {
            serde_json::to_vec(value)
                .map(|v| v.len())
                .map_err(|_| invalid("instances", "Cannot encode the node inventory"))
        }
        if size(&self)? <= BUDGET {
            return Ok(vec![HeartbeatRequest::Complete(self)]);
        }
        // Drop optional host diagnostics before splitting. Preserve the
        // command receipts and requested captures that staff are polling.
        self.cached_digests.clear();
        for observation in &mut self.instances {
            if let Some(runtime) = &mut observation.runtime {
                runtime.mobs = None;
            }
        }
        if size(&self)? <= BUDGET {
            return Ok(vec![HeartbeatRequest::Complete(self)]);
        }
        let instances = std::mem::take(&mut self.instances);
        let base = size(&self)?;
        let batch = OperationId::generate();
        let mut pages = Vec::new();
        let mut offset = 0;
        let mut used = base;
        let mut sample = self.clone();
        for observation in instances {
            let bytes = size(&observation)? + 1;
            if base + bytes > BUDGET {
                return Err(invalid(
                    "instances",
                    "One process report exceeds the request limit",
                ));
            }
            if used + bytes > BUDGET {
                let count = sample.instances.len();
                pages.push(HeartbeatRequest::Page {
                    batch,
                    offset,
                    more: true,
                    sample,
                });
                sample = self.clone();
                offset += count;
                used = base;
            }
            sample.instances.push(observation);
            used += bytes;
        }
        pages.push(HeartbeatRequest::Page {
            batch,
            offset,
            more: false,
            sample,
        });
        Ok(pages)
    }

    fn validate(&self, tx: &impl ReadTransaction, state: &Snapshot) -> Result<(), ApiError> {
        if self.labels.len() > 32
            || !self.labels.iter().all(|s| label(s))
            || !label(&self.architecture)
        {
            return Err(invalid(
                "labels",
                "Use short placement labels and architecture codes",
            ));
        }
        if self.logical_cpus == 0
            || self.physical_cpus == Some(0)
            || self.available_memory_bytes > self.total_memory_bytes
            || self.io_pressure_millis.is_some_and(|p| p > 1000)
        {
            return Err(invalid(
                "capacity",
                "Check host capacity and pressure measurements",
            ));
        }
        let mut pins = HashSet::new();
        if self.cached_digests.len() > 256
            || self
                .cached_digests
                .iter()
                .any(|s| s.parse::<BlobId>().is_err() || !pins.insert(s))
        {
            return Err(invalid(
                "cached_digests",
                "Report up to 256 distinct artifact digests",
            ));
        }
        if self.instances.len() > 1024 {
            return Err(invalid("instances", "Report up to 1024 assignments"));
        }
        let mut seen = HashSet::new();
        for sample in &self.instances {
            if !seen.insert(sample.instance_id) || sample.ready && !sample.live {
                return Err(invalid(
                    "instances",
                    "Report each assignment once and only live processes as ready",
                ));
            }
            let assignment = state
                .desired
                .assignments
                .get(&sample.instance_id)
                .filter(|a| a.node_id == self.node_id)
                .ok_or_else(forbidden)?;
            if assignment.generation != sample.generation
                || assignment.phase(&state.observed).terminal()
            {
                return Err(conflict("Stale instance health sample"));
            }
            if let Some(runtime) = &sample.runtime {
                let manifest = crate::maps::assigned_manifest(tx, &state.desired, assignment)?;
                let mut expected = RuntimeRequirements::from(&manifest);
                if runtime.release != expected.release
                    && crate::rollout::reload::validate_pin(
                        &state.desired,
                        assignment,
                        runtime.release,
                        self.generation,
                    )?
                    .is_some()
                {
                    expected.release = runtime.release;
                    expected
                        .required_capabilities
                        .insert(crate::RELOAD_CAPABILITY.into());
                }
                runtime.validate(&expected)?;
            }
            if sample.ready {
                if !sample.runtime.as_ref().is_some_and(|r| r.phase.accepting()) {
                    return Err(invalid(
                        "instances",
                        "Ready processes require a ready runtime report",
                    ));
                }
                crate::maps::require_ready(tx, self.network_id, assignment)?;
            }
        }
        Ok(())
    }

    // A server becomes ready once in a generation, so there was no break since
    // then. One that crashes again and again never gets here in time.
    fn renew_restarts(
        &self,
        tx: &impl ReadTransaction,
        state: &mut Snapshot,
        now: Timestamp,
    ) -> Result<(), ApiError> {
        for health in self.instances.iter().filter(|health| health.ready) {
            let assignment = state.desired.assignments.get_mut(&health.instance_id);
            let Some(a) = assignment.filter(|a| a.restarts > 0) else {
                continue;
            };
            let history = tx.get(HISTORY, &(self.network_id, a.id))?;
            let ready = history.and_then(|row| {
                let mut steps = row.value.into_iter();
                steps.find(|t| t.generation == a.generation && t.phase == Phase::Ready)
            });
            if ready
                .and_then(|t| now.duration_since(t.at))
                .is_some_and(|age| age >= STEADY)
            {
                a.restarts = 0;
                state.dirty = true;
            }
        }
        Ok(())
    }
}

impl Change for Heartbeat {
    type Output = Timestamp;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Timestamp>, ApiError> {
        let mut state = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
        let last = tx.get(LAST_CURSOR, &(self.network_id, self.node_id))?;
        // A node may just have committed lifecycle transitions from the same
        // poll. Those advance the network cursor before its next heartbeat.
        if self.generation == 0
            || self.generation > state.generation()?
            || last.as_ref().is_some_and(|row| row.value > self.generation)
        {
            return Err(conflict(
                "Refresh the assignment cursor before reporting health",
            ));
        }
        self.validate(tx, &state)?;
        for sample in &self.instances {
            state.dirty |= state.desired.acknowledge_overlay(sample);
        }
        self.renew_restarts(tx, &mut state, now)?;
        let pins = |state: &Snapshot| -> Vec<Option<u64>> {
            let pin = |row: &InstanceHealth| {
                let assignment = state.desired.assignments.get(&row.instance_id)?;
                Some(assignment.revision)
            };
            self.instances.iter().map(pin).collect()
        };
        let before = pins(&state);
        let halted = crate::deploy::check_heartbeat(&mut state, self)?;
        let rolled_back = crate::rollout::check_heartbeat(tx, &mut state, self, now)?;
        let mut impact = Impact {
            resources: vec![self.node_id.to_string()],
            changes: json!({"generation": self.generation, "instances": self.instances.len()}),
            ..Impact::default()
        };
        if !halted.is_empty() {
            impact.changes["canary_halted"] = json!(halted);
        }
        if !rolled_back.is_empty() {
            impact.changes["rollout_rolled_back"] = json!(rolled_back);
        }
        // This observation moves the pin that routing and every later start
        // use, so the review and the audit reference name it.
        let mut activated = Vec::new();
        for ((row, old), new) in self.instances.iter().zip(before).zip(pins(&state)) {
            let release = row.runtime.as_ref().and_then(|runtime| runtime.release);
            if old != new
                && let Some(release) = release
            {
                let id = row.instance_id;
                impact
                    .resources
                    .extend([id.to_string(), release.to_string()]);
                activated.push(json!({"instance_id": id, "release": release}));
            }
        }
        if !activated.is_empty() {
            impact.changes["content_activated"] = json!(activated);
        }
        let mut prepared = state.prepare(now, impact);
        // Reject out-of-order concurrent submissions without depending on
        // unrelated placements or exposing inventory in plan summaries.
        prepared.observed = json!({"last": last.map(|row| row.version)});
        prepared.sample = Some(Box::new(HealthSample {
            at: now,
            heartbeat: self.clone(),
        }));
        Ok(prepared)
    }
}

/// Read the newest sample in each of a node's 30 rotating ten-second slots.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NodeHealth {
    /// Owning network.
    pub network_id: NetworkId,
    /// Registered node to inspect.
    pub node_id: NodeId,
}

impl Query for NodeHealth {
    type Output = Vec<HealthSample>;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        scope.network(self.network_id)?;
        let state = Snapshot::load(tx, self.network_id)?;
        if !state.desired.nodes.contains_key(&self.node_id) {
            return Err(missing("Unknown node"));
        }
        let mut samples = self.samples(tx)?;
        for sample in &mut samples {
            for health in &mut sample.heartbeat.instances {
                if let Some(runtime) = &mut health.runtime {
                    runtime.hide_profile();
                }
            }
        }
        Ok(samples)
    }
}

impl NodeHealth {
    pub(crate) fn latest(
        &self,
        tx: &impl ReadTransaction,
    ) -> Result<Option<LatestSample>, ApiError> {
        let Some(sample) = self.latest_sample(tx)? else {
            return Ok(None);
        };
        Ok(Some(LatestSample {
            at: sample.at,
            node_id: sample.heartbeat.node_id,
            inventory: sample
                .heartbeat
                .instances
                .into_iter()
                .map(|h| (h.instance_id, h))
                .collect(),
        }))
    }

    pub(crate) fn latest_sample(
        &self,
        tx: &impl ReadTransaction,
    ) -> Result<Option<HealthSample>, ApiError> {
        let key = (self.network_id, self.node_id);
        let sample = if let Some(head) = tx.get(LATEST, &key)? {
            tx.get(SAMPLES, &(self.network_id, self.node_id, slot(head.value)))?
                .map(|row| row.value)
                .filter(|value| value.at == head.value)
                .ok_or_else(|| missing("Latest node health observation unavailable"))?
        } else if tx.get(LAST_CURSOR, &key)?.is_some() {
            // Before the latest-slot index existed an accepted heartbeat
            // always wrote a cursor. The next heartbeat installs the index.
            self.samples(tx)?
                .pop()
                .ok_or_else(|| missing("Missing node health history"))?
        } else {
            return Ok(None);
        };
        Ok(Some(sample))
    }

    // Callers inside control have already authorized the network or group.
    // A group query must return only the selected instances' runtime fields.
    pub(crate) fn samples(&self, tx: &impl ReadTransaction) -> Result<Vec<HealthSample>, ApiError> {
        let mut samples = Vec::new();
        for slot in 0..SLOTS {
            if let Some(row) = tx.get(SAMPLES, &(self.network_id, self.node_id, slot))? {
                samples.push(row.value);
            }
        }
        samples.sort_by_key(|sample| sample.at);
        Ok(samples)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_routing::{
        RouteRequest,
        seats::{Member, RequestId},
    };
    use atoll_store::Storage;
    use atoll_types::{GroupId, TemplateId};

    use super::*;
    use crate::{
        Assignment, RuntimePhase, Transition, admission::Authority, queries::admission_directory,
    };

    fn sample(network_id: NetworkId, node_id: NodeId, start: Timestamp) -> HealthSample {
        HealthSample {
            at: start,
            heartbeat: Heartbeat {
                world_recovery: true,
                network_id,
                node_id,
                generation: 1,
                service_secrets: false,
                labels: vec![],
                architecture: "test".into(),
                physical_cpus: None,
                logical_cpus: 1,
                total_memory_bytes: 4096,
                available_memory_bytes: 2048,
                available_disk_bytes: None,
                io_pressure_millis: None,
                network_mbps: None,
                cpu_millis: 0,
                cached_digests: vec![],
                instances: vec![],
            },
        }
    }

    fn ready_instance(node_id: NodeId, now: Timestamp) -> Instance {
        Instance {
            group_kind: Some(crate::GroupKind::Lobby),
            canary: false,
            retiring: false,
            exclusive: false,
            spectator_limit: None,
            content_release: None,
            live_at: None,
            runtime: None,
            runtime_at: None,
            assignment: Assignment {
                id: InstanceId::generate(),
                group_id: GroupId::generate(),
                node_id,
                generation: 1,
                restarts: 0,
                port_tries: 0,
                port: 1,
                intent: Intent::Run,
                template_id: TemplateId::generate(),
                revision: 1,
            },
            phase: Phase::Ready,
            transitions: vec![Transition {
                generation: 1,
                node_id,
                phase: Phase::Ready,
                at: now,
                reason: "runtime_ready".into(),
                outcome: None,
            }],
        }
    }

    fn live(instance_id: InstanceId) -> InstanceHealth {
        InstanceHealth {
            instance_id,
            generation: 1,
            live: true,
            ready: true,
            cpu_millis: 10,
            rss_bytes: 4096,
            attempts: 1,
            limits_enforced: false,
            log_rotations: 0,
            log_error: false,
            runtime: None,
        }
    }

    #[test]
    fn routing_requires_fresh_health_for_the_acknowledged_generation() {
        let now = Timestamp::now();
        let node_id = NodeId::generate();
        let mut instance = ready_instance(node_id, now);
        let mut history = [sample(NetworkId::generate(), node_id, now)];
        history[0]
            .heartbeat
            .instances
            .push(live(instance.assignment.id));
        assert!(instance.routable_runtime(&history, now).is_none());
        let mut runtime = RuntimeReport {
            phase: RuntimePhase::Ready,
            connection_limit: 10,
            participant_limit: 8,
            connections: Some(0),
            participants: Some(0),
            ..RuntimeReport::default()
        };
        runtime.metrics.tick_count = 2;
        history[0].heartbeat.instances[0].runtime = Some(runtime.clone());
        assert_eq!(instance.routable_runtime(&history, now), Some(&runtime));
        let expired = now.checked_add(Duration::from_secs(30)).unwrap();
        assert!(instance.routable_runtime(&history, expired).is_none());
        let mut newer = history[0].clone();
        newer.at = now.checked_add(Duration::from_secs(1)).unwrap();
        newer.heartbeat.instances[0].ready = false;
        let later = newer.at;
        assert!(
            instance
                .routable_runtime(&[history[0].clone(), newer], later)
                .is_none()
        );
        instance.assignment.intent = Intent::Drain;
        assert!(instance.routable_runtime(&history, now).is_none());
        instance.assignment.intent = Intent::Run;
        instance.assignment.generation = 2;
        assert!(instance.routable_runtime(&history, now).is_none());
        instance.assignment.generation = 1;
        for participants in [None, Some(8), Some(9)] {
            runtime.participants = participants;
            runtime.metrics.participants = participants.unwrap_or_default();
            runtime.connections = Some(9);
            runtime.metrics.players = 9;
            history[0].heartbeat.instances[0].runtime = Some(runtime.clone());
            assert!(instance.routable_runtime(&history, now).is_none());
            assert_eq!(instance.current_runtime(&history[0], now), Some(&runtime));
            instance.runtime = Some(runtime.clone());
            instance.runtime_at = Some(now);
            assert_eq!(instance.serving_runtime(now), Some(&runtime));
            assert!(instance.serving_runtime(expired).is_none());
            assert!(!runtime.has_capacity());
        }

        instance.live_at = Some(now);
        assert!(!instance.routing_replica(now).ready);
        runtime
            .capabilities
            .extend(["java".into(), "velocity".into()]);
        runtime.game_phase = Some("waiting".into());
        instance.group_kind = Some(crate::GroupKind::Arena);
        instance.runtime = Some(runtime);
        let replica = instance.routing_replica(now);
        assert!(replica.ready && replica.online && !replica.lobby);
        assert_eq!(replica.phase.as_deref(), Some("waiting"));
        assert_eq!(replica.group, instance.assignment.group_id.to_string());
        assert_eq!(replica.replica, instance.assignment.id.to_string());
        assert_eq!(
            (replica.connections, replica.participants),
            (Some(9), Some(9))
        );
        assert_eq!((replica.capacity, replica.participant_limit), (10, Some(8)));
        assert_eq!(replica.protocol, crate::JAVA_PROTOCOL as i32);
        // An arena hosts several matches, whatever its template says.
        instance.exclusive = true;
        assert!(!instance.routing_replica(now).exclusive);
        instance.group_kind = Some(crate::GroupKind::Build);
        assert_eq!(instance.routing_replica(now).phase, None);
        instance.group_kind = Some(crate::GroupKind::Game);
        assert!(instance.routing_replica(now).exclusive);
        instance.runtime.as_mut().unwrap().game_phase = None;
        assert!(!instance.routing_replica(now).ready);
        instance.assignment.intent = Intent::Drain;
        assert!(instance.routing_replica(now).draining);
        instance.assignment.intent = Intent::Run;
        instance.runtime = None;
        instance.runtime_at = None;
        let stale = instance.routing_replica(expired);
        assert!(!stale.ready);
        assert_eq!(
            stale.lease_until,
            u64::try_from(expired.into_jiff().as_second()).ok()
        );
        instance.live_at = None;
        assert!(!instance.routing_replica(now).online);
        instance.phase = Phase::Failed;
        assert!(instance.routing_replica(now).failed);
    }

    #[test]
    fn a_server_stays_routable_while_its_first_player_arrives_or_its_last_leaves() {
        let now = Timestamp::now();
        let node_id = NodeId::generate();
        let mut instance = ready_instance(node_id, now);
        let mut history = [sample(NetworkId::generate(), node_id, now)];
        let mut health = live(instance.assignment.id);
        let mut runtime = RuntimeReport {
            phase: RuntimePhase::Ready,
            connection_limit: 10,
            participant_limit: 8,
            connections: Some(0),
            participants: Some(0),
            ..RuntimeReport::default()
        };
        runtime.metrics.tick_count = 2;
        health.runtime = Some(runtime);
        history[0].heartbeat.instances.push(health);
        let later = now.checked_add(Duration::from_millis(100)).unwrap();
        let mut enter = |phase, ready| {
            instance.phase = phase;
            let transition = instance.transitions.last_mut().unwrap();
            (transition.phase, transition.at) = (phase, later);
            history[0].heartbeat.instances[0].ready = ready;
            instance.routable_runtime(&history, later).is_some()
        };
        // The next heartbeat has not arrived yet.
        assert!(enter(Phase::Allocated, true));
        // Its last player left, or control has only now acknowledged the start.
        assert!(!enter(Phase::Starting, true));
        assert!(enter(Phase::Ready, true));
        // An older sample never proves a server that was not ready in it.
        assert!(!enter(Phase::Ready, false));
        assert!(!enter(Phase::Draining, true));
        let expired = now.checked_add(RUNTIME_LEASE).unwrap();
        assert!(enter(Phase::Allocated, true));
        assert!(instance.routable_runtime(&history, expired).is_none());
    }

    fn lobby_directory(
        store: &Store,
        network_id: NetworkId,
        now: Timestamp,
        count: u16,
    ) -> (HealthSample, Boundary) {
        use atoll_types::TokenId;

        use crate::{
            Group, GroupKind, JAVA_PROTOCOL, Manifest, Network, Node, Policy, PortRange, Resources,
            Template,
        };

        let group_id = GroupId::generate();
        let template_id = TemplateId::generate();
        let node_id = NodeId::generate();
        let credential_id = TokenId::generate();
        let budget = Resources {
            cpu_millis: u32::from(count),
            memory_mib: u32::from(count),
        };
        let mut state = Snapshot::create(
            Network {
                id: network_id,
                name: "test".into(),
                budget,
                headroom: Default::default(),
            },
            0,
        );
        state.desired.nodes.insert(
            node_id,
            Node {
                id: node_id,
                name: "host".into(),
                credential_id,
                enrollment_id: None,
                environment: None,
                capacity: budget,
                headroom: Default::default(),
                ports: vec![PortRange {
                    first: 30000,
                    last: 30000 + count - 1,
                }],
                monthly_cost_cents: None,
                cordoned: false,
            },
        );
        let resources = Resources {
            cpu_millis: 1,
            memory_mib: 1,
        };
        let manifest: Manifest = serde_json::from_value(json!({
            "runtime_digest": BlobId::digest(b"runtime"),
            "configuration": BlobId::digest(b"config"),
            "distro": "lobby", "protocol": JAVA_PROTOCOL,
            "capacity": {"players": 10, "custom": {"participants": 8, "spectators": 2}},
            "resources": {"startup": resources, "steady": resources}
        }))
        .unwrap();
        state.desired.groups.insert(
            group_id,
            Group {
                id: group_id,
                name: "hub".into(),
                environment: "dev".into(),
                kind: GroupKind::Lobby,
                template_id,
                revision: 1,
                capacity: manifest.capacity.clone(),
                policy: Policy::Fixed {
                    replicas: u32::from(count),
                },
                dev_idle_seconds: None,
                counter: None,
                placement: None,
                canary: None,
                content: None,
                rollout: None,
                manual: None,
            },
        );
        state.desired.templates.insert(
            template_id,
            Template {
                id: template_id,
                name: "hub".into(),
                revisions: [(1, manifest)].into(),
            },
        );
        let mut report = sample(network_id, node_id, now);
        for i in 0..count {
            let instance = ready_instance(node_id, now);
            let assignment = Assignment {
                group_id,
                template_id,
                port: 30000 + i,
                ..instance.assignment
            };
            let id = assignment.id;
            let ready = instance.transitions[0].clone();
            state.record(
                id,
                Transition {
                    phase: Phase::Starting,
                    ..ready.clone()
                },
            );
            state.record(id, ready);
            state.desired.assignments.insert(id, assignment);
            let mut runtime = RuntimeReport {
                capabilities: ["java".into(), "velocity".into()].into(),
                phase: RuntimePhase::Serving,
                connection_limit: 10,
                participant_limit: 8,
                connections: Some(5),
                participants: Some(4),
                ..Default::default()
            };
            runtime.metrics.tick_count = 2;
            runtime.metrics.players = 5;
            runtime.metrics.participants = 4;
            report.heartbeat.instances.push(InstanceHealth {
                runtime: Some(runtime),
                ..live(id)
            });
        }
        let prepared = state.prepare((), Impact::default());
        store
            .write(|tx| {
                prepared.commit(tx)?;
                Ok(())
            })
            .unwrap();
        let scope = Boundary::Node(network_id, credential_id);
        store
            .write(|tx| {
                report
                    .heartbeat
                    .preview(tx, store, scope, now)?
                    .commit(tx)?;
                Ok(())
            })
            .unwrap();
        (report, scope)
    }

    #[test]
    fn admission_matches_the_public_directory_across_heartbeat_replacement_and_expiry() {
        use crate::ListInstances;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network_id = NetworkId::generate();
        let now = Timestamp::now();
        let (mut report, _) = lobby_directory(&store, network_id, now, 2);
        let compare = |now| {
            store
                .read(|tx| {
                    let full = ListInstances {
                        network_id,
                        group_id: None,
                    }
                    .at(tx, Boundary::Installation, now)?;
                    assert!(full.iter().all(|i| i.transitions.len() == 2));
                    let fast = admission_directory(tx, network_id, now)?;
                    assert_eq!(
                        fast,
                        full.iter()
                            .map(|instance| instance.routing_replica(now))
                            .collect::<Vec<_>>()
                    );
                    Ok(fast)
                })
                .unwrap()
        };
        assert!(compare(now).iter().all(|r| r.ready && !r.blocked));
        report.at = now.checked_add(Duration::from_secs(10)).unwrap();
        report.heartbeat.instances.truncate(1);
        store.write(|tx| Ok(report.commit(tx)?)).unwrap();
        let next = compare(report.at);
        assert_eq!(next.iter().filter(|r| r.ready).count(), 1);
        assert_eq!(next.iter().filter(|r| r.online).count(), 1);
        let expired = report.at.checked_add(RUNTIME_LEASE).unwrap();
        assert!(compare(expired).iter().all(|r| !r.ready));
        report.heartbeat.instances[0].generation += 1;
        store.write(|tx| Ok(report.commit(tx)?)).unwrap();
        assert!(compare(report.at).iter().all(|r| !r.online));
    }

    fn connect_member(
        tx: &mut WriteTx,
        network_id: NetworkId,
        now: Timestamp,
    ) -> Result<Member, ApiError> {
        use atoll_types::{
            OperationId,
            players::{PlayerRef, SessionEpoch},
            social::SessionEvent,
        };

        let reference = PlayerRef::generate();
        let epoch = SessionEpoch::generate();
        atoll_social::session(
            tx,
            network_id,
            reference,
            SessionEvent::Connected {
                epoch,
                server: InstanceId::generate(),
            },
            now,
        )?;
        let raw: u128 = OperationId::generate().into_ulid().into();
        Ok(Member {
            player: format!("{raw:032x}").parse().unwrap(),
            reference: Some(reference),
            epoch,
        })
    }

    #[test]
    fn independent_managed_edges_race_for_the_last_global_place_across_lobbies() {
        use std::{sync::Barrier, thread};

        use atoll_routing::seats::{Limits, SeatError};

        use crate::SetReservationLimits;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network_id = NetworkId::generate();
        lobby_directory(&store, network_id, Timestamp::now(), 3);
        let members = store
            .write(|tx| {
                let now = Timestamp::now();
                SetReservationLimits {
                    network_id,
                    expected_revision: 0,
                    limits: Limits {
                        // Three serving lobbies already report five connections each.
                        connections: 16,
                        ..Limits::default()
                    },
                }
                .preview(tx, &store, Boundary::Installation, now)?
                .commit(tx)?;
                let mut connect = || connect_member(tx, network_id, now);
                Ok([connect()?, connect()?, connect()?])
            })
            .unwrap();
        let directory = store
            .read(|tx| Ok(admission_directory(tx, network_id, Timestamp::now())?))
            .unwrap();
        assert_eq!(directory.len(), 3);
        let edges: [_; 3] = std::array::from_fn(|_| Authority::managed(store.clone(), network_id));
        let start = &Barrier::new(edges.len());
        let winner = thread::scope(|scope| {
            let mut workers = Vec::new();
            for ((edge, member), target) in edges.iter().zip(members).zip(&directory) {
                workers.push(scope.spawn(move || {
                    let id = RequestId::generate();
                    start.wait();
                    edge.reserve(id, member, &RouteRequest::default(), target, true)
                }));
            }
            let mut winner = None;
            for worker in workers {
                match worker.join().unwrap() {
                    Ok(claim) => assert!(winner.replace(claim).is_none()),
                    Err(error) => assert_eq!(error, SeatError::GlobalFull),
                }
            }
            winner.unwrap()
        });
        assert_eq!(edges[0].inspect().unwrap().held, 1);
        edges[1].redeem(&winner).unwrap();
        edges[2].confirm(&winner, winner.member.epoch).unwrap();
        for edge in &edges {
            let view = edge.inspect().unwrap();
            assert_eq!((view.held, view.occupied), (0, 1));
            assert_eq!(view.reservations[0].reservation, winner.reservation);
        }
        drop(edges);
        drop(store);
        let restored = Authority::managed(Store::open(dir.path()).unwrap(), network_id);
        assert_eq!(restored.inspect().unwrap().occupied, 1);
    }

    #[test]
    fn managed_replays_are_fenced_inside_the_window_and_refused_after_it() {
        use std::thread::sleep;

        use atoll_routing::seats::{Limits, SeatError};
        use ulid::Ulid;

        use crate::SetReservationLimits;

        let dir = tempfile::tempdir().unwrap();
        let network_id = NetworkId::generate();
        let store = Store::open(dir.path()).unwrap();
        lobby_directory(&store, network_id, Timestamp::now(), 1);
        let member = store
            .write(|tx| {
                let now = Timestamp::now();
                SetReservationLimits {
                    network_id,
                    expected_revision: 0,
                    limits: Limits {
                        replay_seconds: 60,
                        ..Limits::default()
                    },
                }
                .preview(tx, &store, Boundary::Installation, now)?
                .commit(tx)?;
                Ok(connect_member(tx, network_id, now)?)
            })
            .unwrap();
        let target = store
            .read(|tx| Ok(admission_directory(tx, network_id, Timestamp::now())?))
            .unwrap()
            .remove(0);
        let route = RouteRequest::default();
        // A caller minted this ID 58 seconds ago, inside the 60 second window.
        let minted = Timestamp::now()
            .checked_sub(Duration::from_secs(58))
            .unwrap();
        let ms = u64::try_from(minted.into_jiff().as_millisecond()).unwrap();
        let id = RequestId::from_ulid(Ulid::from_parts(ms, 7));
        let authority = Authority::managed(store.clone(), network_id);
        let claim = authority
            .reserve(id, member, &route, &target, true)
            .unwrap();
        for _ in 0..100 {
            assert_eq!(
                authority.reserve(id, member, &route, &target, true),
                Err(SeatError::Replay)
            );
        }
        sleep(Duration::from_millis(2500));
        assert_eq!(
            authority.reserve(id, member, &route, &target, true),
            Err(SeatError::RequestExpired)
        );
        drop(authority);
        drop(store);
        // The refusal does not depend on a surviving receipt or process state.
        let restarted = Authority::managed(Store::open(dir.path()).unwrap(), network_id);
        assert_eq!(
            restarted.reserve(id, member, &route, &target, true),
            Err(SeatError::RequestExpired)
        );
        assert_eq!(restarted.inspect().unwrap().held, 1);
        restarted.release(&claim).unwrap();
        restarted
            .reserve(RequestId::generate(), member, &route, &target, true)
            .unwrap();
        assert_eq!(restarted.inspect().unwrap().held, 1);
    }

    /// Time one managed reserve through durable commit on a real-time clock.
    /// Each operation rechecks a published policy and a live session against
    /// one node with 1,000 serving replicas. Selection, heartbeat refreshes and
    /// releases are outside the timed interval. Report nearest-rank percentiles.
    #[test]
    #[ignore = "explicit managed reservation latency measurement"]
    fn managed_reservation_latency_1000_replicas() {
        use std::time::Instant;

        use atoll_routing::RuleSet;

        use crate::PublishRoutingPolicy;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network_id = NetworkId::generate();
        let (mut report, scope) = lobby_directory(&store, network_id, Timestamp::now(), 1000);
        let member = store
            .write(|tx| {
                let now = Timestamp::now();
                PublishRoutingPolicy {
                    network_id,
                    expected_revision: 0,
                    policy: RuleSet::default(),
                }
                .preview(tx, &store, Boundary::Installation, now)?
                .commit(tx)?;
                Ok(connect_member(tx, network_id, now)?)
            })
            .unwrap();
        let directory = store
            .read(|tx| Ok(admission_directory(tx, network_id, Timestamp::now())?))
            .unwrap();
        assert_eq!(directory.len(), 1000);
        assert!(directory.iter().all(|r| r.ready && !r.blocked));
        let authority = Authority::managed(store.clone(), network_id);
        let route = RouteRequest::default();
        let target = directory.last().unwrap();
        let mut samples = Vec::with_capacity(500);
        for i in 0..520 {
            let now = Timestamp::now();
            if now.duration_since(report.at).unwrap_or_default() >= Duration::from_secs(10) {
                report.at = store
                    .write(|tx| {
                        Ok(report
                            .heartbeat
                            .preview(tx, &store, scope, now)?
                            .commit(tx)?)
                    })
                    .unwrap();
            }
            let id = RequestId::generate();
            let start = Instant::now();
            let claim = authority.reserve(id, member, &route, target, true).unwrap();
            let elapsed = start.elapsed();
            authority.release(&claim).unwrap();
            if i >= 20 {
                samples.push(elapsed);
            }
        }
        samples.sort_unstable();
        println!(
            "Managed reserve (1,000 replicas, 1 node, 20 warm-ups, 500 samples, {} {}): p50 {:?}, p99 {:?}",
            std::env::consts::ARCH,
            std::env::consts::OS,
            samples[249],
            samples[494]
        );
    }

    #[test]
    fn new_samples_replace_the_same_bucket_and_wrap_after_thirty_slots() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network_id = NetworkId::generate();
        let node_id = NodeId::generate();
        let start = "2026-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let mut sample = sample(network_id, node_id, start);
        let latest = NodeHealth {
            network_id,
            node_id,
        };
        store
            .write(|tx| {
                assert!(latest.latest(tx)?.is_none());
                for seconds in [0, 9, 10, 300] {
                    sample.at = start.checked_add(Duration::from_secs(seconds)).unwrap();
                    sample.commit(tx)?;
                    assert_eq!(latest.latest(tx)?.unwrap().at, sample.at);
                    let slot = (seconds / 10) as i64 % SLOTS;
                    assert_eq!(
                        tx.get(SAMPLES, &(network_id, node_id, slot))?
                            .unwrap()
                            .value,
                        sample
                    );
                }
                assert_eq!(
                    tx.get(SAMPLES, &(network_id, node_id, 0))?
                        .unwrap()
                        .value
                        .at,
                    sample.at
                );
                assert_eq!(
                    tx.get(SAMPLES, &(network_id, node_id, 1))?
                        .unwrap()
                        .value
                        .at,
                    start.checked_add(Duration::from_secs(10)).unwrap()
                );
                assert!(tx.get(SAMPLES, &(network_id, node_id, 2))?.is_none());
                // Legacy stores have cursors and samples but no latest-slot pointer.
                tx.delete(LATEST, &(network_id, node_id), None)?;
                assert_eq!(latest.latest(tx)?.unwrap().at, sample.at);
                sample.commit(tx)?;
                assert!(tx.get(LATEST, &(network_id, node_id))?.is_some());
                // Never resurrect an older heartbeat after losing the current one.
                tx.delete(SAMPLES, &(network_id, node_id, 0), None)?;
                assert!(latest.latest(tx).is_err());
                Ok(())
            })
            .unwrap();
    }
}
