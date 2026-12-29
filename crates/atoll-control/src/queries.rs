use std::collections::btree_map::{BTreeMap, Entry};

use atoll_store::{BlobError, BlobId, ReadTransaction, Storage, Store};
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, NetworkId, NodeId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Assignment, Boundary, Environment, Group, GroupKind, Manifest, Network, Node, NodeHealth,
    Phase, PortRange, Query, RuntimeReport, Template, Transition, forbidden, invalid,
    repository::{DESIRED, HISTORY, NETWORKS, Snapshot},
};

/// List the networks visible in this boundary.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListNetworks {}

impl Query for ListNetworks {
    type Output = Vec<Network>;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        match scope {
            // Read only the authorized row. Decoding the installation index
            // would make even a one-network lookup scale with every tenant.
            Boundary::Network(id) => {
                return Ok(tx
                    .get(DESIRED, &id)?
                    .map(|r| r.value.network)
                    .into_iter()
                    .collect());
            }
            Boundary::Installation => {}
            _ => return Err(forbidden()),
        }
        Ok(tx
            .get(NETWORKS, &())?
            .map(|r| r.value)
            .unwrap_or_default()
            .into_values()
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
/// Group policy plus the controller target at the time of this read.
#[derive(Serialize, JsonSchema)]
pub struct ListedGroup {
    /// Published group configuration.
    #[serde(flatten)]
    pub group: Group,
    /// Current effective target including tickets and schedules.
    pub target: u32,
}

/// List groups and effective targets in one network snapshot.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListGroups {
    /// Owning network.
    pub network_id: NetworkId,
}

impl Query for ListGroups {
    type Output = Vec<ListedGroup>;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        scope.network(self.network_id)?;
        let now = Timestamp::now();
        let s = Snapshot::load(tx, self.network_id)?;
        s.desired
            .groups
            .values()
            .map(|group| {
                let target = crate::scaling::current_target(tx, &s, group, now)?;
                Ok(ListedGroup {
                    group: group.clone().with_latest_placement(tx, self.network_id)?,
                    target,
                })
            })
            .collect()
    }
}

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
        let group = Snapshot::load(tx, self.network_id)?
            .desired
            .group(self.group_id)?
            .clone();
        Ok(if matches!(scope, Boundary::Group(_)) {
            group.without_placement_details()
        } else {
            group.with_latest_placement(tx, self.network_id)?
        })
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
    /// Running a lobby candidate that cannot receive admissions.
    #[serde(default)]
    pub canary: bool,
    /// Replaced by a rollout and finishing its active match. Closed to new admissions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retiring: bool,
    /// The process hosts one round at a time. A login without a named target never enters it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclusive: bool,
    /// Spectator ceiling from this assignment's immutable template, within the connection cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectator_limit: Option<u32>,
    /// Assigned release, updated with the heartbeat that acknowledges a live
    /// activation. A server reports the release it verified as `runtime.release`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_release: Option<atoll_types::ReleaseId>,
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
        let mut instances = self.at(tx, scope, Timestamp::now())?;
        for instance in &mut instances {
            if let Some(runtime) = &mut instance.runtime {
                runtime.hide_profile();
            }
        }
        Ok(instances)
    }
}

/// Admission reads the current observations in the seat transaction.
/// Only the management operation needs the per-instance history journals.
pub(crate) fn admission_directory(
    tx: &impl ReadTransaction,
    network_id: NetworkId,
    now: Timestamp,
) -> Result<Vec<atoll_routing::Replica>, ApiError> {
    ListInstances {
        network_id,
        group_id: None,
    }
    .project(tx, now, false, |instance| instance.routing_replica(now))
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
        self.project(tx, now, true, std::convert::identity)
    }

    fn project<T>(
        &self,
        tx: &impl ReadTransaction,
        now: Timestamp,
        include_history: bool,
        project: impl Fn(Instance) -> T,
    ) -> Result<Vec<T>, ApiError> {
        let s = Snapshot::load(tx, self.network_id)?;
        self.project_snapshot(tx, &s, now, include_history, project)
    }

    pub(crate) fn project_snapshot<T>(
        &self,
        tx: &impl ReadTransaction,
        s: &Snapshot,
        now: Timestamp,
        include_history: bool,
        project: impl Fn(Instance) -> T,
    ) -> Result<Vec<T>, ApiError> {
        if let Some(id) = self.group_id {
            s.desired.group(id)?;
        }
        let mut instances = Vec::with_capacity(s.desired.assignments.len());
        let mut latest = BTreeMap::new();
        for a in s.desired.assignments.values() {
            if self.group_id.is_none_or(|id| id == a.group_id) {
                let manifest = s
                    .desired
                    .templates
                    .get(&a.template_id)
                    .and_then(|template| template.revisions.get(&a.revision));
                let mut instance = Instance {
                    content_release: manifest.and_then(|manifest| manifest.content_release),
                    group_kind: s.desired.groups.get(&a.group_id).map(|group| group.kind),
                    canary: s
                        .desired
                        .group(a.group_id)?
                        .canary
                        .as_ref()
                        .is_some_and(|c| c.matches(a)),
                    retiring: s
                        .desired
                        .group(a.group_id)?
                        .rollout
                        .as_ref()
                        .is_some_and(|r| r.retiring(a)),
                    exclusive: manifest.is_some_and(|m| m.capacity.exclusive_rounds == 1),
                    spectator_limit: manifest
                        .and_then(|manifest| manifest.capacity.custom.get("spectators").copied()),
                    phase: a.phase(&s.observed),
                    live_at: None,
                    runtime: None,
                    runtime_at: None,
                    transitions: if include_history {
                        tx.get(HISTORY, &(self.network_id, a.id))?
                            .map(|row| row.value)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    },
                    assignment: a.clone(),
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
                            .latest(tx)?,
                        ),
                    };
                    // Snapshot::record commits this head with the history row.
                    let transition = if include_history {
                        instance.transitions.last()
                    } else {
                        s.observed.get(&instance.assignment.id)
                    };
                    if let Some(transition) = transition
                        && let Some(sample) = sample.as_mut()
                        && let Some((at, health)) = sample.take(&instance, transition)
                    {
                        instance.live_at = Some(at);
                        if health.current_runtime(at, now).is_some() {
                            instance.runtime = health.runtime;
                            instance.runtime_at = Some(at);
                        }
                    }
                }
                instances.push(project(instance));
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
    /// The agent understands and enforces checkpoint instructions before launch.
    #[serde(default)]
    pub world_recovery: bool,
}

