//! Single-writer replica control. Both operator plans and the periodic worker
//! evaluate the same policy against the admission writer's snapshot.

mod controller;
mod demand;
mod forecast;

use atoll_store::{ReadTransaction, Store};
use atoll_types::{ApiError, GroupId, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Boundary, Change, Group, GroupKind, Override, Policy, Prepared, Query, Reconciliation,
    commands::plan_group, invalid, missing, repository::Snapshot,
};

pub(crate) use controller::{PendingEvents, record_idle, reset_idle};
pub use controller::{ScaleEvents, run_once};
pub use demand::{DemandStage, DemandTicket, replace_demand};
pub use forecast::Forecast;
pub(crate) use forecast::{
    current_target, dev_retirable, evaluate, verify_candidate_idle, verify_cutover,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Automatic,
    Reconcile,
    // A non-expiring, explicit group.scale on a fixed group keeps the
    // operator workflow for intentionally withdrawing a live lobby.
    FixedScale,
}

impl Policy {
    /// Entry services and durable survival simulations stay online. A new
    /// development group starts one session, which can expire when empty.
    pub fn for_kind(kind: GroupKind) -> Self {
        match kind {
            GroupKind::Lobby
            | GroupKind::Limbo
            | GroupKind::Proxy
            | GroupKind::Survival
            | GroupKind::Dev => Self::Fixed { replicas: 1 },
            GroupKind::Build => Self::ReadyBuffer { ready: 0, max: 1 },
            GroupKind::Game | GroupKind::Arena => Self::ReadyBuffer { ready: 0, max: 8 },
        }
    }
}

/// A half-open UTC interval with a higher minimum replica count.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Window {
    /// Inclusive start. Include any desired pre-warming lead time.
    pub start: Timestamp,
    /// Exclusive end.
    pub end: Timestamp,
    /// Minimum replicas during this interval.
    pub minimum: u32,
}

/// Optional demand rules on the group's single ready-buffer policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CounterPolicy {
    /// One manifest capacity key, e.g. players, matches or exclusive_rounds.
    pub unit: String,
    /// Lower bound outside scheduled windows.
    #[serde(default)]
    pub minimum: u32,
    /// Additional group units to accommodate sudden arrivals.
    #[serde(default)]
    pub burst: u32,
    /// Sorted, non-overlapping intervals, at most 64.
    #[serde(default)]
    pub schedule: Vec<Window>,
    /// Seconds of continuously healthy, empty observations before draining.
    #[serde(default = "idle_default")]
    pub idle_seconds: u32,
}

fn idle_default() -> u32 {
    300
}

const DEV_IDLE_SECONDS: u32 = 1800;

impl crate::Desired {
    /// Whether players can wait for a lobby. One that starts on demand
    /// counts. Staff closed one that is fixed at zero.
    pub(crate) fn has_lobby(&self, now: Timestamp) -> bool {
        self.groups
            .values()
            .filter(|g| g.kind == GroupKind::Lobby)
            .any(|g| {
                g.manual
                    .is_some_and(|m| m.expires_at > now && m.replicas > 0)
                    || match g.policy {
                        Policy::Fixed { replicas } => replicas > 0,
                        Policy::ReadyBuffer { max, .. } => max > 0,
                    }
            })
    }

    // Older stores allowed dev in any environment and had no expiry field.
    // Project the same withdrawal on reads and writes so a poll, a route
    // lookup and a subsequent stop receipt agree even before the next write.
    pub(crate) fn restore_dev_policy(&mut self, observed: &crate::Observed) {
        let allowed = self
            .environments
            .get("dev")
            .is_some_and(|env| !env.production);
        for group in self
            .groups
            .values_mut()
            .filter(|g| g.kind == GroupKind::Dev)
        {
            let legacy = group.dev_idle_seconds.is_none();
            group.dev_idle_seconds.get_or_insert(DEV_IDLE_SECONDS);
            if group.environment != "dev" || !allowed {
                group.counter = None;
                group.manual = None;
                group.policy = Policy::Fixed { replicas: 0 };
                for a in self
                    .assignments
                    .values_mut()
                    .filter(|a| a.group_id == group.id)
                {
                    if !a.phase(observed).terminal() {
                        a.intent = crate::Intent::Stop;
                    }
                }
            } else if legacy
                && (group.counter.is_some()
                    || matches!(group.policy, Policy::ReadyBuffer { ready: 1.., .. }))
            {
                // Preserve active sessions, but a former minimum must not
                // immediately recreate them when the idle timeout elapses.
                let replicas = self
                    .assignments
                    .values()
                    .filter(|a| {
                        a.group_id == group.id
                            && a.intent == crate::Intent::Run
                            && !a.phase(observed).terminal()
                    })
                    .count() as u32;
                group.counter = None;
                group.policy = Policy::Fixed { replicas };
            }
        }
    }
}

