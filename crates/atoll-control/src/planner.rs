//! Deterministic simulation. A port and its resource reservation survive a
//! cancellation or drain until the node confirms exit for that generation.

use std::collections::{BTreeMap, BTreeSet};

use atoll_types::{ApiError, GroupId, InstanceId, NodeId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Assignment, Desired, Group, HealthSample, Intent, Observed, Phase, Policy, child_id, conflict,
    invalid, missing,
};

mod placement;
pub use placement::PlacementPolicy;
use placement::Reservations;
pub(crate) use placement::{can_restart, reserved, restart_blocker};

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
    pub(crate) fn new(group: &Group, replicas: u32, ready: u32) -> Self {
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

/// Complete simulation for one group. Reviewed changes commit all or nothing.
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
    /// Bounded explanation of the first placement and its alternatives.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placement: Vec<String>,
    /// Limiting resources for an infeasible placement.
    pub blocked: Vec<String>,
    // The conflict for a network operator includes host names and remaining
    // reservations. Do not copy it into group-scoped plans or saved receipts.
    #[serde(skip)]
    failure: Option<(usize, String)>,
    /// No host purchases in v0. Unknown when a required host price is missing.
    pub incremental_monthly_cents: Option<u64>,
}

impl Reconciliation {
    // The forecast may append a checkpoint, quarantine or rollout fence to
    // the placement diagnosis. Those also forbid starting the feasible batch.
    pub(crate) fn only_placement_blocked(&self) -> bool {
        self.failure
            .as_ref()
            .is_some_and(|(count, _)| *count == self.blocked.len())
    }

    /// Why this simulation cannot commit. The controller and callers with
    /// network read access may see the full explanation.
    pub fn placement_error(&self) -> Option<ApiError> {
        let (first, rest) = self.blocked.split_first()?;
        let (mut message, others) = match &self.failure {
            Some((count, detail)) => (
                format!("Placement blocked: {detail}"),
                self.blocked.get(*count..).unwrap_or_default(),
            ),
            None if first.starts_with("Placement blocked:") => (first.clone(), rest),
            None => (format!("Placement blocked. {first}"), rest),
        };
        for reason in others {
            if !message.ends_with('.') {
                message.push('.');
            }
            message.push(' ');
            message.push_str(reason);
        }
        let mut error = ApiError::new(atoll_types::ErrorCode::Conflict, message);
        if self.only_placement_blocked() {
            error.details = serde_json::json!({"placement_shortage": true});
        }
        Some(error)
    }

    // The read-only scaling view is also available to group-only callers.
    // Only network readers can see which hosts are full and by how much.
    pub(crate) fn for_read(mut self, scope: crate::Boundary) -> Self {
        if let Some((count, detail)) = self.failure.take()
            && !matches!(scope, crate::Boundary::Group(_))
        {
            self.blocked
                .splice(..count, [format!("Placement blocked: {detail}")]);
        }
        self
    }
}

/// Whether only placement prevented reconciliation. A supervisor can leave
/// this group to the replica controller while keeping management available.
pub fn is_placement_shortage(error: &ApiError) -> bool {
    error.code == atoll_types::ErrorCode::Conflict && error.details["placement_shortage"] == true
}

/// Keep the reason for a failed release visible without disclosing the
/// network's other workloads or node names to a narrower grant.
pub fn hide_placement_details(message: &mut String) {
    if message.starts_with("Placement blocked:") {
        *message = "Placement blocked. Ask a network operator to check capacity and ports.".into();
    }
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

/// Simulate basic placement with lifecycle observations only. Stale generations
/// cannot free reservations or satisfy ready-buffer demand. Without node
/// inventory, starts require one unconstrained bootstrap node. For live scaling,
/// use [crate::scaling::ScalingPlan], which also reads the seat ledger, runtime
/// leases, idle evidence, counters, queue tickets and schedule.
pub fn reconcile(
    desired: &Desired,
    observed: &Observed,
    group_id: GroupId,
    now: Timestamp,
) -> Result<Reconciliation, ApiError> {
    let group = desired.group(group_id)?;
    if group.canary.is_some()
        || group
            .rollout
            .as_ref()
            .is_some_and(crate::Rollout::pauses_scaling)
    {
        return Err(conflict("Scaling paused during a deployment"));
    }
    simulate(desired, observed, group_id, now, None, None, |_| Ok(None))
}

#[derive(Default)]
pub(crate) struct Constraints {
    pub target: u32,
    pub required_node: Option<NodeId>,
    pub retire: BTreeSet<InstanceId>,
    pub expired: BTreeSet<InstanceId>,
    pub ready: BTreeSet<InstanceId>,
    /// Running or starting without a player, seat, match or pending command.
    pub vacant: BTreeSet<InstanceId>,
}

pub(crate) fn simulate(
    desired: &Desired,
    observed: &Observed,
    group_id: GroupId,
    now: Timestamp,
    command: Option<(InstanceId, u64, Intent)>,
    guard: Option<&Constraints>,
    sample: impl Fn(NodeId) -> Result<Option<HealthSample>, ApiError>,
) -> Result<Reconciliation, ApiError> {
    let group = desired.group(group_id)?;
    let manifest = desired.manifest(group.template_id, group.revision)?;
    manifest.validate_group(group.kind, &group.capacity)?;
    if let Some(policy) = &group.placement {
        policy.validate()?;
    }
    let mut placement = Vec::new();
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
    let mut failure = None;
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
        let mut reservations = Reservations::load(desired, observed, group, now, None, sample)?;
        if let Some(id) = guard.and_then(|g| g.required_node) {
            reservations.restrict_to(id);
        }
        // Prefer the lifetime that just exited over slots retired by an
        // earlier scale-down, so an intentional move retains its identity.
        exited.sort_by_key(|a| observed.get(&a.id).map(|status| status.at));
        let mut ordinal = count + exiting + exited.len() as u32;
        for _ in count + exiting..target {
            let (node_id, port) = match reservations.place(
                desired.network.budget,
                manifest.resources.startup,
                exited.last().map(|a| a.node_id),
                &mut placement,
            ) {
                Ok(placement) => placement,
                Err((reasons, detail)) => {
                    blocked = reasons;
                    failure = Some((blocked.len(), detail));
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
                port_tries: 0,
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
        placement,
        blocked,
        failure,
        incremental_monthly_cents: priced.then_some(0),
    })
}
