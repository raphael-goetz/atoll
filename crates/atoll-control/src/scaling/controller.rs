use std::collections::{BTreeMap, BTreeSet};

use atoll_routing::Target;
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, GroupId, InstanceId, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Action, Desired, GroupKind, HealthSample, NodeHealth, Policy, Reconciliation, RuntimePhase,
    RuntimeReport, admission,
    commands::plan_group,
    repository::{NETWORKS, Snapshot},
};

// A missing sample or a lease gap starts the observation window from scratch.
// The row is bounded to the current lifetime of one logical replica.
#[derive(Serialize, Deserialize)]
struct Idle {
    generation: u64,
    since: Timestamp,
}

const IDLE: Table<(NetworkId, InstanceId), Idle> = Table::new("control.idle", 1);
const EVENTS: Table<(NetworkId, GroupId), ScaleEvents> = Table::new("control.scale_events", 1);

pub(super) fn idle_runtime(runtime: &RuntimeReport, dev: bool) -> bool {
    if runtime.phase != RuntimePhase::Ready
        || runtime.connections != Some(0)
        || runtime.participants != Some(0)
        || runtime.metrics.tick_count < 2
    {
        return false;
    }
    // A test match can run indefinitely after its last viewer leaves.
    if dev {
        return runtime
            .arena
            .as_ref()
            .is_none_or(|a| a.matches.iter().all(|m| m.players == 0));
    }
    runtime
        .arena
        .as_ref()
        .is_none_or(|arena| arena.matches.is_empty())
        && runtime
            .game_phase
            .as_deref()
            .is_none_or(|phase| matches!(phase, "waiting" | "idle" | "empty"))
}

pub(crate) fn reset_idle(
    tx: &mut WriteTx,
    network: NetworkId,
    id: InstanceId,
) -> atoll_store::Result<()> {
    if tx.get(IDLE, &(network, id))?.is_some() {
        tx.delete(IDLE, &(network, id), None)?;
    }
    Ok(())
}

pub(crate) fn record_idle(
    tx: &mut WriteTx,
    sample: &HealthSample,
    desired: &Desired,
) -> Result<(), ApiError> {
    let network = sample.heartbeat.network_id;
    let previous = NodeHealth {
        network_id: network,
        node_id: sample.heartbeat.node_id,
    }
    .latest(tx)?;
    let busy: BTreeSet<_> = admission::inspect(tx, network, sample.at)?
        .reservations
        .into_iter()
        .map(|seat| seat.target)
        .collect();
    for health in &sample.heartbeat.instances {
        let id = health.instance_id;
        let dev = desired
            .assignments
            .get(&id)
            .and_then(|a| desired.groups.get(&a.group_id))
            .is_some_and(|group| group.kind == GroupKind::Dev);
        if !health.live
            || !health.ready
            || !health
                .runtime
                .as_ref()
                .is_some_and(|r| idle_runtime(r, dev))
            || busy.contains(&Target {
                replica: id.to_string(),
                generation: health.generation,
            })
        {
            reset_idle(tx, network, id)?;
            continue;
        }
        let key = (network, id);
        if previous
            .as_ref()
            .is_some_and(|p| p.continuous(health, sample.at))
            && tx
                .get(IDLE, &key)?
                .is_some_and(|old| old.value.generation == health.generation)
        {
            continue;
        }
        tx.put(
            IDLE,
            &key,
            &Idle {
                generation: health.generation,
                since: sample.at,
            },
            None,
        )?;
    }
    Ok(())
}

pub(super) fn stabilized(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: InstanceId,
    generation: u64,
    ready_at: Timestamp,
    now: Timestamp,
    seconds: u32,
) -> Result<bool, ApiError> {
    Ok(tx.get(IDLE, &(network, id))?.is_some_and(|row| {
        let idle = row.value;
        idle.generation == generation
            && now
                .duration_since(idle.since.max(ready_at))
                .is_some_and(|age| age.as_secs() >= u64::from(seconds))
    }))
}

/// Persisted counters per group. No labels are keyed by session or player.
#[derive(Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
pub struct ScaleEvents {
    /// Generations requested through scaling.
    pub starts: u64,
    /// Graceful withdrawals.
    pub drains: u64,
    /// Development sessions drained because nobody was connected.
    #[serde(default)]
    pub dev_expirations: u64,
    /// Cancelled starts.
    pub cancellations: u64,
}

pub(super) fn events(
    tx: &impl ReadTransaction,
    network: NetworkId,
    group: GroupId,
) -> Result<ScaleEvents, ApiError> {
    Ok(tx
        .get(EVENTS, &(network, group))?
        .map(|row| row.value)
        .unwrap_or_default())
}

pub(crate) struct PendingEvents {
    group: GroupId,
    target: u32,
    delta: ScaleEvents,
}

impl PendingEvents {
    pub(crate) fn from_plan(plan: &Reconciliation, expiry: bool) -> Option<Self> {
        let mut delta = ScaleEvents::default();
        for action in &plan.actions {
            match action {
                Action::Start(_) => delta.starts += 1,
                Action::Drain(_) => delta.drains += 1,
                Action::Stop(_) => delta.cancellations += 1,
            }
        }
        if expiry {
            delta.dev_expirations = delta.drains;
        }
        (!plan.actions.is_empty()).then_some(Self {
            group: plan.group_id,
            target: plan.target,
            delta,
        })
    }

