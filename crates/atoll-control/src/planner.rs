//! Deterministic simulation. A port and its resource reservation survive a
//! cancellation or drain until the node confirms exit for that generation.

use std::collections::{BTreeMap, BTreeSet};

use atoll_types::{ApiError, GroupId, InstanceId, NodeId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Assignment, Desired, Group, Intent, Node, Observed, Phase, Policy, Resources, child_id,
    conflict, invalid, missing,
};

/// Bound the work and output of a single group operation.
pub const MAX_REPLICAS: u32 = 4096;

/// A desired instruction, never a request to spawn inside the transaction.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    /// Reserve a new lifetime.
    Start(Assignment),
    /// Withdraw from admission.
    Drain(Assignment),
    /// Request shutdown.
    Stop(Assignment),
}

impl Action {
    /// Placement after applying this instruction.
    pub fn assignment(&self) -> &Assignment {
        match self {
            Self::Start(a) | Self::Drain(a) | Self::Stop(a) => a,
        }
    }
}

/// Capacity of replicas intended to serve, separate from ready capacity.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Totals {
    /// Desired running assignments, including starts.
    pub replicas: u32,
    /// Currently ready, unallocated processes accepting new work.
    pub ready: u32,
    /// Limits once the requested starts are ready.
    pub capacity: BTreeMap<String, u64>,
    /// Limits available for new admissions right now.
    pub ready_capacity: BTreeMap<String, u64>,
}

impl Totals {
    fn new(group: &Group, replicas: u32, ready: u32) -> Self {
        let c = &group.capacity;
        let scaled = |count: u32| {
            [
                ("players", c.players),
                ("matches", c.matches),
                ("exclusive_rounds", c.exclusive_rounds),
            ]
            .into_iter()
            .chain(c.custom.iter().map(|(name, limit)| (name.as_str(), *limit)))
            .map(|(name, limit)| (name.to_owned(), u64::from(limit) * u64::from(count)))
            .collect()
        };
        Self {
            replicas,
            ready,
            capacity: scaled(replicas),
            ready_capacity: scaled(ready),
        }
    }
}

/// Complete simulation for one group. Blocked requests are never partially committed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Reconciliation {
    /// The group governed by this decision.
    pub group_id: GroupId,
    /// Policy target, including any unexpired override.
    pub target: u32,
    /// Capacity before these actions.
    pub before: Totals,
    /// Capacity after feasible actions, before any new readiness reports.
    pub after: Totals,
    /// Ordered, generation-specific instructions.
    pub actions: Vec<Action>,
    /// Limiting resources for an infeasible placement.
    pub blocked: Vec<String>,
    /// No host purchases in v0. Unknown when a required host price is missing.
    pub incremental_monthly_cents: Option<u64>,
}

impl Policy {
    pub(crate) fn validate(self) -> Result<(), ApiError> {
        match self {
            Self::Fixed { replicas } if replicas <= MAX_REPLICAS => Ok(()),
            Self::ReadyBuffer { ready, max } if ready <= max && max <= MAX_REPLICAS => Ok(()),
            _ => Err(invalid(
                "policy",
                "Check the ready buffer and the 4096 replica ceiling",
            )),
        }
    }
}

impl Group {
    pub(crate) fn target(&self, allocated: u32, now: Timestamp) -> Result<u32, ApiError> {
        self.policy.validate()?;
        if let Some(manual) = self.manual.filter(|m| m.expires_at > now) {
            let limit = match self.policy {
                Policy::ReadyBuffer { max, .. } => max,
                Policy::Fixed { .. } => MAX_REPLICAS,
            };
            if manual.replicas > limit {
                return Err(invalid(
                    "replicas",
                    "Manual target exceeds the policy ceiling",
                ));
            }
            return Ok(manual.replicas);
        }
        Ok(match self.policy {
            Policy::Fixed { replicas } => replicas,
            Policy::ReadyBuffer { ready, max } => ready.saturating_add(allocated).min(max),
        })
    }
}

#[derive(Default)]
struct Used {
    cpu: u64,
    memory: u64,
}

impl Used {
    fn reserve(&mut self, resources: Resources) {
        self.cpu += u64::from(resources.cpu_millis);
        self.memory += u64::from(resources.memory_mib);
    }

    fn limit(&self, ceiling: Resources, extra: Resources) -> Option<&'static str> {
        if self.cpu + u64::from(extra.cpu_millis) > u64::from(ceiling.cpu_millis) {
            Some("CPU")
        } else if self.memory + u64::from(extra.memory_mib) > u64::from(ceiling.memory_mib) {
            Some("memory")
        } else {
            None
        }
    }
}

struct Host<'a> {
    node: &'a Node,
    ambiguous_environment: bool,
    used: Used,
    ports: BTreeSet<u16>,
    last: u16,
}

