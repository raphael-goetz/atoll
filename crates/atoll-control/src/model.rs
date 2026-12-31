use std::collections::BTreeMap;

use atoll_types::{
    ApiError, GroupId, InstanceId, NetworkId, NodeId, TemplateId, Timestamp, TokenId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Capacity, GroupKind, Manifest, Resources, missing};

/// Independent scheduling and identity boundary.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Network {
    /// Installation-unique identity.
    pub id: NetworkId,
    /// Operator-selected name.
    pub name: String,
    /// Aggregate process ceiling, including concurrent startup reservations.
    pub budget: Resources,
    /// Part of the ceiling reserved for non-game work.
    pub headroom: Resources,
}

/// A named deployment target within a network.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Environment {
    /// Stable network-local key.
    pub name: String,
    /// Require production approval for deployments and changes to replica counts.
    pub production: bool,
}

/// Inclusive process port interval.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PortRange {
    /// First usable port.
    pub first: u16,
    /// Last usable port.
    pub last: u16,
}

/// A registered host. No machine addresses or credential material are stored.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Node {
    /// Stable host identity.
    pub id: NodeId,
    /// Network-local name.
    pub name: String,
    /// Non-secret reference to this agent's delegated credential.
    pub credential_id: TokenId,
    /// Bootstrap credential. Until redeemed, no placements or polls are allowed.
    #[serde(default)]
    pub enrollment_id: Option<TokenId>,
    /// Restrict this agent to a single deployment environment.
    #[serde(default)]
    pub environment: Option<String>,
    /// Total resources.
    pub capacity: Resources,
    /// Reserved host resources.
    pub headroom: Resources,
    /// Assignable process ports, ordered and disjoint.
    pub ports: Vec<PortRange>,
    /// Fixed cost of the existing host, in monthly euro cents. Absent if unknown.
    pub monthly_cost_cents: Option<u64>,
    /// Prevent new placements while retaining existing assignments.
    pub cordoned: bool,
}

/// A template's append-only set of releases.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Template {
    /// Stable template identity.
    pub id: TemplateId,
    /// Network-local name.
    pub name: String,
    /// Immutable process inputs by one-based revision.
    pub revisions: BTreeMap<u64, Manifest>,
}

/// A publication receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Revision {
    /// Published template.
    pub template_id: TemplateId,
    /// One-based revision.
    pub revision: u64,
    /// Exact inputs to boot.
    pub manifest: Manifest,
}

/// A group has exactly one policy. Starting assignments already fill its buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Policy {
    /// Maintain an exact count.
    Fixed {
        /// Desired replicas, including zero.
        replicas: u32,
    },
    /// Keep a bounded number of free replicas above allocated demand.
    ReadyBuffer {
        /// Number of idle ready processes to keep warm.
        ready: u32,
        /// Hard replica ceiling including allocated processes.
        max: u32,
    },
}

/// Temporary precedence over a group's ordinary policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Override {
    /// Desired replica count.
    pub replicas: u32,
    /// Exclusive end of manual control.
    pub expires_at: Timestamp,
}

/// Desired set of replicas of a published revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Group {
    /// Stable across moves, scaling and controller restarts.
    pub id: GroupId,
    /// Network-local name.
    pub name: String,
    /// Deployment boundary.
    pub environment: String,
    /// Workload role.
    pub kind: GroupKind,
    /// Published template.
    pub template_id: TemplateId,
    /// Pinned revision, never an implicit latest revision.
    pub revision: u64,
    /// The published limits for one process.
    pub capacity: Capacity,
    /// Sole source of steady-state demand.
    pub policy: Policy,
    /// Seconds without a player or reservation before a development session drains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_idle_seconds: Option<u32>,
    /// Optional host requirements for every replica.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::PlacementPolicy>,
    /// Candidate lifetime isolated from admissions until promotion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canary: Option<crate::Canary>,
    /// Latest rolling upgrade. Running and halted rollouts pause scaling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollout: Option<crate::Rollout>,
    /// Counter and schedule settings for the group ready buffer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counter: Option<crate::scaling::CounterPolicy>,
    /// Optional time-bounded manual target.
    pub manual: Option<Override>,
    /// Kraken environment whose current release the group follows. Absent
    /// means the template revision's own content pin, which may be none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<crate::ContentPolicy>,
}

/// The controller's instruction for one process lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    /// Start or adopt this exact lifetime.
    Run,
    /// Close admissions and finish work before shutdown.
    Drain,
    /// Cancel startup or request shutdown, respecting the save policy.
    Stop,
}

/// Durable desired placement. The node must fence process lifetimes by generation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Assignment {
    /// Logical replica, reusable only after a confirmed exit.
    pub id: InstanceId,
    /// Parent group.
    pub group_id: GroupId,
    /// Host that owns this generation.
    pub node_id: NodeId,
    /// One-based process lifetime.
    pub generation: u64,
    /// Automatic restarts since an operator reconciled the server or it last
    /// stayed ready for ten minutes.
    #[serde(default)]
    pub restarts: u32,
    /// Ports in a row that another program had already taken. These tries have
    /// a limit of their own and do not count as restarts.
    #[serde(default)]
    pub port_tries: u32,
    /// Exclusive port reservation for this lifetime.
    pub port: u16,
    /// Current instruction.
    pub intent: Intent,
    /// Template chosen at assignment time.
    pub template_id: TemplateId,
    /// Immutable template revision. A live rollout keeps this generation
    /// while changing its release at the acknowledged tick boundary.
    pub revision: u64,
}

