//! Observations are independent of placement. A sample can neither create
//! routable capacity nor advance the assignment cursor.

use std::{collections::HashSet, time::Duration};

use atoll_store::{BlobId, ReadTransaction, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, Impact, InstanceId, NetworkId, NodeId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Boundary, Change, Instance, Intent, Phase, Prepared, Query, RuntimeReport, RuntimeRequirements,
    conflict, forbidden, invalid, missing, repository::Snapshot,
};

const SLOTS: i64 = 30;
const SAMPLES: Table<(NetworkId, NodeId, i64), HealthSample> = Table::new("control.health", 1);
const LAST_CURSOR: Table<(NetworkId, NodeId), u64> = Table::new("control.health_cursor", 1);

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
    /// Number of launches since the last operator reconciliation.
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
    /// Last assignment cursor processed by this node.
    pub generation: u64,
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

impl HealthSample {
    pub(crate) fn commit(&self, tx: &mut WriteTx) -> Result<(), ApiError> {
        let h = &self.heartbeat;
        let slot = self
            .at
            .into_jiff()
            .as_second()
            .div_euclid(10)
            .rem_euclid(SLOTS);
        tx.put(SAMPLES, &(h.network_id, h.node_id, slot), self, None)?;
        tx.put(LAST_CURSOR, &(h.network_id, h.node_id), &h.generation, None)?;
        Ok(())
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
    pub(crate) fn live_health<'a>(&self, latest: &'a HealthSample) -> Option<&'a InstanceHealth> {
        let a = &self.assignment;
        let transition = self.transitions.last()?;
        if latest.heartbeat.node_id != a.node_id
            || transition.generation != a.generation
            || transition.node_id != a.node_id
            || transition.phase != self.phase
            || latest.at < transition.at
            || self.phase.terminal()
        {
            return None;
        }
        latest
            .heartbeat
            .instances
            .iter()
            .find(|h| h.instance_id == a.id && h.generation == a.generation && h.live)
    }

    fn current_runtime<'a>(
        &self,
        latest: &'a HealthSample,
        now: Timestamp,
    ) -> Option<&'a RuntimeReport> {
        self.live_health(latest)?.current_runtime(latest.at, now)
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
        (self.assignment.intent == Intent::Run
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

fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_=".contains(&b))
}

impl Heartbeat {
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
                runtime.validate(&RuntimeRequirements::from(&manifest))?;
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
        let state = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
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
        let impact = Impact {
            resources: vec![self.node_id.to_string()],
            changes: json!({"generation": self.generation, "instances": self.instances.len()}),
            ..Impact::default()
        };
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
        self.samples(tx)
    }
}

impl NodeHealth {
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

    use atoll_store::Storage;
    use atoll_types::{GroupId, TemplateId};

    use super::*;
    use crate::{Assignment, RuntimePhase, Transition};

    fn sample(network_id: NetworkId, node_id: NodeId, start: Timestamp) -> HealthSample {
        HealthSample {
            at: start,
            heartbeat: Heartbeat {
                network_id,
                node_id,
                generation: 1,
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

    #[test]
    fn routing_requires_fresh_health_for_the_acknowledged_generation() {
        let now = Timestamp::now();
        let node_id = NodeId::generate();
        let mut instance = Instance {
            group_kind: Some(crate::GroupKind::Lobby),
            live_at: None,
            runtime: None,
            runtime_at: None,
            assignment: Assignment {
                id: InstanceId::generate(),
                group_id: GroupId::generate(),
                node_id,
                generation: 1,
                restarts: 0,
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
        };
        let mut history = [sample(NetworkId::generate(), node_id, now)];
        history[0].heartbeat.instances.push(InstanceHealth {
            instance_id: instance.assignment.id,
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
        });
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
        instance.group_kind = Some(crate::GroupKind::Build);
        assert_eq!(instance.routing_replica(now).phase, None);
        instance.group_kind = Some(crate::GroupKind::Game);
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
    fn new_samples_replace_the_same_bucket_and_wrap_after_thirty_slots() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network_id = NetworkId::generate();
        let node_id = NodeId::generate();
        let start = "2026-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let mut sample = sample(network_id, node_id, start);
        store
            .write(|tx| {
                for seconds in [0, 9, 10, 300] {
                    sample.at = start.checked_add(Duration::from_secs(seconds)).unwrap();
                    sample.commit(tx)?;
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
                Ok(())
            })
            .unwrap();
    }
}