impl Group {
    pub(crate) fn configure_idle(&mut self) -> Result<(), ApiError> {
        if self.kind == GroupKind::Dev {
            if !(1..=86400).contains(self.dev_idle_seconds.get_or_insert(DEV_IDLE_SECONDS)) {
                return Err(invalid(
                    "dev_idle_seconds",
                    "Use an idle timeout of 1–86400 seconds",
                ));
            }
            if matches!(self.policy, Policy::ReadyBuffer { ready: 1.., .. })
                || self.counter.is_some()
            {
                return Err(invalid(
                    "policy",
                    "Use a fixed count or an empty ready buffer for development sessions. Set dev_idle_seconds to control expiry",
                ));
            }
        } else if self.dev_idle_seconds.is_some() {
            return Err(invalid(
                "dev_idle_seconds",
                "Only development sessions expire",
            ));
        }
        Ok(())
    }

    pub(crate) fn scaling_limit(&self) -> Result<u32, ApiError> {
        self.policy.validate()?;
        let Some(c) = &self.counter else {
            return Ok(self.capacity.players.max(1));
        };
        let Policy::ReadyBuffer { max, .. } = self.policy else {
            return Err(invalid(
                "counter",
                "A fixed count cannot also have a demand policy",
            ));
        };
        let limit = match c.unit.as_str() {
            "players" => self.capacity.players,
            "matches" => self.capacity.matches,
            "exclusive_rounds" => self.capacity.exclusive_rounds,
            key => self.capacity.custom.get(key).copied().unwrap_or_default(),
        };
        if limit == 0 {
            return Err(invalid(
                "counter.unit",
                "Select a positive published capacity counter",
            ));
        }
        if !(1..=86400).contains(&c.idle_seconds) || c.minimum > max {
            return Err(invalid(
                "counter",
                "Check the minimum and the 1–86400 second idle window",
            ));
        }
        if c.schedule.len() > 64
            || c.schedule
                .iter()
                .any(|w| w.start >= w.end || w.minimum > max)
            || c.schedule.windows(2).any(|p| p[0].end > p[1].start)
        {
            return Err(invalid(
                "counter.schedule",
                "Use up to 64 sorted, disjoint intervals within the policy maximum",
            ));
        }
        Ok(limit)
    }
}

/// Atomically replace one policy. A live manual override retains precedence
/// until expiry and must still fit within the new ceiling.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetScalingPolicy {
    /// Owning network.
    pub network_id: NetworkId,
    /// Existing group.
    pub group_id: GroupId,
    /// Fixed count or ready pool and ceiling.
    pub policy: Policy,
    /// Optional demand and schedule configuration.
    pub counter: Option<CounterPolicy>,
    /// New development idle timeout in seconds. Omit to keep the current value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_idle_seconds: Option<u32>,
}

impl Change for SetScalingPolicy {
    type Output = Group;

    fn prepare_apply(&self, store: &Store, scope: Boundary) {
        self.prepare_maps(store, scope);
    }

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Group>, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let group = s
            .desired
            .groups
            .get_mut(&self.group_id)
            .ok_or_else(|| missing("Unknown group"))?;
        s.dirty = group.policy != self.policy || group.counter != self.counter;
        group.policy = self.policy;
        group.counter.clone_from(&self.counter);
        if !crate::queues::settings(tx, self.network_id)?
            .policy
            .accepts_counter(group)
        {
            return Err(invalid(
                "counter.unit",
                "Choose a counter that measures the attached queue",
            ));
        }
        let previous = group.dev_idle_seconds;
        group.dev_idle_seconds = self.dev_idle_seconds.or(previous);
        group.configure_idle()?;
        s.dirty |= previous != group.dev_idle_seconds;
        plan_group(s, tx, store, scope, self.group_id, now, Mode::Reconcile)
    }
}

/// Read the effective policy, demand, target and projected actions.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScalingPlan {
    /// Owning network.
    pub network_id: NetworkId,
    /// Group to simulate.
    pub group_id: GroupId,
}

/// No assignments, reservations or clocks are advanced by inspection.
#[derive(Serialize, JsonSchema)]
pub struct ScalingStatus {
    /// Configured replica policy.
    pub policy: Policy,
    /// Demand rules, if configured.
    pub counter: Option<CounterPolicy>,
    /// Active override only.
    pub manual: Option<Override>,
    /// Demand breakdown and reasons for the target.
    pub forecast: Forecast,
    /// Existing and projected capacity, placements and cost estimate.
    pub plan: Reconciliation,
    /// Cumulative scale actions committed for this group.
    pub events: ScaleEvents,
}

impl Query for ScalingPlan {
    type Output = ScalingStatus;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<ScalingStatus, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        let now = Timestamp::now();
        let s = Snapshot::load(tx, self.network_id)?;
        let group = s.desired.group(self.group_id)?;
        let (forecast, plan) = evaluate(tx, &s, self.group_id, now, Mode::Automatic)?;
        Ok(ScalingStatus {
            policy: group.policy,
            counter: group.counter.clone(),
            manual: group.manual.filter(|m| m.expires_at > now),
            forecast,
            plan: plan.for_read(scope),
            events: controller::events(tx, self.network_id, self.group_id)?,
        })
    }
}