/// Observed lifecycle of one instance generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Requested.
    Pending,
    /// Resources reserved and available for polling.
    Assigned,
    /// Fetching and verifying inputs.
    Preparing,
    /// Process launched, readiness outstanding.
    Starting,
    /// Healthy and accepting work.
    Ready,
    /// Serving allocated work.
    Allocated,
    /// No new admissions.
    Draining,
    /// Final checkpoint in progress.
    Saving,
    /// Exit confirmed.
    Stopped,
    /// Failed launch or confirmed abnormal exit.
    Failed,
}

impl Phase {
    pub(crate) fn terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed)
    }

    pub(crate) fn can_report(self, next: Self, intent: Intent) -> bool {
        use Phase::*;
        if self.terminal() {
            return false;
        }
        match next {
            Pending | Assigned => false,
            Failed => true,
            Stopped => {
                matches!(self, Draining | Saving)
                    || (intent != Intent::Run && matches!(self, Assigned | Preparing | Starting))
                    || intent == Intent::Stop
            }
            Draining => intent != Intent::Run && matches!(self, Ready | Allocated),
            Saving => self == Draining,
            Preparing => self == Assigned && intent == Intent::Run,
            Starting => self == Preparing && intent == Intent::Run,
            Ready => matches!(self, Starting | Allocated) && intent == Intent::Run,
            Allocated => self == Ready && intent == Intent::Run,
        }
    }
}

/// Controller-timestamped observation. History is retained across moves.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Transition {
    /// Exact process lifetime.
    pub generation: u64,
    /// Reporting or assigned host.
    pub node_id: NodeId,
    /// Lifecycle after this transition.
    pub phase: Phase,
    /// Time accepted by the controller.
    pub at: Timestamp,
    /// Short diagnostic without logs or credential material.
    pub reason: String,
    /// Final engine acknowledgement, absent when no receipt was delivered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<crate::RuntimeOutcome>,
}

/// Current observations indexed separately from desired assignments.
pub type Observed = BTreeMap<InstanceId, Transition>;

/// A single network's complete placement input.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Desired {
    /// Network limits and identity.
    pub network: Network,
    /// Deployment targets by name.
    pub environments: BTreeMap<String, Environment>,
    /// Registered hosts.
    pub nodes: BTreeMap<NodeId, Node>,
    /// Retained publications.
    pub templates: BTreeMap<TemplateId, Template>,
    /// Desired workloads.
    pub groups: BTreeMap<GroupId, Group>,
    /// Current and last known placements, including generation fences.
    pub assignments: BTreeMap<InstanceId, Assignment>,
    /// Latest instruction for each managed arena. An old generation is never replayed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) arena_commands: BTreeMap<InstanceId, crate::ArenaCommand>,
    /// Settings awaiting the same health gates as their arena revision.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) arena_launches: BTreeMap<GroupId, crate::rollout::ArenaLaunch>,
    /// Settings of serving arena revisions, kept with their template history.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) arena_history: BTreeMap<GroupId, BTreeMap<u64, crate::rollout::ArenaLaunch>>,
    /// Only the last development instruction for each generation is offered.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) dev_commands: BTreeMap<InstanceId, crate::dev::DevDelivery>,
}

impl Desired {
    /// An empty network before its first host or workload.
    pub fn new(network: Network) -> Self {
        Self {
            network,
            environments: BTreeMap::new(),
            nodes: BTreeMap::new(),
            templates: BTreeMap::new(),
            groups: BTreeMap::new(),
            assignments: BTreeMap::new(),
            arena_commands: BTreeMap::new(),
            arena_launches: BTreeMap::new(),
            arena_history: BTreeMap::new(),
            dev_commands: BTreeMap::new(),
        }
    }

    pub(crate) fn group(&self, id: GroupId) -> Result<&Group, ApiError> {
        self.groups.get(&id).ok_or_else(|| missing("Unknown group"))
    }

    pub(crate) fn check_dev_environment(&self, group: &Group) -> Result<(), ApiError> {
        if group.kind == GroupKind::Dev
            && (group.environment != "dev"
                || self
                    .environments
                    .get(&group.environment)
                    .is_none_or(|env| env.production))
        {
            return Err(crate::invalid(
                "environment",
                "Development servers require the dev environment with production disabled",
            ));
        }
        Ok(())
    }

    pub(crate) fn manifest(&self, id: TemplateId, revision: u64) -> Result<&Manifest, ApiError> {
        self.templates
            .get(&id)
            .and_then(|t| t.revisions.get(&revision))
            .ok_or_else(|| missing("Unknown published template revision"))
    }
}

impl Assignment {
    pub(crate) fn phase(&self, observed: &Observed) -> Phase {
        observed
            .get(&self.id)
            .filter(|o| o.generation == self.generation && o.node_id == self.node_id)
            .map_or(Phase::Assigned, |o| o.phase)
    }
}