/// Everything required to adopt or launch this lifetime.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Work {
    /// Current instruction and generation fence.
    #[serde(flatten)]
    pub assignment: Assignment,
    /// Cancellation cursor to echo only after earlier live offers have settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawal: Option<u64>,
    /// Mandatory world verification or restore, bound to this assignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_change: Option<crate::WorldChange>,
    /// Most recent operation on this generation. The runtime acknowledges its sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arena_command: Option<crate::ArenaCommand>,
    /// Last operation on this development session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_command: Option<crate::DevCommand>,
    /// Permanent identity of the map whose revision the manifest pins. Absent
    /// without a published map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_id: Option<atoll_world::MapId>,
    /// Reviewed scene map when the server loads a private lighting copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>", regex(pattern = "^[0-9a-f]{64}$"))]
    pub reviewed_map: Option<BlobId>,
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
    /// Host limits, deployment boundary and ports available to this agent.
    /// Stopped writers waiting for an in-place replacement retain their ports.
    pub node: Node,
    /// Persist only after applying the complete snapshot.
    pub generation: u64,
    /// If true, retain the previous snapshot unchanged.
    pub unchanged: bool,
    /// Nonterminal assignments, empty for an unchanged response.
    pub assignments: Vec<Work>,
}

// Stopped writers no longer appear in Work. Hide their reserved ports so
// the agent can find a real spare instead of repeatedly offering one of them.
fn agent_node(s: &Snapshot, id: NodeId) -> Result<Node, ApiError> {
    let mut node = s.desired.nodes.get(&id).ok_or_else(forbidden)?.clone();
    let mut held = s.desired.stopped_writer_ports(&s.observed, id);
    if held.is_empty() {
        return Ok(node);
    }
    // Older controllers could already have given the port to a live peer.
    // Keep that instruction valid until it exits. Restart still checks it.
    for a in s.desired.assignments.values() {
        if a.node_id == id && !a.phase(&s.observed).terminal() {
            held.remove(&a.port);
        }
    }
    'ranges: for PortRange { mut first, last } in std::mem::take(&mut node.ports) {
        for &port in held.range(first..=last) {
            if first < port {
                node.ports.push(PortRange {
                    first,
                    last: port - 1,
                });
            }
            if port == last {
                continue 'ranges;
            }
            first = port + 1;
        }
        node.ports.push(PortRange { first, last });
    }
    Ok(node)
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
                    let instruction = crate::rollout::reload::instruction(&s.desired, a)?;
                    let group = s.desired.group(a.group_id)?;
                    if a.intent == crate::Intent::Run {
                        s.desired.check_dev_environment(group)?;
                    }
                    let world_change = group
                        .rollout
                        .as_ref()
                        .map(|r| r.world_change(a))
                        .transpose()?
                        .flatten();
                    // Older agents ignore unrecognized Work fields. Never
                    // give one a launch it cannot execute safely.
                    if world_change.is_some() && !self.world_recovery {
                        continue;
                    }
                    let (map_id, reviewed_map) = crate::maps::assigned_map(tx, a)?;
                    assignments.push(Work {
                        withdrawal: crate::rollout::reload::withdrawal(&s.desired, a)?,
                        world_change,
                        arena_command: s.desired.arena_command(a),
                        dev_command: s.desired.dev_command(a),
                        phase: a.phase(&s.observed),
                        observed_at: s.observed.get(&a.id).ok_or_else(forbidden)?.at,
                        manifest: crate::maps::assigned_manifest(tx, &s.desired, &instruction)?,
                        assignment: instruction,
                        map_id,
                        reviewed_map,
                        environment: group.environment.clone(),
                    });
                }
            }
        }
        Ok(Assignments {
            node: agent_node(&s, self.node_id)?,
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
    /// Only the two pins in this generation's development reload command can
    /// be fetched in addition to the launch manifest and content release.
    pub fn is_reload_pin(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<bool, ApiError> {
        let state = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
        let desired = &state.desired;
        let Some(assignment) = desired.assignments.get(&self.instance_id).filter(|a| {
            a.node_id == self.node_id
                && a.generation == self.generation
                && a.intent == crate::Intent::Run
                && !a.phase(&state.observed).terminal()
        }) else {
            return Ok(false);
        };
        let Some(command) = desired.dev_command(assignment) else {
            return Ok(false);
        };
        let crate::DevAction::Reload {
            build, manifest, ..
        } = command.action
        else {
            return Ok(false);
        };
        let group = desired.group(assignment.group_id)?;
        desired.check_dev_environment(group)?;
        Ok(group.kind == GroupKind::Dev
            && (self.digest == build || self.digest == manifest)
            && desired
                .templates
                .get(&assignment.template_id)
                .is_some_and(|template| {
                    template.revisions.values().any(|revision| {
                        revision.distro == "dev"
                            && revision.game == Some(build)
                            && revision.game_manifest == Some(manifest)
                    })
                }))
    }

    /// Verify the generation and exact map selection before reading the
    /// publication. Only the deployment graph crosses this boundary.
    pub fn arena_objects(&self, store: &Store, scope: Boundary) -> Result<Vec<Vec<u8>>, ApiError> {
        store.read(|tx| {
            let state = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
            let assignment = state
                .desired
                .assignments
                .get(&self.instance_id)
                .filter(|a| {
                    a.node_id == self.node_id
                        && a.generation == self.generation
                        && a.intent == crate::Intent::Run
                        && !a.phase(&state.observed).terminal()
                })
                .ok_or_else(forbidden)?;
            let manifest = crate::maps::assigned_manifest(tx, &state.desired, assignment)?;
            if !matches!(
                manifest.check_profile()?,
                GroupKind::Lobby | GroupKind::Arena | GroupKind::Dev
            ) || manifest.map != Some(self.digest)
            {
                return Err(forbidden().into());
            }
            Ok(())
        })?;
        atoll_world::MapStore::new(store.clone())
            .arena_objects(self.instance_id, self.generation, self.digest)
            .map_err(|error| {
                tracing::warn!(instance = %self.instance_id, map = %self.digest, %error, "the map of a match cannot be sent");
                let reason = ApiError::from(error).message;
                ApiError::new(
                    ErrorCode::NotFound,
                    format!("The map of this match cannot be sent: {reason}"),
                )
            })
    }

    /// The running lifetime's manifest, for callers that authorize further
    /// pins of the same assignment, such as its content release.
    pub fn assigned(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<Manifest, ApiError> {
        crate::content::assigned(
            tx,
            scope,
            (self.network_id, self.node_id),
            (self.instance_id, self.generation),
        )
    }

    /// Authorize before opening the blob. The store verifies its digest on read.
    pub fn fetch(&self, store: &Store, scope: Boundary) -> Result<Vec<u8>, ApiError> {
        store.read(|tx| {
            let manifest = self.assigned(tx, scope)?;
            if !manifest.retained_blobs().any(|pin| pin == self.digest)
                && !(manifest.distro == "dev" && self.is_reload_pin(tx, scope)?)
            {
                return Err(forbidden().into());
            }
            Ok(())
        })?;
        self.read_blob(store)
    }

    /// Read an already authorized pin. The store verifies its digest on read.
    pub fn read_blob(&self, store: &Store) -> Result<Vec<u8>, ApiError> {
        match store.blobs().get(self.digest) {
            Ok(bytes) => Ok(bytes),
            Err(BlobError::Corrupt) => Err(crate::missing("Assigned artifact failed verification")),
            Err(BlobError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                // A node fetches the map root as a direct pin before asking
                // for its world tree. A private lighting copy lives only in
                // that tree. Verify the generation and graph off the reader.
                let derived = store.read(|tx| {
                    Ok(
                        atoll_world::MapStore::instance_pin(tx, self.instance_id, self.generation)?
                            .is_some_and(|pin| {
                                pin.revision == self.digest && pin.source() != self.digest
                            }),
                    )
                })?;
                if derived {
                    let maps = atoll_world::MapStore::new(store.clone());
                    let objects =
                        maps.arena_objects(self.instance_id, self.generation, self.digest)?;
                    if let Some(root) = objects
                        .into_iter()
                        .find(|bytes| BlobId::digest(bytes) == self.digest)
                    {
                        return Ok(root);
                    }
                }
                Err(crate::missing("Assigned artifact is unavailable"))
            }
            Err(other) => Err(atoll_store::Error::from(other).into()),
        }
    }
}