impl Host<'_> {
    fn reserve(&mut self, peak: Resources, environment: &str) -> Result<u16, &'static str> {
        if self.node.enrollment_id.is_some() {
            return Err("pending enrollment");
        }
        if self.ambiguous_environment
            || self
                .node
                .environment
                .as_deref()
                .is_some_and(|e| e != environment)
        {
            return Err("environment");
        }
        if self.node.cordoned {
            return Err("cordoned");
        }
        if let Some(limit) = self.used.limit(self.node.capacity, peak) {
            return Err(limit);
        }
        let next = self.last.checked_add(1).ok_or("ports")?;
        let port = self
            .node
            .ports
            .iter()
            .flat_map(|r| r.first.max(next)..=r.last)
            .find(|port| !self.ports.contains(port))
            .ok_or("ports")?;
        self.last = port;
        self.used.reserve(peak);
        Ok(port)
    }
}

struct Reservations<'a> {
    network: Used,
    nodes: BTreeMap<NodeId, Host<'a>>,
}

impl<'a> Reservations<'a> {
    fn load(desired: &'a Desired, observed: &Observed) -> Result<Self, ApiError> {
        let mut network = Used::default();
        network.reserve(desired.network.headroom);
        let mut nodes: BTreeMap<_, _> = desired
            .nodes
            .iter()
            .map(|(&id, node)| {
                let mut used = Used::default();
                used.reserve(node.headroom);
                (
                    id,
                    Host {
                        node,
                        ambiguous_environment: node.environment.is_none()
                            && desired.environments.len() > 1,
                        used,
                        ports: BTreeSet::new(),
                        last: 0,
                    },
                )
            })
            .collect();

        for a in desired.assignments.values() {
            let phase = a.phase(observed);
            if phase.terminal() {
                continue;
            }
            let host = nodes
                .get_mut(&a.node_id)
                .ok_or_else(|| missing("Unknown assigned node"))?;
            let profile = desired.manifest(a.template_id, a.revision)?.resources;
            let reserved = match phase {
                Phase::Pending | Phase::Assigned | Phase::Preparing | Phase::Starting => {
                    profile.startup
                }
                _ => profile.steady,
            };
            network.reserve(reserved);
            host.used.reserve(reserved);
            host.ports.insert(a.port);
        }
        Ok(Self { network, nodes })
    }

    fn place(
        &mut self,
        ceiling: Resources,
        peak: Resources,
        environment: &str,
    ) -> Result<(NodeId, u16), Vec<String>> {
        if let Some(limit) = self.network.limit(ceiling, peak) {
            return Err(vec![format!(
                "Network {limit} budget exceeded during startup"
            )]);
        }
        if self.nodes.is_empty() {
            return Err(vec!["No registered nodes".into()]);
        }
        let mut reasons = Vec::new();
        for (&id, node) in &mut self.nodes {
            match node.reserve(peak, environment) {
                Ok(port) => {
                    self.network.reserve(peak);
                    return Ok((id, port));
                }
                Err(reason) => reasons.push(format!("{id} limited by {reason}")),
            }
        }
        Err(reasons)
    }
}

/// A retry keeps its existing port but must reacquire the startup peak, even
/// when other groups have used the capacity freed at the last ready report.
pub(crate) fn can_restart(
    desired: &Desired,
    observed: &Observed,
    a: &Assignment,
) -> Result<bool, ApiError> {
    let reservations = Reservations::load(desired, observed)?;
    let host = reservations
        .nodes
        .get(&a.node_id)
        .ok_or_else(|| missing("Unknown node"))?;
    let profile = desired.manifest(a.template_id, a.revision)?.resources;
    let extra = if matches!(a.phase(observed), Phase::Ready | Phase::Allocated) {
        Resources {
            cpu_millis: profile.startup.cpu_millis - profile.steady.cpu_millis,
            memory_mib: profile.startup.memory_mib - profile.steady.memory_mib,
        }
    } else {
        Resources::default()
    };
    Ok(!host.node.cordoned
        && host.used.limit(host.node.capacity, extra).is_none()
        && reservations
            .network
            .limit(desired.network.budget, extra)
            .is_none())
}

/// Simulate basic placement with lifecycle observations only. Stale generations
/// cannot free reservations or satisfy ready-buffer demand. For live scaling,
/// use [crate::scaling::ScalingPlan], which also reads the seat ledger, runtime
/// leases, idle evidence, counters, queue tickets and schedule.
pub fn reconcile(
    desired: &Desired,
    observed: &Observed,
    group_id: GroupId,
    now: Timestamp,
) -> Result<Reconciliation, ApiError> {
    simulate(desired, observed, group_id, now, None, None)
}

#[derive(Default)]
pub(crate) struct Constraints {
    pub target: u32,
    pub retire: BTreeSet<InstanceId>,
    pub expired: BTreeSet<InstanceId>,
    pub ready: BTreeSet<InstanceId>,
}

