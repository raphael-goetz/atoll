use std::collections::btree_map::{BTreeMap, Entry};

use atoll_store::{BlobError, BlobId, ReadTransaction, Storage, Store};
use atoll_types::{ApiError, GroupId, InstanceId, NetworkId, NodeId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Assignment, Boundary, Environment, Group, GroupKind, Manifest, Network, Node, NodeHealth,
    Phase, Query, RuntimeReport, Template, Transition, forbidden, invalid,
    repository::{HISTORY, NETWORKS, Snapshot},
};

/// List the networks visible in this boundary.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListNetworks {}

impl Query for ListNetworks {
    type Output = Vec<Network>;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        if !matches!(scope, Boundary::Installation | Boundary::Network(_)) {
            return Err(forbidden());
        }
        Ok(tx
            .get(NETWORKS, &())?
            .map(|r| r.value)
            .unwrap_or_default()
            .into_values()
            .filter(|n| scope.network(n.id).is_ok())
            .collect())
    }
}

macro_rules! network_list {
    ($name:ident, $output:ty, $field:ident) => {
        #[doc = concat!("List ", stringify!($field), " in one network.")]
        #[derive(Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            /// Owning network.
            pub network_id: NetworkId,
        }

        impl Query for $name {
            type Output = Vec<$output>;

            fn query(
                &self,
                tx: &impl ReadTransaction,
                scope: Boundary,
            ) -> Result<Self::Output, ApiError> {
                scope.network(self.network_id)?;
                Ok(Snapshot::load(tx, self.network_id)?
                    .desired
                    .$field
                    .into_values()
                    .collect())
            }
        }
    };
}

network_list!(ListEnvironments, Environment, environments);
network_list!(ListNodes, Node, nodes);
network_list!(ListTemplates, Template, templates);
network_list!(ListGroups, Group, groups);

/// Reference to an existing group.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupRef {
    /// Owning network.
    pub network_id: NetworkId,
    /// Desired group.
    pub group_id: GroupId,
}

impl Query for GroupRef {
    type Output = Group;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Group, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        Ok(Snapshot::load(tx, self.network_id)?
            .desired
            .group(self.group_id)?
            .clone())
    }
}

/// Inspect the current placement and its observation history.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Instance {
    /// Current desired placement.
    #[serde(flatten)]
    pub assignment: Assignment,
    /// Assigned workload role. Absent on older directory snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_kind: Option<GroupKind>,
    /// Latest matching observation.
    pub phase: Phase,
    /// Last matching live sample in the newest heartbeat, even if its lease has expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_at: Option<Timestamp>,
    /// Latest live server-link observation for this generation, including full servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimeReport>,
    /// Controller acceptance time of the runtime sample. Absent for stale observations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_at: Option<Timestamp>,
    /// Ordered transitions including earlier process generations.
    pub transitions: Vec<Transition>,
}

/// Select the network or a single group.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListInstances {
    /// Owning network.
    pub network_id: NetworkId,
    /// Required for group-scoped callers.
    pub group_id: Option<GroupId>,
}

impl Query for ListInstances {
    type Output = Vec<Instance>;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        self.at(tx, scope, Timestamp::now())
    }
}

impl ListInstances {
    pub(crate) fn at(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Vec<Instance>, ApiError> {
        match self.group_id {
            Some(id) => scope.group(self.network_id, id)?,
            None => scope.network(self.network_id)?,
        }
        let s = Snapshot::load(tx, self.network_id)?;
        if let Some(id) = self.group_id {
            s.desired.group(id)?;
        }
        let mut instances = Vec::new();
        let mut latest = BTreeMap::new();
        for a in s.desired.assignments.into_values() {
            if self.group_id.is_none_or(|id| id == a.group_id) {
                let mut instance = Instance {
                    group_kind: s.desired.groups.get(&a.group_id).map(|group| group.kind),
                    phase: a.phase(&s.observed),
                    live_at: None,
                    runtime: None,
                    runtime_at: None,
                    transitions: tx
                        .get(HISTORY, &(self.network_id, a.id))?
                        .map(|row| row.value)
                        .unwrap_or_default(),
                    assignment: a,
                };
                if !instance.phase.terminal() {
                    let node_id = instance.assignment.node_id;
                    let sample = match latest.entry(node_id) {
                        Entry::Occupied(entry) => entry.into_mut(),
                        Entry::Vacant(entry) => entry.insert(
                            NodeHealth {
                                network_id: self.network_id,
                                node_id,
                            }
                            .samples(tx)?
                            .pop(),
                        ),
                    };
                    if let Some(sample) = sample.as_ref()
                        && let Some(health) = instance.live_health(sample)
                    {
                        instance.live_at = Some(sample.at);
                        if let Some(runtime) = health.current_runtime(sample.at, now) {
                            instance.runtime = Some(runtime.clone());
                            instance.runtime_at = Some(sample.at);
                        }
                    }
                }
                instances.push(instance);
            }
        }
        Ok(instances)
    }
}

/// Poll for the complete current set of instructions for one enrolled agent.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Poll {
    /// Owning network.
    pub network_id: NetworkId,
    /// Must be bound to the calling node credential.
    pub node_id: NodeId,
    /// Last applied snapshot. Omit on restart for a complete resync.
    #[serde(default)]
    pub after: u64,
}

