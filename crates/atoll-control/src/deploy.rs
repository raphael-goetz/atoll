//! Operator-driven, one-for-one lobby replacement. The serving assignment
//! keeps its immutable revision until the admission writer changes both roles.

use atoll_store::{ReadTransaction, Store};
use atoll_types::{ApiError, GroupId, InstanceId, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Assignment, Boundary, Change, Group, GroupKind, Heartbeat, Instance, Intent,
    ListInstances, NodeHealth, Phase, Policy, Prepared, RuntimeReport, WorldPolicy,
    commands::stage,
    conflict, invalid, maps, missing,
    planner::{Constraints, simulate},
    repository::Snapshot,
    scaling,
};

/// Absolute gates for the isolated process. Zero measurements cannot pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CanaryLimits {
    /// Maximum time from assignment to the first Ready transition, in seconds.
    pub max_startup_seconds: u32,
    /// Maximum observed whole tick in nanoseconds.
    pub max_tick_ns: u64,
    /// Maximum resident memory in bytes.
    pub max_rss_bytes: u64,
    /// Required tick rate in thousandths per second.
    pub min_tps_milli: u32,
}

impl CanaryLimits {
    pub(crate) fn validate(self) -> Result<(), ApiError> {
        if self.max_startup_seconds == 0
            || self.max_tick_ns == 0
            || self.max_rss_bytes == 0
            || !(1..=20_000).contains(&self.min_tps_milli)
        {
            return Err(invalid(
                "limits",
                "Supply positive canary limits with a tick-rate floor at most 20000",
            ));
        }
        Ok(())
    }

    pub(crate) fn failure(self, runtime: &RuntimeReport) -> Option<CanaryFailure> {
        let metrics = &runtime.metrics;
        if metrics.tick_ns > self.max_tick_ns {
            Some(CanaryFailure::Tick)
        } else if metrics.rss_bytes > self.max_rss_bytes {
            Some(CanaryFailure::Memory)
        } else if metrics.tps_milli < self.min_tps_milli {
            Some(CanaryFailure::Rate)
        } else {
            None
        }
    }
}

/// First sampled regression, retained even if a later heartbeat is healthy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CanaryFailure {
    /// A tick exceeded its budget.
    Tick,
    /// Resident memory exceeded its budget.
    Memory,
    /// Tick rate dropped below the floor.
    Rate,
}

/// One pending deployment. The group revision stays on the serving lobby.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Canary {
    /// Serving replica at the start of this trial.
    pub serving: InstanceId,
    /// Exact serving lifetime that can be retired.
    pub serving_generation: u64,
    /// Isolated replica.
    pub candidate: InstanceId,
    /// Exact isolated lifetime to promote or cancel.
    pub generation: u64,
    /// Candidate revision of the same template.
    pub revision: u64,
    /// Immutable gates supplied when this trial began.
    pub limits: CanaryLimits,
    /// A regression requires cancellation and a new trial.
    pub halted: Option<CanaryFailure>,
}

impl Canary {
    pub(crate) fn matches(&self, a: &Assignment) -> bool {
        a.id == self.candidate && a.generation == self.generation
    }

    fn verify(&self, instance: &Instance) -> Result<(), ApiError> {
        let Some(runtime) = &instance.runtime else {
            return Err(conflict("Wait for a live candidate heartbeat"));
        };
        if self.halted.is_some() || self.limits.failure(runtime).is_some() {
            return Err(conflict(
                "Canary limits breached. Cancel this trial before retrying",
            ));
        }
        if runtime.metrics.rss_bytes == 0 || runtime.metrics.tick_ns == 0 {
            return Err(conflict("Canary memory or tick evidence is missing"));
        }
        let first = |phase| {
            instance
                .transitions
                .iter()
                .find(|t| {
                    t.generation == self.generation
                        && t.node_id == instance.assignment.node_id
                        && t.phase == phase
                })
                .map(|t| t.at)
        };
        let elapsed = first(Phase::Assigned)
            .zip(first(Phase::Ready))
            .and_then(|(start, end)| end.duration_since(start));
        if elapsed.is_none_or(|d| {
            d > std::time::Duration::from_secs(u64::from(self.limits.max_startup_seconds))
        }) {
            return Err(conflict("Missing or excessive canary startup time"));
        }
        Ok(())
    }
}

