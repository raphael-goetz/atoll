use std::collections::{BTreeMap, BTreeSet};

use atoll_routing::seats::{Role, Status};
use atoll_store::ReadTransaction;
use atoll_types::{ApiError, GroupId, InstanceId, Timestamp};
use schemars::JsonSchema;
use serde::Serialize;

use super::{
    DemandStage,
    controller::{idle_runtime, stabilized},
    demand::tickets,
    idle_default,
};
use crate::{
    Group, GroupKind, Intent, ListInstances, Phase, Policy, Reconciliation, RuntimeOutcome,
    WorldPolicy, admission,
    planner::{Constraints, simulate},
    repository::Snapshot,
};

/// Demand gauges and the calculation behind the current replica target.
#[derive(Default, Serialize, JsonSchema)]
pub struct Forecast {
    /// Development timeout in seconds. Absent for other workloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dev_idle_seconds: Option<u32>,
    /// Published unit selected by this policy.
    pub unit: String,
    /// Units per replica.
    pub limit: u32,
    /// Allocated units, including confirmed arrivals.
    pub occupied: u64,
    /// Pending seats and locked tickets, including reconnect grants.
    pub reserved: u64,
    /// Waiting demand with no current allocation.
    pub queued: u64,
    /// Extra units for anticipated arrivals.
    pub burst: u32,
    /// Empty replicas requested in addition to loaded replicas.
    pub warm_target: u32,
    /// Empty, healthy replicas with no holds.
    pub warm_ready: u32,
    /// Unfinished boots inside their lease.
    pub starting: u32,
    /// Replicas with a live runtime lease, including those currently full.
    pub healthy: u32,
    /// Replicas with an active session, game or allocation.
    pub busy: u32,
    /// Effective lower bound, including scheduled prewarming.
    pub minimum: u32,
    /// Explanation of policy precedence, saturation and deferred drains.
    pub reasons: Vec<String>,
}

impl Forecast {
    fn target(&mut self, group: &Group, now: Timestamp) -> Result<u32, ApiError> {
        let base = group.target(self.busy, now)?;
        if let Some(c) = &group.counter {
            self.minimum = c.minimum;
            self.burst = c.burst;
            if let Some(window) = c.schedule.iter().find(|w| w.start <= now && now < w.end) {
                self.minimum = self.minimum.max(window.minimum);
                self.reasons.push("Scheduled minimum active".into());
            }
        }
        if group.manual.is_some_and(|m| m.expires_at > now) {
            self.reasons.push("Temporary manual target active".into());
            return Ok(base);
        }
        let Policy::ReadyBuffer { ready, max } = group.policy else {
            self.reasons.push("Fixed replica target".into());
            return Ok(base);
        };
        self.warm_target = ready;
        let load = self.occupied + self.reserved + self.queued + u64::from(self.burst);
        let required = load
            .div_ceil(u64::from(self.limit))
            .max(u64::from(self.busy));
        let requested = (required + u64::from(ready)).max(u64::from(self.minimum));
        self.reasons.push(format!(
            "{load} {} at {} per replica, {} busy replicas and {ready} warm",
            self.unit, self.limit, self.busy
        ));
        if requested > u64::from(max) {
            self.reasons
                .push("Demand exceeds the replica ceiling".into());
        }
        Ok(requested.min(u64::from(max)) as u32)
    }
}

#[derive(Default)]
struct Load {
    occupied: u64,
    reserved: u64,
    active: bool,
    last_allocation: Option<Timestamp>,
}