pub(crate) fn simulate(
    desired: &Desired,
    observed: &Observed,
    group_id: GroupId,
    now: Timestamp,
    command: Option<(InstanceId, u64, Intent)>,
    guard: Option<&Constraints>,
) -> Result<Reconciliation, ApiError> {
    let group = desired.group(group_id)?;
    let manifest = desired.manifest(group.template_id, group.revision)?;
    manifest.validate_group(group.kind, &group.capacity)?;
    let mut serving = Vec::new();
    let mut exited = Vec::new();
    let mut exiting = 0;
    let mut allocated = 0;
    let mut ready = 0;
    for a in desired
        .assignments
        .values()
        .filter(|a| a.group_id == group_id)
    {
        let phase = a.phase(observed);
        if phase.terminal() {
            exited.push(a);
        } else if a.intent != Intent::Run {
            exiting += 1;
        } else {
            allocated += u32::from(phase == Phase::Allocated);
            ready += u32::from(phase == Phase::Ready);
            serving.push((a, phase));
        }
    }
    let target = if let Some(g) = guard {
        ready = g.ready.len() as u32;
        g.target
    } else {
        group.target(allocated, now)?
    };
    let count = serving.len() as u32;
    let before = Totals::new(group, count, ready);
    let mut after = count;
    let mut actions = Vec::new();
    let mut blocked = Vec::new();
    let mut retire = |a: &Assignment, phase: Phase, intent| {
        if a.intent == intent {
            return;
        }
        if a.intent == Intent::Run {
            after -= 1;
            ready -= u32::from(phase == Phase::Ready);
        }
        let assignment = Assignment {
            intent,
            ..a.clone()
        };
        actions.push(if intent == Intent::Drain {
            Action::Drain(assignment)
        } else {
            Action::Stop(assignment)
        });
    };

    if let Some((id, generation, intent)) = command {
        let a = desired
            .assignments
            .get(&id)
            .filter(|a| a.group_id == group_id)
            .ok_or_else(|| missing("Unknown instance in group"))?;
        let phase = a.phase(observed);
        if a.generation != generation
            || phase.terminal()
            || (a.intent == Intent::Stop && intent == Intent::Drain)
        {
            return Err(conflict("Instance generation or shutdown state changed"));
        }
        retire(a, phase, intent);
    } else if let Some(g) = guard
        && !g.expired.is_empty()
    {
        for (a, phase) in serving
            .into_iter()
            .filter(|(a, _)| g.expired.contains(&a.id))
        {
            retire(a, phase, Intent::Stop);
        }
    } else if count > target {
        // Cancel unfinished starts before withdrawing ready or allocated work.
        serving.sort_by_key(|(_, phase)| match phase {
            Phase::Allocated => 2,
            Phase::Ready => 1,
            _ => 0,
        });
        for (a, phase) in serving
            .into_iter()
            .filter(|(a, _)| guard.is_none_or(|g| g.retire.contains(&a.id)))
            .take((count - target) as usize)
        {
            let intent = if matches!(phase, Phase::Ready | Phase::Allocated) {
                Intent::Drain
            } else {
                Intent::Stop
            };
            retire(a, phase, intent);
        }
    } else if count + exiting < target {
        let mut reservations = Reservations::load(desired, observed)?;
        // Prefer the lifetime that just exited over slots retired by an
        // earlier scale-down, so an intentional move retains its identity.
        exited.sort_by_key(|a| observed.get(&a.id).map(|status| status.at));
        let mut ordinal = count + exiting + exited.len() as u32;
        for _ in count + exiting..target {
            let (node_id, port) = match reservations.place(
                desired.network.budget,
                manifest.resources.startup,
                &group.environment,
            ) {
                Ok(placement) => placement,
                Err(reasons) => {
                    blocked = reasons;
                    break;
                }
            };
            let (id, generation) = if let Some(previous) = exited.pop() {
                (
                    previous.id,
                    previous
                        .generation
                        .checked_add(1)
                        .ok_or_else(|| conflict("Instance generation exhausted"))?,
                )
            } else {
                let key = child_id(group_id.into_ulid().into(), "replica", &ordinal.to_string());
                ordinal += 1;
                (InstanceId::from_ulid(key.into()), 1)
            };
            actions.push(Action::Start(Assignment {
                id,
                group_id,
                node_id,
                generation,
                restarts: 0,
                port,
                intent: Intent::Run,
                template_id: group.template_id,
                revision: group.revision,
            }));
            after += 1;
        }
    }

    let priced = if blocked.is_empty() {
        actions.iter().all(|a| {
            desired
                .nodes
                .get(&a.assignment().node_id)
                .is_some_and(|n| n.monthly_cost_cents.is_some())
        })
    } else {
        !desired.nodes.is_empty()
            && desired
                .nodes
                .values()
                .all(|n| n.monthly_cost_cents.is_some())
    };
    Ok(Reconciliation {
        group_id,
        target,
        before,
        after: Totals::new(group, after, ready),
        actions,
        blocked,
        incremental_monthly_cents: priced.then_some(0),
    })
}
