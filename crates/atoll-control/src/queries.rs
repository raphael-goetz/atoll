use atoll_store::ReadTransaction;
use atoll_types::{ApiError, GroupId, NetworkId, NodeId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Assignment, Boundary, Environment, Group, Manifest, Network, Node, Phase, Query, Template,
    Transition, forbidden, invalid,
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
    /// Latest matching observation.
    pub phase: Phase,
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
        match self.group_id {
            Some(id) => scope.group(self.network_id, id)?,
            None => scope.network(self.network_id)?,
        }
        let s = Snapshot::load(tx, self.network_id)?;
        if let Some(id) = self.group_id {
            s.desired.group(id)?;
        }
        let mut instances = Vec::new();
        for a in s.desired.assignments.into_values() {
            if self.group_id.is_none_or(|id| id == a.group_id) {
                instances.push(Instance {
                    phase: a.phase(&s.observed),
                    transitions: tx
                        .get(HISTORY, &(self.network_id, a.id))?
                        .map(|row| row.value)
                        .unwrap_or_default(),
                    assignment: a,
                });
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
}

/// Full replacement snapshot unless the cursor was already current.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Assignments {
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
                        assignment: a.clone(),
                        manifest: s.desired.manifest(a.template_id, a.revision)?.clone(),
                        environment: s.desired.group(a.group_id)?.environment.clone(),
                    });
                }
            }
        }
        Ok(Assignments {
            generation,
            unchanged,
            assignments,
        })
    }
}