    pub(crate) fn commit(&self, tx: &mut WriteTx, network: NetworkId) -> Result<(), ApiError> {
        let mut total = events(tx, network, self.group)?;
        total.starts = total.starts.saturating_add(self.delta.starts);
        total.drains = total.drains.saturating_add(self.delta.drains);
        total.dev_expirations = total
            .dev_expirations
            .saturating_add(self.delta.dev_expirations);
        total.cancellations = total.cancellations.saturating_add(self.delta.cancellations);
        tx.put(EVENTS, &(network, self.group), &total, None)?;
        tx.append(
            "control.scaled",
            serde_json::json!({
                "network_id":network,"group_id":self.group,"target":self.target,"events":self.delta
            }),
        )?;
        Ok(())
    }
}

/// Run one controller pass on a blocking worker, returning per-group errors.
/// The approved policy bounds unattended actions. Each placement, reservation
/// recheck and generation fence shares the admission writer's transaction.
pub fn run_once(store: &Store, now: Timestamp) -> Result<BTreeMap<GroupId, ApiError>, ApiError> {
    let mut errors = BTreeMap::new();
    // An idle controller does not open a write transaction or generate an
    // audit event. Recompute every candidate after obtaining the writer.
    let groups = store.read(|tx| {
        let mut groups = Vec::new();
        if let Some(index) = tx.get(NETWORKS, &())? {
            for &network in index.value.keys() {
                let s = match Snapshot::load(tx, network) {
                    Ok(s) => s,
                    Err(error) => {
                        tracing::error!(%network, code = ?error.code, "deployment state unreadable, its groups do not scale");
                        continue;
                    }
                };
                for group in s.desired.groups.values() {
                    let id = group.id;
                    if group.canary.is_some()
                        || group
                            .rollout
                            .as_ref()
                            .is_some_and(crate::Rollout::pauses_scaling)
                    {
                        continue;
                    }
                    if let Policy::Fixed { replicas } = group.policy
                        && group.kind != GroupKind::Dev
                        && group.manual.is_none()
                    {
                        let mut running = s.desired.assignments.values().filter(|a| {
                            a.group_id == id
                                && a.intent == crate::Intent::Run
                                && !a.phase(&s.observed).terminal()
                        });
                        if running.clone().count() == replicas as usize
                            && running.all(|a| {
                                matches!(
                                    a.phase(&s.observed),
                                    crate::Phase::Ready | crate::Phase::Allocated
                                )
                            })
                        {
                            continue;
                        }
                    }
                    match super::evaluate(tx, &s, id, now, super::Mode::Automatic) {
                        Ok((_, plan)) if !plan.blocked.is_empty()
                            && (plan.actions.is_empty() || !plan.only_placement_blocked()) => {
                            if let Some(error) = plan.placement_error() {
                                errors.insert(id, error);
                            }
                        }
                        Ok((_, plan))
                            if !plan.actions.is_empty()
                                || group.manual.is_some_and(|m| m.expires_at <= now) =>
                        {
                            match crate::maps::MapChanges::for_scaling(
                                tx, store, &s.desired, group, &plan.actions,
                            ) {
                                Ok(maps) => groups.push((network, id, maps)),
                                Err(error) => {
                                    errors.insert(id, error);
                                }
                            }
                        }
                        Err(error) => {
                            errors.insert(id, error);
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(groups)
    })?;
    for (network, id, maps) in groups {
        if let Err(error) = place_group(store, network, id, now, maps) {
            errors.insert(id, error);
        }
    }
    Ok(errors)
}

fn place_group(
    store: &Store,
    network: NetworkId,
    id: GroupId,
    now: Timestamp,
    maps: crate::maps::MapChanges,
) -> Result<(), ApiError> {
    let place = |maps: crate::maps::MapChanges| -> Result<bool, ApiError> {
        let (current, shortage) = store.write(|tx| {
            // Map preparation and earlier groups may outlast a lease. A new
            // heartbeat can also have arrived while we waited for the writer.
            // Keep an explicitly advanced controller clock as a lower bound.
            let now = Timestamp::now().max(now);
            if !maps.selection_current(tx)? {
                return Ok((false, None));
            }
            let mut s = Snapshot::load(tx, network)?;
            s.maps = maps;
            let mut prepared = plan_group(
                s,
                tx,
                store,
                crate::Boundary::Installation,
                id,
                now,
                super::Mode::Automatic,
            )?;
            // Recheck the feasible batch and all safety fences on the writer.
            // Returning a shortage from inside this transaction would undo
            // the starts that can release their peaks for the next pass.
            let shortage = if prepared
                .scaling
                .as_ref()
                .is_some_and(|s| s.delta.starts > 0)
            {
                prepared.defer_placement_shortage()
            } else {
                None
            };
            prepared.commit(tx)?;
            Ok((true, shortage))
        })?;
        shortage.map_or(Ok(current), Err)
    };
    if place(maps)? {
        return Ok(());
    }

    // A competing variant moved while light was being prepared. Re-evaluate
    // this group alone, outside the writer. If the channels keep moving,
    // defer to the next pass so other groups still get a turn.
    let replacement = store.read(|tx| {
        let s = Snapshot::load(tx, network)?;
        let group = s.desired.group(id)?;
        let (_, plan) = super::evaluate(
            tx,
            &s,
            id,
            Timestamp::now().max(now),
            super::Mode::Automatic,
        )?;
        Ok(crate::maps::MapChanges::for_scaling(
            tx,
            store,
            &s.desired,
            group,
            &plan.actions,
        )?)
    })?;
    if !place(replacement)? {
        return Err(crate::conflict(
            "Lobby map channels changed again. Retry the placement",
        ));
    }
    Ok(())
}