// A heartbeat cannot admit a canary. Only the first observed breach changes
// the group, once, in the same transaction as the authenticated observation.
pub(crate) fn check_heartbeat(
    state: &mut Snapshot,
    heartbeat: &Heartbeat,
) -> Result<Vec<(InstanceId, CanaryFailure)>, ApiError> {
    let mut halted = Vec::new();
    for health in &heartbeat.instances {
        let Some(report) = &health.runtime else {
            continue;
        };
        let assignment = state
            .desired
            .assignments
            .get(&health.instance_id)
            .ok_or_else(|| missing("Unknown assignment"))?;
        if health.ready
            && assignment.phase(&state.observed) == Phase::Ready
            && let Some(candidate) = state
                .desired
                .groups
                .get_mut(&assignment.group_id)
                .and_then(|g| g.canary.as_mut())
            && candidate.matches(assignment)
            && candidate.halted.is_none()
            && let Some(failure) = candidate.limits.failure(report)
        {
            candidate.halted = Some(failure);
            halted.push((assignment.id, failure));
            state.dirty = true;
        }
    }
    Ok(halted)
}

/// Reserve one extra process, without changing admission to the serving lobby.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BeginCanary {
    /// Owning network.
    pub network_id: NetworkId,
    /// Fixed group of one read-only lobby.
    pub group_id: GroupId,
    /// Expected currently serving template revision.
    pub expected_revision: u64,
    /// Different retained revision of the same template, including older revisions.
    pub revision: u64,
    /// Gates checked before admitting the new process.
    pub limits: CanaryLimits,
}

fn active(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    group_id: GroupId,
    now: Timestamp,
) -> Result<Vec<Instance>, ApiError> {
    Ok(ListInstances {
        network_id: s.desired.network.id,
        group_id: Some(group_id),
    }
    .project_snapshot(tx, s, now, true, std::convert::identity)?
    .into_iter()
    .filter(|i| !i.phase.terminal())
    .collect())
}

fn group_mut(s: &mut Snapshot, id: GroupId) -> Result<&mut Group, ApiError> {
    s.desired
        .groups
        .get_mut(&id)
        .ok_or_else(|| missing("Unknown lobby group"))
}

impl Change for BeginCanary {
    type Output = Group;

    fn secret_grants(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<Vec<String>, ApiError> {
        scope.network(self.network_id)?;
        crate::repository::revision_grants(tx, self.network_id, self.group_id, self.revision)
    }

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Group>, ApiError> {
        scope.network(self.network_id)?;
        self.limits.validate()?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let group = s.desired.group(self.group_id)?.clone();
        if group.kind != GroupKind::Lobby
            || !matches!(group.policy, Policy::Fixed { replicas: 1 })
            || group.manual.is_some_and(|m| m.expires_at > now)
            || group.canary.is_some()
            || group
                .rollout
                .as_ref()
                .is_some_and(crate::Rollout::pauses_scaling)
        {
            return Err(conflict(
                "Select one fixed lobby without a manual override or pending canary",
            ));
        }
        if group.revision != self.expected_revision || group.revision == self.revision {
            return Err(conflict(
                "Check the current and proposed template revisions",
            ));
        }
        let before = s.desired.manifest(group.template_id, group.revision)?;
        let after = s.desired.manifest(group.template_id, self.revision)?;
        after.validate_group(group.kind, &group.capacity)?;
        if before.world != WorldPolicy::ReadOnly
            || after.world != WorldPolicy::ReadOnly
            || before.pack != after.pack
            || before.content_release != after.content_release
            || before.map.is_some()
            || after.map.is_some()
            || maps::has_binding(tx, self.network_id, group.template_id, group.revision)?
            || maps::has_binding(tx, self.network_id, group.template_id, self.revision)?
        {
            return Err(invalid(
                "revision",
                "Use read-only lobbies without map bindings or changes to content or packs",
            ));
        }
        // Both rollback and upgrade inputs must still be verifiable.
        before.validate_runtime(store, self.network_id)?;
        after.validate_runtime(store, self.network_id)?;
        let current = active(tx, &s, self.group_id, now)?;
        let [serving] = current.as_slice() else {
            return Err(conflict(
                "Wait for one serving lobby and all earlier process exits",
            ));
        };
        let old = &serving.assignment;
        if old.template_id != group.template_id
            || old.revision != group.revision
            || serving.phase != Phase::Ready
            || !serving.routing_replica(now).ready
        {
            return Err(conflict(
                "Wait for the current lobby to be ready and routable",
            ));
        }
        let guard = Constraints {
            target: 2,
            ready: [old.id].into(),
            required_node: Some(old.node_id),
            ..Default::default()
        };
        // Project the new revision only for the extra process. Existing
        // reservations continue to use their own immutable assignment pins.
        group_mut(&mut s, self.group_id)?.revision = self.revision;
        let plan = simulate(
            &s.desired,
            &s.observed,
            self.group_id,
            now,
            None,
            Some(&guard),
            |node_id| {
                NodeHealth {
                    network_id: self.network_id,
                    node_id,
                }
                .latest_sample(tx)
            },
        )?;
        let staged = group_mut(&mut s, self.group_id)?;
        staged.revision = group.revision;
        if let [Action::Start(candidate)] = plan.actions.as_slice() {
            staged.canary = Some(Canary {
                serving: old.id,
                serving_generation: old.generation,
                candidate: candidate.id,
                generation: candidate.generation,
                revision: self.revision,
                limits: self.limits,
                halted: None,
            });
        } else if plan.blocked.is_empty() {
            return Err(conflict("A canary needs exactly one additional assignment"));
        }
        let output = staged.clone();
        let mut impact = stage(&mut s, plan, now)?;
        impact.changes["canary"] = json!(output.canary);
        impact.changes["serving_revision"] = json!(group.revision);
        impact
            .recovery
            .push("Cancel the canary to keep the serving revision".into());
        Ok(s.prepare_group(output, impact))
    }
}

/// Decide one exact canary lifetime. The operation name selects the action.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FinishCanary<const PROMOTE: bool> {
    /// Owning network.
    pub network_id: NetworkId,
    /// Pending group.
    pub group_id: GroupId,
    /// Candidate instance returned by group.deploy.begin.
    pub candidate: InstanceId,
    /// Generation returned by group.deploy.begin.
    pub generation: u64,
}