fn loads(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    id: GroupId,
    now: Timestamp,
    f: &mut Forecast,
) -> Result<BTreeMap<InstanceId, Load>, ApiError> {
    let network = s.desired.network.id;
    let mut loads = BTreeMap::<InstanceId, Load>::new();
    let mut seat_ids = BTreeSet::new();
    let players = matches!(f.unit.as_str(), "players" | "participants" | "spectators");
    // A seat and its originating ticket are mutually exclusive in the
    // queue table, updated under this same network admission writer.
    if matches!(f.unit.as_str(), "players" | "matches" | "exclusive_rounds") {
        let policy = crate::queues::settings(tx, network)?.policy;
        f.queued += crate::queues::demand(tx, network, id, now, &f.unit, &policy)?;
        // A free slot is usable only if the smallest eligible roster fits.
        if f.unit == "matches"
            && f.queued > 0
            && let Some(room) = policy.rooms.iter().find(|r| r.group == id)
            && let Some(rules) = &room.matchmaking
        {
            let seats = s.desired.group(id)?.capacity.participant_seats();
            let minimum = room.minimum.min(rules.seats()).max(1);
            f.limit = f.limit.min((seats / minimum).max(1));
        }
    }
    if f.unit == "exclusive_rounds" || s.desired.group(id)?.kind == GroupKind::Dev {
        for (instance, generation) in crate::queues::load(tx, network)?.dedicated(id) {
            if s.desired.assignments.get(&instance).is_some_and(|a| {
                a.generation == generation && a.group_id == id && !a.phase(&s.observed).terminal()
            }) {
                let load = loads.entry(instance).or_default();
                // A development lease keeps the replica busy. Its players
                // already count through their tickets or seats.
                load.occupied = u64::from(f.unit == "exclusive_rounds");
                load.active = true;
            }
        }
    }
    for seat in admission::inspect(tx, network, now)?.reservations {
        let Ok(instance) = seat.target.replica.parse::<InstanceId>() else {
            continue;
        };
        let Some(a) = s.desired.assignments.get(&instance).filter(|a| {
            a.group_id == id
                && a.generation == seat.target.generation
                && !a.phase(&s.observed).terminal()
        }) else {
            continue;
        };
        let load = loads.entry(a.id).or_default();
        load.active = true;
        if !players
            || f.unit == "participants" && seat.role != Role::Participant
            || f.unit == "spectators" && seat.role != Role::Spectator
        {
            continue;
        }
        seat_ids.insert(seat.reservation);
        if seat.status == Status::Occupied {
            load.occupied += 1;
        } else {
            load.reserved += 1;
        }
    }
    for (key, t) in tickets(tx, network, id)? {
        if t.expires_at <= now {
            if let DemandStage::Allocated(instance, generation) = t.stage
                && s.desired
                    .assignments
                    .get(&instance)
                    .is_some_and(|a| a.generation == generation && a.group_id == id)
            {
                let load = loads.entry(instance).or_default();
                load.last_allocation = load.last_allocation.max(Some(t.expires_at));
            }
            continue;
        }
        let units = u64::from(t.units);
        if let DemandStage::Allocated(instance, generation) = t.stage {
            if s.desired
                .assignments
                .get(&instance)
                .is_some_and(|a| a.generation == generation && a.group_id == id)
            {
                let load = loads.entry(instance).or_default();
                load.active = true;
                if t.unit == f.unit && !seat_ids.contains(&key) {
                    load.occupied += units;
                }
            }
        } else if t.unit == f.unit && !seat_ids.contains(&key) {
            if t.stage == DemandStage::Queued {
                f.queued += units;
            } else {
                f.reserved += units;
            }
        }
    }
    Ok(loads)
}

struct Assessment {
    forecast: Forecast,
    limits: Constraints,
    quarantine: bool,
    unfinished_save: bool,
}

pub(crate) fn current_target(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    group: &Group,
    now: Timestamp,
) -> Result<u32, ApiError> {
    if matches!(group.policy, Policy::Fixed { .. }) && group.kind != GroupKind::Dev {
        return group.target(0, now);
    }
    Ok(assess(tx, s, group.id, now)?.limits.target)
}

// Rollouts pause scaling, but must still observe the same continuous idle
// window, pending commands and allocation holds as the scaling worker.
pub(crate) fn dev_retirable(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    group: GroupId,
    instance: InstanceId,
    now: Timestamp,
) -> Result<bool, ApiError> {
    Ok(assess(tx, s, group, now)?.limits.retire.contains(&instance))
}