/// Everything required to adopt or launch this lifetime.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Work {
    /// Current instruction and generation fence.
    #[serde(flatten)]
    pub assignment: Assignment,
    /// Exact inputs to verify before launch.
    pub manifest: Manifest,
    /// Deployment boundary for local storage isolation.
    pub environment: String,
    /// Last accepted phase, so a reconnect need not guess which reports committed.
    pub phase: Phase,
    /// Controller timestamp of the last transition, including restart backoff.
    pub observed_at: Timestamp,
}

/// Full replacement snapshot unless the cursor was already current.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Assignments {
    /// Exact host limits, port ranges and deployment boundary.
    pub node: Node,
    /// Persist only after applying the complete snapshot.
    pub generation: u64,
    /// If true, retain the previous snapshot unchanged.
    pub unchanged: bool,
    /// Nonterminal assignments, empty for an unchanged response.
    pub assignments: Vec<Work>,
}

impl Query for Poll {
    type Output = Assignments;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Assignments, ApiError> {
        let s = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
        let generation = s.generation()?;
        if self.after > generation {
            return Err(invalid(
                "after",
                "Cursor ahead of controller. Request a full snapshot",
            ));
        }
        let unchanged = generation == self.after;
        let mut assignments = Vec::new();
        if !unchanged {
            for a in s.desired.assignments.values() {
                if a.node_id == self.node_id && !a.phase(&s.observed).terminal() {
                    assignments.push(Work {
                        phase: a.phase(&s.observed),
                        observed_at: s.observed.get(&a.id).ok_or_else(forbidden)?.at,
                        assignment: a.clone(),
                        manifest: crate::maps::assigned_manifest(tx, &s.desired, a)?,
                        environment: s.desired.group(a.group_id)?.environment.clone(),
                    });
                }
            }
        }
        Ok(Assignments {
            node: s
                .desired
                .nodes
                .get(&self.node_id)
                .ok_or_else(forbidden)?
                .clone(),
            generation,
            unchanged,
            assignments,
        })
    }
}

/// Retrieve one immutable artifact pinned to a current local assignment.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FetchArtifact {
    /// Network containing the deployment.
    pub network_id: NetworkId,
    /// Registered node requesting the file.
    pub node_id: NodeId,
    /// Exact instance requesting the bytes.
    pub instance_id: InstanceId,
    /// Reject retired, stopped or reassigned generations.
    pub generation: u64,
    /// Direct pin from the assignment manifest.
    #[schemars(with = "String")]
    pub digest: BlobId,
}

impl FetchArtifact {
    /// Authorize before opening the blob. The store verifies its digest on read.
    pub fn fetch(&self, store: &Store, scope: Boundary) -> Result<Vec<u8>, ApiError> {
        store.read(|tx| {
            let s = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
            let a = s
                .desired
                .assignments
                .get(&self.instance_id)
                .filter(|a| a.node_id == self.node_id)
                .ok_or_else(forbidden)?;
            if a.generation != self.generation
                || a.intent != crate::Intent::Run
                || a.phase(&s.observed).terminal()
            {
                return Err(crate::conflict("Assignment changed during artifact transfer").into());
            }
            if !crate::maps::assigned_manifest(tx, &s.desired, a)?
                .retained_blobs()
                .any(|pin| pin == self.digest)
            {
                return Err(forbidden().into());
            }
            Ok(())
        })?;
        store.blobs().get(self.digest).map_err(|error| match error {
            BlobError::Corrupt => crate::missing("Assigned artifact failed verification"),
            BlobError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => {
                crate::missing("Assigned artifact is unavailable")
            }
            other => atoll_store::Error::from(other).into(),
        })
    }
}