impl<const PROMOTE: bool> Change for FinishCanary<PROMOTE> {
    type Output = Group;

    fn secret_grants(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<Vec<String>, ApiError> {
        if !PROMOTE {
            return Ok(Vec::new());
        }
        scope.network(self.network_id)?;
        let state = Snapshot::load(tx, self.network_id)?;
        let group = state.desired.group(self.group_id)?;
        let canary = group
            .canary
            .as_ref()
            .filter(|c| c.candidate == self.candidate && c.generation == self.generation)
            .ok_or_else(|| conflict("No matching pending canary generation"))?;
        Ok(state
            .desired
            .manifest(group.template_id, canary.revision)?
            .secrets
            .clone())
    }

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Group>, ApiError> {
        scope.network(self.network_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let group = group_mut(&mut s, self.group_id)?;
        // Clear isolation only in this private preview. A rejection discards
        // the whole snapshot. Promotion commits routing and drain together.
        let canary = group
            .canary
            .take()
            .filter(|c| c.candidate == self.candidate && c.generation == self.generation)
            .ok_or_else(|| conflict("No matching pending canary generation"))?;
        let previous = group.revision;
        if PROMOTE {
            group.revision = canary.revision;
        }
        let output = group.clone();
        let current = active(tx, &s, self.group_id, now)?;
        let command = if PROMOTE {
            s.desired
                .manifest(output.template_id, output.revision)?
                .validate_runtime(store, self.network_id)?;
            let candidate = current
                .iter()
                .find(|i| canary.matches(&i.assignment))
                .ok_or_else(|| conflict("Missing canary lifetime"))?;
            if current.len() != 2
                || s.desired
                    .nodes
                    .get(&candidate.assignment.node_id)
                    .is_none_or(|n| n.cordoned)
                || candidate.assignment.revision != canary.revision
                || !current.iter().all(|i| i.routing_replica(now).ready)
                || !current.iter().any(|i| {
                    i.assignment.id == canary.serving
                        && i.assignment.generation == canary.serving_generation
                        && i.assignment.revision == previous
                })
            {
                return Err(conflict(
                    "Both original and candidate lifetimes must be ready and current",
                ));
            }
            canary.verify(candidate)?;
            scaling::verify_cutover(
                tx,
                &s,
                self.group_id,
                now,
                [canary.serving, canary.candidate],
            )?;
            (canary.serving, canary.serving_generation, Intent::Drain)
        } else {
            scaling::verify_candidate_idle(tx, &s, self.group_id, now, canary.candidate)?;
            (canary.candidate, canary.generation, Intent::Stop)
        };
        let mut plan = simulate(
            &s.desired,
            &s.observed,
            self.group_id,
            now,
            Some(command),
            None,
            |_| Ok(None),
        )?;
        // The extra process consumes resources throughout the trial, but it
        // never contributes a second lobby's worth of admission capacity.
        let ready = u32::from(current.iter().any(|i| {
            i.assignment.id == canary.serving
                && i.phase == Phase::Ready
                && i.routing_replica(now).ready
        }));
        plan.before = crate::Totals::new(&output, plan.before.replicas, ready);
        plan.after = crate::Totals::new(&output, plan.after.replicas, ready);
        let mut impact = stage(&mut s, plan, now)?;
        s.dirty = true;
        impact.changes["canary"] = json!(canary);
        impact.changes["previous_revision"] = json!(previous);
        impact.changes["serving_revision"] = json!(output.revision);
        if PROMOTE {
            impact.recovery.push(format!(
                "After confirmed exit, begin another canary for revision {previous}"
            ));
        }
        Ok(s.prepare_group(output, impact))
    }
}