fn assess(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    id: GroupId,
    now: Timestamp,
) -> Result<Assessment, ApiError> {
    let group = s.desired.group(id)?;
    let network = s.desired.network.id;
    let mut f = Forecast {
        unit: group
            .counter
            .as_ref()
            .map_or_else(|| "players".into(), |c| c.unit.clone()),
        limit: group.scaling_limit()?,
        ..Default::default()
    };
    let mut loads = loads(tx, s, id, now, &mut f)?;
    let mut limits = Constraints::default();
    let mut quarantine = false;
    let mut unfinished_save = false;
    let mut stale = 0;
    let dev = group.kind == GroupKind::Dev;
    let idle_seconds = if dev {
        let seconds = group.dev_idle_seconds.unwrap_or(super::DEV_IDLE_SECONDS);
        f.dev_idle_seconds = Some(seconds);
        seconds
    } else {
        group
            .counter
            .as_ref()
            .map_or_else(idle_default, |c| c.idle_seconds)
    };
    let mut serving = 0u32;
    // Creation is previewed before the group has a durable row.
    if s.desired.assignments.values().any(|a| a.group_id == id) {
        let list = ListInstances {
            network_id: network,
            group_id: Some(id),
        };
        for instance in list.project_snapshot(tx, s, now, false, std::convert::identity)? {
            let a = &instance.assignment;
            let phase = instance.phase;
            let Some(status) = s.observed.get(&a.id) else {
                continue;
            };
            if phase.terminal() {
                quarantine |= phase == Phase::Failed;
                unfinished_save |= a.intent == Intent::Drain
                    && s.desired.manifest(a.template_id, a.revision)?.world
                        == WorldPolicy::Writable
                    && !matches!(status.outcome, Some(RuntimeOutcome::Saved { .. }));
                continue;
            }
            if a.intent != Intent::Run {
                continue;
            }
            serving += 1;
            if matches!(
                phase,
                Phase::Pending | Phase::Assigned | Phase::Preparing | Phase::Starting
            ) {
                // Node startup deadlines handle normal failures. Fence stuck
                // assignments and wait for confirmed exit before a replacement.
                if now
                    .duration_since(status.at)
                    .is_some_and(|age| age.as_secs() >= 180)
                {
                    limits.expired.insert(a.id);
                } else {
                    f.starting += 1;
                    if loads.get(&a.id).is_none_or(|load| !load.active) {
                        limits.vacant.insert(a.id);
                    }
                }
                continue;
            }
            let mut load = loads.remove(&a.id).unwrap_or_default();
            if let Some(runtime) = instance.serving_runtime(now) {
                f.healthy += 1;
                let pending = s.desired.arena_command(a).filter(|cmd| {
                    runtime
                        .arena
                        .as_ref()
                        .and_then(|arena| arena.last_command)
                        .is_none_or(|ack| ack.sequence < cmd.sequence)
                });
                load.active |= pending.is_some();
                let observed = match f.unit.as_str() {
                    "matches" | "exclusive_rounds" => runtime.arena.as_ref().map(|arena| {
                        // Do not count declared slots that the serving arena
                        // cannot supply. During a rollout use the smaller limit.
                        f.limit = f.limit.min(u32::from(arena.capacity).max(1));
                        let starting = pending.is_some_and(|cmd| {
                            matches!(cmd.action, crate::ArenaAction::Create { .. })
                        });
                        (arena.matches.len() as u32 + u32::from(starting))
                            .min(u32::from(arena.capacity))
                    }),
                    "players" => runtime.connections,
                    "participants" => runtime.participants,
                    "spectators" => runtime
                        .connections
                        .zip(runtime.participants)
                        .map(|(n, p)| n.saturating_sub(p)),
                    _ => None,
                };
                // The heartbeat may already include an arrival still awaiting proof.
                // The ledger accounts for it until its matching confirmation.
                let extra = u64::from(observed.unwrap_or_default()).saturating_sub(load.reserved);
                load.occupied = load.occupied.max(extra);
                if phase == Phase::Ready && !load.active && idle_runtime(runtime, dev) {
                    f.warm_ready += 1;
                    limits.ready.insert(a.id);
                    limits.vacant.insert(a.id);
                    if stabilized(
                        tx,
                        network,
                        a.id,
                        a.generation,
                        load.last_allocation.map_or(status.at, |t| t.max(status.at)),
                        now,
                        idle_seconds,
                    )? {
                        limits.retire.insert(a.id);
                    }
                } else {
                    load.active = true;
                }
            } else {
                stale += 1;
            }
            f.busy += u32::from(load.active || phase == Phase::Allocated);
            f.occupied += load.occupied;
            f.reserved += load.reserved;
        }
    }
    if stale > 0 {
        f.reasons
            .push(format!("{stale} replicas await current health evidence"));
    }
    if !limits.expired.is_empty() {
        f.reasons
            .push("Startup lease expired, waiting for confirmed exit before replacement".into());
    }
    limits.target = f.target(group, now)?;
    if dev && !limits.retire.is_empty() {
        let expired = limits.retire.len() as u32;
        // A zero-warm buffer already drops idle sessions. Cutting its target
        // again would drain a server still needed by a waiting ticket.
        if matches!(group.policy, Policy::Fixed { .. })
            || group.manual.is_some_and(|m| m.expires_at > now)
        {
            limits.target = limits.target.min(serving.saturating_sub(expired));
        }
        if limits.target < serving {
            let draining = expired.min(serving - limits.target);
            f.reasons.push(format!(
                "{draining} development sessions idle for {idle_seconds} seconds. Drain them and release their capacity on exit"
            ));
        }
    }
    Ok(Assessment {
        forecast: f,
        limits,
        quarantine,
        unfinished_save,
    })
}

pub(crate) fn evaluate(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    id: GroupId,
    now: Timestamp,
    mode: super::Mode,
) -> Result<(Forecast, Reconciliation), ApiError> {
    let Assessment {
        forecast: mut f,
        mut limits,
        quarantine,
        unfinished_save,
    } = assess(tx, s, id, now)?;
    let rollout = s
        .desired
        .group(id)?
        .rollout
        .as_ref()
        .is_some_and(crate::Rollout::pauses_scaling);
    let paused = s.desired.group(id)?.canary.is_some() || rollout;
    if paused {
        // Keep the read-only scaling view useful during a deployment.
        // Changes are fenced separately in plan_group and run_once.
        limits.retire.clear();
        limits.expired.clear();
    }
    // Explicit fixed scaling may withdraw a live lobby. Even an empty arena
    // can own a round, so use the same retirement guard as automatic scaling.
    let group = s.desired.group(id)?;
    let guarded = mode != super::Mode::FixedScale
        || group.kind == GroupKind::Dev
        || s.desired
            .manifest(group.template_id, group.revision)?
            .distro
            == "arena";
    // The idle window is for sessions that nobody closes. An operator who asks
    // for fewer sessions only has to wait for the ones in use.
    if !paused && mode == super::Mode::FixedScale && group.kind == GroupKind::Dev {
        limits.retire.append(&mut limits.vacant);
    }
    let mut plan = simulate(
        &s.desired,
        &s.observed,
        id,
        now,
        None,
        guarded.then_some(&limits),
        |node_id| {
            crate::NodeHealth {
                network_id: s.desired.network.id,
                node_id,
            }
            .latest_sample(tx)
        },
    )?;
    if paused {
        plan.blocked.push(if rollout {
            "Scaling paused during a rollout. Inspect group.get".into()
        } else {
            "Scaling paused during a lobby canary. Inspect group.get".into()
        });
        return Ok((f, plan));
    }
    if guarded && plan.after.replicas > plan.target {
        f.reasons.push(
            "Scale-down deferred until idle and unreserved for the stabilization window".into(),
        );
    }
    if plan.after.replicas > plan.before.replicas {
        if let Some(reason) = crate::rollout::rollback_blocker(tx, &s.desired, id, group.revision)?
        {
            plan.blocked.push(format!(
                "{reason} Use game.launch with a different release."
            ));
        }
        if mode == super::Mode::Automatic && quarantine {
            plan.blocked
                .push("Failed generation requires operator reconciliation".into());
        }
        if unfinished_save {
            plan.blocked.push(
                "Writable world checkpoint unconfirmed, verify recovery before restart".into(),
            );
        }
    }
    Ok((f, plan))
}

pub(crate) fn verify_candidate_idle(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    id: GroupId,
    now: Timestamp,
    candidate: InstanceId,
) -> Result<(), ApiError> {
    let a = s
        .desired
        .assignments
        .get(&candidate)
        .ok_or_else(|| crate::missing("Unknown candidate"))?;
    if matches!(a.phase(&s.observed), Phase::Ready | Phase::Allocated)
        && a.intent == Intent::Run
        && !assess(tx, s, id, now)?.limits.ready.contains(&candidate)
    {
        return Err(crate::conflict(
            "Wait for a live, empty candidate before cancellation",
        ));
    }
    Ok(())
}

/// Use the same seat, ticket and live-runtime evidence as normal retirement.
/// Both lobby generations must be empty in the admission writer's snapshot.
pub(crate) fn verify_cutover(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    id: GroupId,
    now: Timestamp,
    pair: [InstanceId; 2],
) -> Result<(), ApiError> {
    let a = assess(tx, s, id, now)?;
    if a.forecast.reserved != 0
        || a.forecast.queued != 0
        || pair.iter().any(|id| !a.limits.ready.contains(id))
        || admission::inspect(tx, s.desired.network.id, now)?.suspended
    {
        return Err(crate::conflict(
            "Wait for both lobbies to be healthy and idle, with no reservations or pending work",
        ));
    }
    Ok(())
}
