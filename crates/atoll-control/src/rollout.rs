//! Rolling template upgrades across every replica of one group.
//!
//! A rollout is stored on its group. Each operation evaluates one step from
//! that state and the current observations and commits it, with the
//! registry's receipt and audit record, in a single transaction. Read-only
//! and copy-on-write groups surge: a replacement starts beside the old
//! replica, and the old replica drains only after its replacement passes the
//! health gates. Writable worlds are upgraded in place. The old writer
//! checkpoints and stops before the next generation starts on the same host.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{ReadTransaction, Store};
use atoll_types::{ApiError, GroupId, Impact, InstanceId, NetworkId, NodeId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Assignment, Boundary, CanaryFailure, CanaryLimits, Change, Group, GroupKind, Heartbeat,
    Instance, Intent, ListInstances, Manifest, NodeHealth, Phase, Prepared, Reconciliation,
    RuntimeOutcome, Transition, WorldPolicy,
    commands::stage,
    conflict, invalid, missing,
    planner::{Constraints, MAX_REPLICAS, restart_blocker, simulate},
    repository::Snapshot,
};

mod arena;
mod recovery;
pub(crate) use arena::{ArenaLaunch, rollback_blocker, unavailable_arena};
pub(crate) mod reload;
mod worlds;

pub use worlds::WorldChange;

/// How a writable world's data relates to the previous revision.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Migration {
    /// The previous revision can open data written by the new one.
    Reversible,
    /// Returning to the previous revision requires restoring the checkpoint
    /// taken before the upgrade.
    RestoreRequired,
}

/// Settings fixed when the rollout begins.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RolloutSettings {
    /// Replicas upgraded first, before any other batch. At least one.
    pub canary: u32,
    /// Replicas upgraded together in each later batch. At least one.
    pub batch: u32,
    /// Health gates for every new lifetime.
    pub limits: CanaryLimits,
    /// Maximum confirmed socket losses per replacement during this rollout.
    /// Omit to disable the gate. Planned seat transfers do not count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_disconnects: Option<u32>,
    /// Required for writable worlds. Declares the rollback path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migration: Option<Migration>,
}

impl RolloutSettings {
    fn validate(self) -> Result<(), ApiError> {
        self.limits.validate()?;
        if self.canary == 0 || self.batch == 0 || self.canary.max(self.batch) > MAX_REPLICAS {
            return Err(invalid(
                "settings",
                "Choose a canary and batch size between 1 and 4096",
            ));
        }
        Ok(())
    }
}

/// Replacement method, derived from the world policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    /// Activate a compatible snapshot on the existing process generation.
    Live,
    /// Start a replacement beside each old replica, then drain the old one.
    Surge,
    /// Checkpoint and stop the single writer, then restart it on the new
    /// revision on the same host.
    InPlace,
}

/// One exact process lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Lifetime {
    /// Logical replica.
    pub instance: InstanceId,
    /// Process generation.
    pub generation: u64,
}

impl Lifetime {
    fn of(a: &Assignment) -> Self {
        Self {
            instance: a.id,
            generation: a.generation,
        }
    }

    fn matches(self, a: &Assignment) -> bool {
        a.id == self.instance && a.generation == self.generation
    }
}

/// Progress of one replaced replica.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SlotState {
    /// Waiting for its batch.
    Queued,
    /// Surge: the replacement is starting. In place: the old writer is
    /// draining and writing its final checkpoint.
    Replacing,
    /// The replacement passed its gates. The old replica admits nobody and
    /// keeps its active match on the original revision until it ends.
    Retiring,
    /// The old replica is draining. The proxy moves lobby players away.
    Draining,
    /// In place: the next writer generation is starting after a verified
    /// checkpoint.
    Restarting,
    /// Upgraded.
    Done,
    /// The original host or network lacks room for this startup peak.
    WaitingForCapacity,
    /// The node is putting back the recorded save and launching its writer.
    Restoring,
    /// The previous template did not report ready. A retry needs approval.
    RestoreFailed,
    /// The previous template started from the restored checkpoint.
    Restored,
}

/// Final checkpoint of an old writer generation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Checkpoint {
    /// World writer generation.
    pub generation: u64,
    /// BLAKE3 digest of the checkpoint manifest.
    pub digest: String,
}

/// One replica of the group at the start of the rollout.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Slot {
    /// Replaced lifetime. Follows automatic restarts on the old revision.
    pub old: Lifetime,
    /// Host of the replaced lifetime.
    pub node_id: NodeId,
    /// Lifetime on the target revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<Lifetime>,
    /// Verified final checkpoint of the old writer. In place only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<Checkpoint>,
    /// Only this lifetime may put the recorded checkpoint back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<Lifetime>,
    /// Current step.
    pub state: SlotState,
}

/// Overall result.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RolloutStatus {
    /// Batches are in progress. Scaling is paused.
    Running,
    /// Rebuild previous capacity and retire upgraded replicas safely.
    RollingBack,
    /// Every replica runs the target revision.
    Completed,
    /// The previous revision was restored.
    RolledBack,
    /// A live switch could not be taken back in time. Unconfirmed generations
    /// must drain and exit before reconciliation can reuse their placement.
    RestoreFailed,
    /// A writer needs a checkpoint restore or a capacity restoration failed.
    /// Scaling stays paused until an operator requests rollback again.
    Halted,
    /// The nodes are restoring checkpoints and starting the previous template.
    Restoring,
}

/// Reason for a rollback.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GateFailure {
    /// A running server rejected the selected release.
    Reload,
    /// A tick exceeded its budget.
    Tick,
    /// Resident memory exceeded its budget.
    Memory,
    /// The tick rate dropped below the floor.
    Rate,
    /// Too many confirmed sessions lost their socket on this replacement.
    Disconnects,
    /// The first Ready report missed the startup deadline.
    Startup,
    /// The node confirmed a failure before spawning the replacement.
    NotStarted,
    /// The new lifetime failed or exited.
    Exited,
    /// The new lifetime was drained or stopped on request, such as by a
    /// shutdown of its host. This says nothing about the revision.
    Interrupted,
    /// The old writer stopped without a verified checkpoint.
    Checkpoint,
    /// An operator requested the rollback.
    Requested,
}

impl From<CanaryFailure> for GateFailure {
    fn from(value: CanaryFailure) -> Self {
        match value {
            CanaryFailure::Tick => Self::Tick,
            CanaryFailure::Memory => Self::Memory,
            CanaryFailure::Rate => Self::Rate,
        }
    }
}

/// First failure, retained after the rollback.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RolloutFailure {
    /// Gate that failed.
    pub gate: GateFailure,
    /// Lifetime that failed the gate, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<Lifetime>,
}

/// One attempt to restore lost serving capacity during a surge rollback.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Restoration {
    /// The latest replacement on the original revision.
    pub lifetime: Lifetime,
    /// Consecutive starts without a healthy replica.
    pub attempts: u8,
    /// The node's public failure reason, if this attempt failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A rollout of one group from its serving revision to another retained
/// revision of the same template.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Rollout {
    /// Serving revision at the start, restored by a rollback.
    pub from: u64,
    /// Target revision.
    pub to: u64,
    /// Earlier irreversible upgrades left these revisions unable to open the
    /// world. Their checkpoint rollback is no longer the current rollout.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub incompatible_revisions: BTreeSet<u64>,
    /// Replacement method.
    pub strategy: Strategy,
    /// Why an automatic update needs replacement or failed to activate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// First node cursor that includes the current live instruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    /// Start of the current live batch's activation budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switching_since: Option<Timestamp>,
    /// Settings supplied at the start.
    pub settings: RolloutSettings,
    /// Slot indexes per batch, canary first. Batches alternate between hosts.
    pub batches: Vec<Vec<u32>>,
    /// Replicas present at the start.
    pub slots: Vec<Slot>,
    /// Index of the active batch.
    pub batch: u32,
    /// Overall result.
    pub status: RolloutStatus,
    /// Cause of a rollback or halt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<RolloutFailure>,
    /// What to do when a world upgrade cannot roll back automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
    /// Current or paused attempt to restore the previous capacity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restoration: Option<Restoration>,
}

impl Rollout {
    /// Automatic arena recovery stopped because no approved release remains.
    /// An owner can replace the surviving replicas with a fresh game launch.
    pub fn needs_game_launch(&self) -> bool {
        self.strategy == Strategy::Surge
            && self.status == RolloutStatus::Halted
            && self.restoration.is_none()
    }

    /// Whether batches are still in progress.
    pub fn running(&self) -> bool {
        matches!(
            self.status,
            RolloutStatus::Running | RolloutStatus::RollingBack
        )
    }

    /// Whether scaling must wait for this rollout.
    pub(crate) fn pauses_scaling(&self) -> bool {
        self.running()
            || matches!(
                self.status,
                RolloutStatus::Halted | RolloutStatus::Restoring
            )
    }

    /// Whether another process takes over from this one when its turn comes.
    pub(crate) fn replaces(&self, a: &Assignment) -> bool {
        self.strategy != Strategy::Live
            && match self.status {
                RolloutStatus::Running => a.revision != self.to,
                RolloutStatus::RollingBack | RolloutStatus::Restoring => a.revision != self.from,
                _ => false,
            }
    }

    /// The old lifetime admits nobody while its match finishes.
    pub(crate) fn retiring(&self, a: &Assignment) -> bool {
        self.slots.iter().any(|slot| {
            slot.state == SlotState::Retiring
                && match self.status {
                    RolloutStatus::Running => slot.old.matches(a),
                    RolloutStatus::RollingBack => slot.new.is_some_and(|new| new.matches(a)),
                    _ => false,
                }
        })
    }

    fn replacement(&self, a: &Assignment) -> bool {
        self.status == RolloutStatus::Running
            && self
                .slots
                .iter()
                .any(|s| s.new.is_some_and(|n| n.matches(a)))
    }
}

impl crate::Desired {
    // The drain and checkpoint can span many controller passes. Derive holds
    // from the durable rollout, so an abort releases them in the same write.
    // Once assigned, the replacement holds its own port and startup peak.
    pub(crate) fn writer_upgrades(&self) -> BTreeMap<InstanceId, u64> {
        let mut upgrades = BTreeMap::new();
        for group in self.groups.values() {
            let Some(r) = &group.rollout else { continue };
            if r.strategy != Strategy::InPlace || r.status != RolloutStatus::Running {
                continue;
            }
            for slot in &r.slots {
                if slot.state == SlotState::Replacing
                    && slot.new.is_none()
                    && let Some(a) = self.assignments.get(&slot.old.instance)
                    && slot.old.matches(a)
                    && a.node_id == slot.node_id
                    && a.group_id == group.id
                {
                    upgrades.insert(a.id, r.to);
                }
            }
        }
        upgrades
    }

    pub(crate) fn stopped_writer_ports(
        &self,
        observed: &crate::Observed,
        node: NodeId,
    ) -> BTreeSet<u16> {
        self.writer_upgrades()
            .keys()
            .filter_map(|id| self.assignments.get(id))
            .filter(|a| a.node_id == node && a.phase(observed).terminal())
            .map(|a| a.port)
            .collect()
    }
}

/// How often a replacement may ask for another port.
const PORT_TRIES: u32 = 3;

/// Lifetimes of a running rollout never restart automatically. A failure
/// rolls back instead. Only a replacement whose port was taken before its
/// server started gets a few more tries. That says nothing about the revision,
/// and nothing has opened its world.
pub(crate) fn blocks_restart(group: &Group, a: &Assignment, port_taken: bool) -> bool {
    group.rollout.as_ref().is_some_and(|r| {
        let again = port_taken && r.strategy != Strategy::Live && a.restarts < PORT_TRIES;
        (r.replacement(a) && !again)
            || r.restoring(a)
            || r.needs_game_launch()
            || (r.status == RolloutStatus::RollingBack
                && (group.kind == GroupKind::Arena
                    || a.revision == r.to
                    || r.restoration
                        .as_ref()
                        .is_some_and(|p| p.lifetime.matches(a))))
    })
}

/// The slot of a replacement follows it to the lifetime of its next try.
pub(crate) fn follow_retry(s: &mut Snapshot, failed: &Assignment, next: &Assignment) {
    let group = s.desired.groups.get_mut(&failed.group_id);
    let rollout = group.and_then(|group| group.rollout.as_mut());
    if let Some(rollout) = rollout.filter(|r| r.replacement(failed)) {
        let slots = rollout.slots.iter_mut();
        for new in slots.filter_map(|slot| slot.new.as_mut()) {
            if new.matches(failed) {
                *new = Lifetime::of(next);
            }
        }
    }
}

fn group_mut(s: &mut Snapshot, id: GroupId) -> Result<&mut Group, ApiError> {
    s.desired
        .groups
        .get_mut(&id)
        .ok_or_else(|| missing("Unknown group"))
}

fn instances(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    group_id: GroupId,
    now: Timestamp,
) -> Result<BTreeMap<InstanceId, Instance>, ApiError> {
    Ok(ListInstances {
        network_id: s.desired.network.id,
        group_id: Some(group_id),
    }
    .project_snapshot(tx, s, now, true, std::convert::identity)?
    .into_iter()
    .map(|i| (i.assignment.id, i))
    .collect())
}

/// Reject revisions that cannot replace each other replica by replica.
fn compatible(
    group: &Group,
    before: &Manifest,
    after: &Manifest,
    settings: RolloutSettings,
) -> Result<Strategy, ApiError> {
    after.validate_group(group.kind, &group.capacity)?;
    if before.protocol != after.protocol {
        return Err(invalid(
            "revision",
            "Keep the Java protocol. Mixed protocols cannot share one group",
        ));
    }
    if before.world != after.world {
        return Err(invalid(
            "revision",
            "Keep the world policy. Create a new group to change storage modes",
        ));
    }
    if before.capacity != after.capacity {
        return Err(invalid(
            "revision",
            "Keep the capacity limits so every seat stays accounted for",
        ));
    }
    if after.world == WorldPolicy::Writable {
        if settings.migration.is_none() {
            return Err(invalid(
                "settings.migration",
                "Declare whether this world migration is reversible or requires a restore",
            ));
        }
        return Ok(Strategy::InPlace);
    }
    Ok(Strategy::Surge)
}

/// Order replicas round robin across hosts, then cut the canary and batches.
fn schedule(serving: &[&Assignment], settings: RolloutSettings) -> (Vec<Slot>, Vec<Vec<u32>>) {
    let mut by_node: BTreeMap<NodeId, Vec<&Assignment>> = BTreeMap::new();
    for a in serving {
        by_node.entry(a.node_id).or_default().push(a);
    }
    let mut order = Vec::with_capacity(serving.len());
    let mut round = 0;
    while order.len() < serving.len() {
        for list in by_node.values() {
            if let Some(a) = list.get(round) {
                order.push(*a);
            }
        }
        round += 1;
    }
    let slots: Vec<Slot> = order
        .iter()
        .map(|a| Slot {
            old: Lifetime::of(a),
            node_id: a.node_id,
            new: None,
            checkpoint: None,
            restore: None,
            state: SlotState::Queued,
        })
        .collect();
    let mut batches = Vec::new();
    let mut next = 0u32;
    let total = slots.len() as u32;
    let mut size = settings.canary;
    while next < total {
        let end = next.saturating_add(size).min(total);
        batches.push((next..end).collect());
        next = end;
        size = settings.batch;
    }
    (slots, batches)
}

/// Read inputs shared by every step of one operation.
struct Env<'a, T> {
    tx: &'a T,
    store: &'a Store,
    now: Timestamp,
}

/// Collected effects of one step.
struct Effects {
    impact: Impact,
    plans: Vec<Reconciliation>,
    starts: Vec<Assignment>,
    events: Vec<Value>,
}

impl Effects {
    fn new(s: &Snapshot, group: &Group) -> Result<Self, ApiError> {
        let env = s
            .desired
            .environments
            .get(&group.environment)
            .ok_or_else(|| missing("Unknown deployment environment"))?;
        Ok(Self {
            impact: Impact {
                resources: vec![group.id.to_string()],
                approvals: if env.production {
                    vec!["ops.production".into()]
                } else {
                    Vec::new()
                },
                cost: Some("0 EUR/month incremental on existing fixed-price hosts".into()),
                ..Impact::default()
            },
            plans: Vec::new(),
            starts: Vec::new(),
            events: Vec::new(),
        })
    }

    fn stage(
        &mut self,
        s: &mut Snapshot,
        plan: Reconciliation,
        now: Timestamp,
    ) -> Result<(), ApiError> {
        let staged = stage(s, plan.clone(), now)?;
        for resource in staged.resources {
            if !self.impact.resources.contains(&resource) {
                self.impact.resources.push(resource);
            }
        }
        self.impact.warnings.extend(staged.warnings);
        if plan.incremental_monthly_cents != Some(0) {
            self.impact.cost = staged.cost;
        }
        for action in &plan.actions {
            if let Action::Start(a) = action {
                self.starts.push(a.clone());
            }
        }
        self.plans.push(plan);
        Ok(())
    }

    // MapChanges holds one resolved revision per transaction. Pin the
    // entire batch at once, including in-place writer restarts.
    fn reserve_maps(
        &self,
        s: &mut Snapshot,
        env: &Env<'_, impl ReadTransaction>,
    ) -> Result<(), ApiError> {
        s.maps
            .reserve(env.tx, env.store, &s.desired, self.starts.iter())
    }

    fn finish(mut self, rollout: Option<&Rollout>) -> Impact {
        if let Some(recovery) = rollout.and_then(|r| r.recovery.as_ref()) {
            self.impact.recovery.push(recovery.clone());
        }
        self.impact.changes = json!({
            "rollout": rollout,
            "steps": self.events,
            "plans": self.plans,
        });
        // The budget starts at commit time, so that timestamp is never a
        // prerequisite for applying the same reviewed actions.
        if let Some(fields) = self.impact.changes["rollout"].as_object_mut() {
            fields.remove("switching_since");
        }
        self.impact
    }
}

/// Start one surge replacement on the target revision, preferring the host
/// of the replaced replica. The planner charges the startup peak and the
/// overlap with the old replica against node and network budgets.
fn start_replacement(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    (group_id, to): (GroupId, u64),
    slot: &mut Slot,
    effects: &mut Effects,
) -> Result<(), ApiError> {
    let Env { tx, now, .. } = *env;
    let from = s.desired.group(group_id)?.revision;
    let current: Vec<&Assignment> = s
        .desired
        .assignments
        .values()
        .filter(|a| a.group_id == group_id && !a.phase(&s.observed).terminal())
        .collect();
    let ready: BTreeSet<InstanceId> = current
        .iter()
        .filter(|a| {
            a.intent == Intent::Run
                && matches!(a.phase(&s.observed), Phase::Ready | Phase::Allocated)
        })
        .map(|a| a.id)
        .collect();
    let target = u32::try_from(current.len())
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| conflict("Too many replicas"))?;
    group_mut(s, group_id)?.revision = to;
    let network_id = s.desired.network.id;
    let mut plan = None;
    for node in [Some(slot.node_id), None] {
        let guard = Constraints {
            target,
            required_node: node,
            ready: ready.clone(),
            ..Default::default()
        };
        let attempt = simulate(
            &s.desired,
            &s.observed,
            group_id,
            now,
            None,
            Some(&guard),
            |node_id| {
                NodeHealth {
                    network_id,
                    node_id,
                }
                .latest_sample(tx)
            },
        );
        match attempt {
            Ok(p) if p.blocked.is_empty() || node.is_none() => {
                plan = Some(p);
                break;
            }
            Ok(_) => {}
            Err(error) => {
                group_mut(s, group_id)?.revision = from;
                return Err(error);
            }
        }
    }
    group_mut(s, group_id)?.revision = from;
    let plan = plan.ok_or_else(|| conflict("No placement plan"))?;
    if let [Action::Start(a)] = plan.actions.as_slice() {
        slot.new = Some(Lifetime::of(a));
        slot.state = SlotState::Replacing;
        effects
            .events
            .push(json!({"start": Lifetime::of(a), "replaces": slot.old, "node_id": a.node_id}));
    }
    effects.stage(s, plan, now)
}

/// Withdraw one exact lifetime from admission.
fn drain(
    s: &mut Snapshot,
    group_id: GroupId,
    lifetime: Lifetime,
    intent: Intent,
    now: Timestamp,
    effects: &mut Effects,
) -> Result<(), ApiError> {
    let plan = simulate(
        &s.desired,
        &s.observed,
        group_id,
        now,
        Some((lifetime.instance, lifetime.generation, intent)),
        None,
        |_| Ok(None),
    )?;
    effects
        .events
        .push(json!({"drain": lifetime, "intent": intent}));
    effects.stage(s, plan, now)
}

/// Start the next writer generation on the same host after a verified
/// checkpoint. The old generation is terminal, so two writers never overlap.
fn restart_writer(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    to: u64,
    slot: &mut Slot,
    restore: bool,
    effects: &mut Effects,
) -> Result<(), ApiError> {
    let Env { tx, now, .. } = *env;
    let previous = if restore {
        slot.restore.or(slot.new).unwrap_or(slot.old)
    } else {
        slot.old
    };
    let old = s
        .desired
        .assignments
        .get(&previous.instance)
        .filter(|a| {
            previous.matches(a) && a.node_id == slot.node_id && a.phase(&s.observed).terminal()
        })
        .ok_or_else(|| conflict("The old writer generation must stop first"))?;
    let next = Assignment {
        generation: old
            .generation
            .checked_add(1)
            .ok_or_else(|| conflict("Instance generation exhausted"))?,
        restarts: 0,
        intent: Intent::Run,
        revision: to,
        ..old.clone()
    };
    if let Some((_, detail)) = restart_blocker(tx, now, &s.desired, &s.observed, &next)? {
        if restore {
            // A restore can span many forward batches. Reserve what fits
            // now and leave the rest fenced for a later reviewed step.
            slot.state = SlotState::WaitingForCapacity;
            effects
                .events
                .push(json!({"waiting_for_capacity": previous, "node_id": slot.node_id}));
        } else {
            s.blocked.get_or_insert_with(|| {
                ApiError::new(
                    atoll_types::ErrorCode::Conflict,
                    format!("Placement blocked: {detail}"),
                )
            });
            effects
                .impact
                .warnings
                .push("The writer's host lacks room for the next generation".into());
        }
        return Ok(());
    }
    for (phase, reason) in [
        (
            Phase::Pending,
            if restore {
                "rollout_restore"
            } else {
                "rollout_upgrade"
            },
        ),
        (
            Phase::Assigned,
            if restore {
                "restore_checkpoint"
            } else {
                "checkpoint_verified"
            },
        ),
    ] {
        s.record(
            next.id,
            Transition {
                generation: next.generation,
                node_id: next.node_id,
                phase,
                at: now,
                reason: reason.into(),
                outcome: None,
            },
        );
    }
    if restore {
        slot.restore = Some(Lifetime::of(&next));
        slot.state = SlotState::Restoring;
    } else {
        slot.new = Some(Lifetime::of(&next));
        slot.state = SlotState::Restarting;
    }
    effects.events.push(json!({
        "restart": Lifetime::of(&next), "after": previous, "checkpoint": slot.checkpoint,
        "restore": restore,
    }));
    effects.impact.resources.push(next.id.to_string());
    effects.starts.push(next.clone());
    s.desired.assignments.insert(next.id, next);
    s.dirty = true;
    Ok(())
}

enum Gate {
    Pass,
    Wait,
    Fail(GateFailure),
}

/// Absolute gates for one new lifetime. Missing evidence waits until the
/// startup deadline passes.
fn gate(
    limits: CanaryLimits,
    lifetime: Lifetime,
    instance: Option<&Instance>,
    now: Timestamp,
) -> Gate {
    let Some(i) = instance.filter(|i| lifetime.matches(&i.assignment)) else {
        return Gate::Fail(GateFailure::Exited);
    };
    if i.phase == Phase::Failed {
        return Gate::Fail(GateFailure::Exited);
    }
    if i.phase.terminal() || i.assignment.intent != Intent::Run {
        return Gate::Fail(GateFailure::Interrupted);
    }
    if let Some(failure) = i.serving_runtime(now).and_then(|r| limits.failure(r)) {
        return Gate::Fail(failure.into());
    }
    let first = |phase| {
        i.transitions
            .iter()
            .find(|t| {
                t.generation == lifetime.generation
                    && t.node_id == i.assignment.node_id
                    && t.phase == phase
            })
            .map(|t| t.at)
    };
    let limit = std::time::Duration::from_secs(u64::from(limits.max_startup_seconds));
    let Some(assigned) = first(Phase::Assigned) else {
        return Gate::Wait;
    };
    let overdue = now.duration_since(assigned).is_some_and(|d| d > limit);
    match first(Phase::Ready) {
        Some(ready) if ready.duration_since(assigned).is_none_or(|d| d > limit) => {
            Gate::Fail(GateFailure::Startup)
        }
        Some(_) => {
            let evidence = i
                .runtime
                .as_ref()
                .is_some_and(|r| r.metrics.rss_bytes > 0 && r.metrics.tick_ns > 0);
            if evidence && i.routing_replica(now).ready {
                Gate::Pass
            } else if overdue {
                Gate::Fail(GateFailure::Startup)
            } else {
                Gate::Wait
            }
        }
        None if overdue => Gate::Fail(GateFailure::Startup),
        None => Gate::Wait,
    }
}

/// Whether a game replica still hosts a match. Unknown evidence counts as
/// active so that no round is cut short.
fn in_match(kind: GroupKind, instance: Option<&Instance>) -> bool {
    if !matches!(kind, GroupKind::Game | GroupKind::Arena | GroupKind::Dev) {
        return false;
    }
    let Some(i) = instance.filter(|i| !i.phase.terminal()) else {
        return false;
    };
    let Some(runtime) = &i.runtime else {
        return true;
    };
    if runtime.game_phase.is_none() && runtime.arena.is_none() {
        return kind != GroupKind::Dev;
    }
    runtime.arena.as_ref().is_some_and(|arena| {
        arena
            .matches
            .iter()
            .any(|m| m.players > 0 || m.state == "running")
    }) || runtime
        .game_phase
        .as_deref()
        .is_some_and(|phase| phase != "waiting")
}

/// Follow an automatic restart of an old replica on the previous revision.
fn follow(s: &Snapshot, slot: &mut Slot, from: u64) {
    if let Some(a) = s.desired.assignments.get(&slot.old.instance)
        && a.generation > slot.old.generation
        && a.revision == from
        && slot.new.is_none_or(|n| !n.matches(a))
        && !a.phase(&s.observed).terminal()
    {
        slot.old = Lifetime::of(a);
        slot.node_id = a.node_id;
    }
}

fn exited(s: &Snapshot, lifetime: Lifetime) -> bool {
    s.desired
        .assignments
        .get(&lifetime.instance)
        .is_none_or(|a| !lifetime.matches(a) || a.phase(&s.observed).terminal())
}

/// Restore the previous revision. A late failure may need a reverse surge
/// before all target lifetimes can leave admission.
pub(crate) fn roll_back(
    tx: &impl ReadTransaction,
    s: &mut Snapshot,
    group_id: GroupId,
    gate: GateFailure,
    lifetime: Option<Lifetime>,
    now: Timestamp,
) -> Result<Value, ApiError> {
    // Neither the room nor the scale target has changed while the old
    // revision served. Discard its proposed replacement with the failed build.
    s.desired.arena_launches.remove(&group_id);
    let group = group_mut(s, group_id)?;
    let mut rollout = group
        .rollout
        .take()
        .filter(|r| r.running() || (gate == GateFailure::Requested && r.completed_irreversible()))
        .ok_or_else(|| conflict("No running rollout"))?;
    group.revision = rollout.from;
    if rollout.strategy == Strategy::Live {
        return reload::reverse(s, group_id, rollout, gate, lifetime, now);
    }
    // A writer that already opened its world on the new revision cannot go
    // back without its checkpoint when the migration is not reversible.
    rollout.failure = Some(RolloutFailure { gate, lifetime });
    let restore = rollout.needs_restore();
    let matches_possible = matches!(group.kind, GroupKind::Game | GroupKind::Arena)
        || (group.kind == GroupKind::Dev && group.capacity.matches > 0);
    if rollout.status == RolloutStatus::Completed {
        worlds::check_owners(s, group_id, &mut rollout)?;
    }
    // Even a failed first canary must not turn scaling back on for a
    // withdrawn baseline. The next recovery step selects a safe revision.
    let mut recovering =
        if let Some(reason) = arena::unavailable(tx, &s.desired, group_id, rollout.from)? {
            rollout.recovery = Some(format!("{reason} Checking earlier arena revisions."));
            true
        } else {
            false
        };
    let mut withdrawn = Vec::new();
    for slot in &mut rollout.slots {
        let Some(new) = slot.new else {
            continue;
        };
        let missing_old = exited(s, slot.old)
            || s.desired
                .assignments
                .get(&slot.old.instance)
                .is_some_and(|a| a.intent != Intent::Run);
        if rollout.strategy == Strategy::Surge && missing_old {
            recovering = true;
        }
        if let Some(a) = s
            .desired
            .assignments
            .get_mut(&new.instance)
            .filter(|a| new.matches(a))
        {
            let phase = a.phase(&s.observed);
            if !phase.terminal() && a.intent == Intent::Run {
                if rollout.strategy == Strategy::Surge
                    && (missing_old || matches_possible)
                    && matches!(phase, Phase::Ready | Phase::Allocated)
                {
                    // This lifetime may now be the only home for players or
                    // a running match. Restore capacity before withdrawing it.
                    recovering = true;
                    slot.state = if missing_old {
                        SlotState::Queued
                    } else {
                        SlotState::Retiring
                    };
                    continue;
                }
                a.intent = if matches!(phase, Phase::Ready | Phase::Allocated) {
                    Intent::Drain
                } else {
                    Intent::Stop
                };
                withdrawn.push(new);
            }
        }
    }
    rollout.status = if restore {
        rollout.recovery = Some(worlds::HALTED.into());
        RolloutStatus::Halted
    } else if recovering {
        RolloutStatus::RollingBack
    } else {
        RolloutStatus::RolledBack
    };
    let summary = json!({
        "status": rollout.status, "failure": rollout.failure, "withdrawn": withdrawn,
        "revision": rollout.from,
        "recovery": rollout.recovery,
        "restore": restore.then(|| rollout.slots.iter().filter_map(|s| s.checkpoint.clone()).collect::<Vec<_>>()),
    });
    group_mut(s, group_id)?.rollout = Some(rollout);
    s.dirty = true;
    Ok(summary)
}

/// Halt and roll back on the first gate breach of a ready replacement, in the
/// same transaction as the authenticated observation.
pub(crate) fn check_heartbeat(
    tx: &impl ReadTransaction,
    s: &mut Snapshot,
    heartbeat: &Heartbeat,
    now: Timestamp,
) -> Result<Vec<Value>, ApiError> {
    let mut rolled_back = Vec::new();
    for health in &heartbeat.instances {
        let Some(report) = &health.runtime else {
            continue;
        };
        let Some(a) = s.desired.assignments.get(&health.instance_id) else {
            continue;
        };
        let group_id = a.group_id;
        let lifetime = Lifetime::of(a);
        if let Some(summary) = reload::observe(tx, s, health, heartbeat.generation, now)? {
            rolled_back.push(summary);
            continue;
        }
        let Some(a) = s.desired.assignments.get(&health.instance_id) else {
            continue;
        };
        let failure = s
            .desired
            .groups
            .get(&group_id)
            .and_then(|g| g.rollout.as_ref())
            // The same lifetime also reports the old snapshot while it
            // prepares the new one. Gate only the acknowledged candidate.
            .filter(|r| r.replacement(a) && a.revision == r.to)
            .and_then(|r| r.settings.limits.failure(report));
        if health.ready
            && let Some(failure) = failure
        {
            rolled_back.push(roll_back(
                tx,
                s,
                group_id,
                failure.into(),
                Some(lifetime),
                now,
            )?);
        }
    }
    Ok(rolled_back)
}

/// Roll back when a replacement lifetime fails or exits.
pub(crate) fn check_report(
    tx: &impl ReadTransaction,
    s: &mut Snapshot,
    a: &Assignment,
    phase: Phase,
    not_started: bool,
    retry: bool,
    now: Timestamp,
) -> Result<Option<Value>, ApiError> {
    if let Some(status) = worlds::check_restore(s, a, phase)? {
        return Ok(Some(status));
    }
    if phase.terminal()
        && let Some(r) = s
            .desired
            .groups
            .get_mut(&a.group_id)
            .and_then(|g| g.rollout.as_mut())
        && r.status == RolloutStatus::RollingBack
        && let Some(attempt) = &mut r.restoration
        && attempt.lifetime.matches(a)
    {
        attempt.reason = s.observed.get(&a.id).map(|t| t.reason.clone());
        // The controller owns retries for this exact lifetime. Never let
        // repeated placement reset the node's retry budget.
        if !retry || attempt.attempts >= 3 {
            r.status = RolloutStatus::Halted;
        }
        s.dirty = true;
        return Ok(Some(json!({"status": r.status, "restoration": attempt})));
    }
    let replacement = s
        .desired
        .groups
        .get(&a.group_id)
        .and_then(|g| g.rollout.as_ref())
        .is_some_and(|r| r.replacement(a));
    if replacement && phase.terminal() {
        let gate = if not_started {
            GateFailure::NotStarted
        } else if phase == Phase::Stopped {
            GateFailure::Interrupted
        } else {
            GateFailure::Exited
        };
        return roll_back(tx, s, a.group_id, gate, Some(Lifetime::of(a)), now).map(Some);
    }
    Ok(None)
}

/// Begin a rollout to another retained revision of the group's template.
/// The canary batch starts immediately. Plan it first to review the batches,
/// placements and blocked steps.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BeginRollout {
    /// Owning network.
    pub network_id: NetworkId,
    /// Group to upgrade.
    pub group_id: GroupId,
    /// Expected currently serving revision.
    pub expected_revision: u64,
    /// Target revision of the same template, including an older one.
    pub revision: u64,
    /// Canary, batch size, gates and migration declaration.
    pub settings: RolloutSettings,
    /// The Kraken environment whose release this rollout brings, so that the
    /// group keeps following it. Set by the installation's controller, and
    /// refused when the group no longer follows that environment. A manual
    /// rollout to another content release stops the group from following, or
    /// the controller would undo it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub following: Option<String>,
}

impl Change for BeginRollout {
    type Output = Group;

    fn prepare_apply(&self, store: &Store, scope: Boundary) {
        self.prepare_maps(store, scope);
    }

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
        // A caller without a pack host cannot prove that the active block
        // mappings survived the build. Take the normal replacement path.
        let inputs = self.verify_inputs(tx, store, scope, |_, _| Ok(false))?;
        self.preview_verified(tx, store, scope, now, &inputs)
    }
}

/// Immutable template inputs and content comparison verified before apply.
/// The caller must also recheck any external Java build pins it supplied.
pub struct VerifiedRollout {
    network: NetworkId,
    before: Manifest,
    after: Manifest,
    comparison: Option<Result<reload::Comparison, ApiError>>,
}

impl VerifiedRollout {
    /// The followed release that the group's servers are going to load.
    pub fn followed_release(&self) -> Option<atoll_types::ReleaseId> {
        self.comparison.as_ref().and(self.after.content_release)
    }
}

impl BeginRollout {
    /// Verify the two immutable templates, content and Java builds in a reader.
    pub fn verify_inputs(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        same_blocks: impl FnOnce(
            atoll_types::ReleaseId,
            atoll_types::ReleaseId,
        ) -> Result<bool, ApiError>,
    ) -> Result<VerifiedRollout, ApiError> {
        scope.network(self.network_id)?;
        self.settings.validate()?;
        let s = Snapshot::load(tx, self.network_id)?;
        let template = s.desired.group(self.group_id)?.template_id;
        let before = s.desired.manifest(template, self.expected_revision)?;
        let after = s.desired.manifest(template, self.revision)?;
        before.validate_runtime(store, self.network_id)?;
        after.validate_runtime(store, self.network_id)?;
        let comparison = match (before.content_release, after.content_release) {
            (Some(old), Some(new)) if old != new && self.following.is_some() => {
                Some(reload::compare(
                    store,
                    self.network_id,
                    old,
                    new,
                    after.configuration,
                    same_blocks,
                ))
            }
            _ => None,
        };
        Ok(VerifiedRollout {
            network: self.network_id,
            before: before.clone(),
            after: after.clone(),
            comparison,
        })
    }

    /// Recheck pins and current admission, health and placement under the writer.
    pub fn preview_verified(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
        verified: &VerifiedRollout,
    ) -> Result<Prepared<Group>, ApiError> {
        self.begin(tx, store, scope, now, verified, None)
    }

    /// Keep the reviewed room and replica target with the proposed build.
    /// They become active together when the serving revision changes.
    /// A development game can replace its room but not its scaling policy.
    pub fn preview_arena(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
        policy: Option<crate::Policy>,
        change: Option<&crate::queues::SetQueueSettings>,
    ) -> Result<Prepared<Group>, ApiError> {
        let inputs = self.verify_inputs(tx, store, scope, |_, _| Ok(false))?;
        let room = if let Some(change) = change {
            if change.network_id != self.network_id {
                return Err(crate::forbidden());
            }
            change.preview(tx, store, scope, now)?;
            Some(
                change
                    .policy
                    .rooms
                    .iter()
                    .find(|r| r.group == self.group_id)
                    .ok_or_else(|| conflict("The launch needs a waiting room for this arena"))?
                    .clone(),
            )
        } else {
            None
        };
        self.begin(
            tx,
            store,
            scope,
            now,
            &inputs,
            Some(ArenaLaunch { room, policy }),
        )
    }

    fn begin(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
        verified: &VerifiedRollout,
        launch: Option<ArenaLaunch>,
    ) -> Result<Prepared<Group>, ApiError> {
        scope.network(self.network_id)?;
        self.settings.validate()?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let group = s.desired.group(self.group_id)?.clone();
        if let Some(launch) = &launch {
            let room_only =
                group.kind == GroupKind::Dev && launch.room.is_some() && launch.policy.is_none();
            if !room_only
                && (group.kind != GroupKind::Arena
                    || (launch.policy.is_some() && group.counter.is_some()))
            {
                return Err(conflict(
                    "Set the replica count on a plain arena or keep its scaling policy",
                ));
            }
            if let Some(policy) = launch.policy {
                policy.validate()?;
            }
        }
        if matches!(group.kind, GroupKind::Proxy | GroupKind::Limbo) {
            return Err(invalid(
                "group_id",
                "Replace proxies with a planned listener replacement",
            ));
        }
        let reopening = launch.is_some()
            && group
                .rollout
                .as_ref()
                .is_some_and(Rollout::needs_game_launch);
        if group.canary.is_some()
            || (!reopening && group.rollout.as_ref().is_some_and(Rollout::pauses_scaling))
            || group.manual.is_some_and(|m| m.expires_at > now)
        {
            return Err(conflict(
                "Finish the pending deployment and remove the manual override first",
            ));
        }
        if self.following.is_some()
            && self.following.as_ref() != group.content.as_ref().map(|c| &c.follow)
        {
            return Err(conflict("The group no longer follows this environment"));
        }
        if group.revision != self.expected_revision || group.revision == self.revision {
            return Err(conflict(
                "Check the current and proposed template revisions",
            ));
        }
        let before = s.desired.manifest(group.template_id, group.revision)?;
        let after = s.desired.manifest(group.template_id, self.revision)?;
        let mut strategy = compatible(&group, before, after, self.settings)?;
        let mut incompatible_revisions = BTreeSet::new();
        if let Some(previous) = &group.rollout {
            // Replacing the rollout record must not erase a known format
            // boundary, even if the next rollout itself later rolls back.
            let targets = |revision| {
                revision == self.revision
                    || s.desired
                        .manifest(group.template_id, revision)
                        .is_ok_and(|m| m.runtime_digest == after.runtime_digest)
            };
            incompatible_revisions.clone_from(&previous.incompatible_revisions);
            if incompatible_revisions.iter().copied().any(targets) {
                return Err(conflict(
                    "This template cannot open the upgraded world. Restore the backup taken before the irreversible upgrade",
                ));
            }
            if previous.completed_irreversible() {
                if targets(previous.from) {
                    return Err(conflict(
                        "The old template cannot open this world. Plan group.rollout.rollback to stop the writers and restore their checkpoints",
                    ));
                }
                incompatible_revisions.insert(previous.from);
            }
        }
        let repinned = before.content_release != after.content_release;
        // verify_inputs checked that the rollback and the upgrade can both run.
        if self.network_id != verified.network
            || before != &verified.before
            || after != &verified.after
        {
            return Err(conflict(
                "The rollout inputs changed. Prepare the update again",
            ));
        }
        if let Some(environment) = &self.following {
            let cms = atoll_kraken::Kraken::new(store.clone(), self.network_id);
            if cms.followed_release(environment)? != after.content_release {
                return Err(conflict(
                    "The followed release changed while preparing this update",
                ));
            }
            if group.kind == GroupKind::Lobby
                && let Some(release) = after.content_release
            {
                let _ = crate::maps::checked_following_binding(
                    tx,
                    &cms,
                    self.network_id,
                    &group,
                    release,
                    Some(self.revision),
                )?;
            }
        }
        let mut observed = instances(tx, &s, self.group_id, now)?;
        let withdrawn_world = observed
            .values()
            .any(|i| i.phase.terminal() || i.assignment.intent != Intent::Run);
        // A timed-out restoration relinquishes admission, never ownership.
        // Following may proceed on the remaining servers. The planner still
        // counts every draining assignment until it observes the exit.
        if self.following.is_some()
            || group
                .rollout
                .as_ref()
                .is_some_and(|r| r.status == RolloutStatus::RestoreFailed)
        {
            observed.retain(|_, i| i.assignment.intent == Intent::Run);
        }
        let serving: Vec<&Assignment> = observed
            .values()
            .filter(|i| !i.phase.terminal())
            .map(|i| &i.assignment)
            .collect();
        if observed.values().any(|i| {
            !i.phase.terminal()
                && (i.assignment.intent != Intent::Run
                    || (!reopening && i.assignment.revision != group.revision)
                    || !i.routing_replica(now).ready)
        }) {
            return Err(conflict(
                "Wait until every replica is ready on the serving revision",
            ));
        }
        let (slots, batches) = schedule(&serving, self.settings);
        let env = Env { tx, store, now };
        let mut reason = None;
        if self.following.is_some() && repinned && !slots.is_empty() {
            reason = reload::replacement_reason(
                &env,
                &group,
                self,
                before,
                after,
                &observed,
                verified.comparison.as_ref(),
            )?;
            if reason.is_none() {
                strategy = Strategy::Live;
            }
        }
        // A live switch leaves the worlds alone. An upgrade must reach all of
        // them, also those that were scaled down or are still draining.
        if strategy == Strategy::InPlace && withdrawn_world {
            return Err(conflict(
                "Start every persistent world on the serving revision before upgrading it",
            ));
        }
        let mut rollout = Rollout {
            from: group.revision,
            to: self.revision,
            incompatible_revisions,
            strategy,
            reason,
            cursor: None,
            switching_since: None,
            settings: self.settings,
            batches,
            slots,
            batch: 0,
            status: RolloutStatus::Running,
            failure: None,
            recovery: None,
            restoration: None,
        };
        let mut effects = Effects::new(&s, &group)?;
        start_batch(&mut s, &env, self.group_id, &mut rollout, &mut effects)?;
        effects.reserve_maps(&mut s, &env)?;
        if let Some(launch) = launch {
            if group.kind == GroupKind::Arena {
                arena::remember(&mut s, &env, &group)?;
            }
            s.desired.arena_launches.insert(self.group_id, launch);
        }
        let mut queues = None;
        if rollout.batches.is_empty() {
            // Nothing runs, so the next start uses the new revision directly.
            rollout.status = RolloutStatus::Completed;
            group_mut(&mut s, self.group_id)?.revision = self.revision;
            queues = arena::activate(&mut s, &env, self.group_id, &mut effects)?;
            effects.impact.recovery.push(format!(
                "Plan group.rollout.begin to return to revision {}",
                group.revision
            ));
        } else {
            effects
                .impact
                .recovery
                .push("Plan group.rollout.rollback to return to the previous revision".into());
        }
        let mut unfollowed = None;
        let output = {
            let g = group_mut(&mut s, self.group_id)?;
            g.rollout = Some(rollout);
            if self.following.is_some() {
                if let Some(policy) = &mut g.content {
                    policy.retry = false;
                }
            } else if repinned {
                unfollowed = g.content.take();
            }
            g.clone()
        };
        s.dirty = true;
        let mut impact = effects.finish(output.rollout.as_ref());
        if group.policy != output.policy {
            impact.changes["policy"] = json!({"before": group.policy, "after": output.policy});
        }
        if let Some(policy) = unfollowed {
            impact.changes["content"] = json!({"before": policy.follow, "after": null});
            impact.warnings.push(format!(
                "The target revision pins another content release, so the group stops following {}. Call group.content.set to follow it again",
                policy.follow
            ));
        }
        impact.migration = Some(migration_note(strategy, self.settings.migration));
        if strategy == Strategy::InPlace
            && self.settings.migration == Some(Migration::RestoreRequired)
        {
            impact.warnings.push(CHECKPOINT_LIMIT.into());
        }
        if group
            .rollout
            .as_ref()
            .is_some_and(Rollout::completed_irreversible)
        {
            impact.warnings.push("Starting this rollout ends the previous checkpoint rollback, even if this rollout fails".into());
        }
        let mut prepared = s.prepare_group(output, impact);
        prepared.queues = queues;
        Ok(prepared)
    }
}

pub(crate) const CHECKPOINT_LIMIT: &str = "The way back through this checkpoint ends when the next rollout of this group starts, including an automatic content rollout.";

fn migration_note(strategy: Strategy, migration: Option<Migration>) -> String {
    match (strategy, migration) {
        (Strategy::Live, _) => {
            "The same servers switch content at a tick boundary. Players stay on their server. If the pack changes, a player who declines it or cannot load it moves to the waiting room".into()
        }
        (Strategy::Surge, _) => {
            "Each replacement starts beside its replica. Lobby players switch servers and active matches finish on the previous revision".into()
        }
        (Strategy::InPlace, Some(Migration::RestoreRequired)) => {
            "Each host saves a separate copy of the last checkpoint. After an upgrade, rollback stops the writers. A second group.rollout.rollback restores the copies and discards all later world changes".into()
        }
        (Strategy::InPlace, _) => {
            "Each writer checkpoints and restarts on its host. Rollback restarts it on the previous revision".into()
        }
    }
}

// Evaluate the replacement while the old writer still holds its port and
// world. Ignore just that lifetime when reacquiring the startup reservation.
fn preflight_writer(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    old: Lifetime,
    revision: u64,
) -> Result<(), ApiError> {
    let a = s
        .desired
        .assignments
        .get(&old.instance)
        .filter(|a| old.matches(a))
        .ok_or_else(|| conflict("The writer changed"))?;
    let next = Assignment {
        revision,
        generation: a
            .generation
            .checked_add(1)
            .ok_or_else(|| conflict("Instance generation exhausted"))?,
        ..a.clone()
    };
    if let Some((reason, _)) = restart_blocker(env.tx, env.now, &s.desired, &s.observed, &next)? {
        return Err(ApiError::new(
            atoll_types::ErrorCode::Conflict,
            format!(
                "The writer's node cannot start the replacement ({reason}). The current server is still running."
            ),
        ));
    }
    require_writer_secrets(s, next.group_id, revision)
}

fn require_writer_secrets(
    s: &mut Snapshot,
    group_id: GroupId,
    revision: u64,
) -> Result<(), ApiError> {
    let group = s.desired.group(group_id)?;
    let names = &s.desired.manifest(group.template_id, revision)?.secrets;
    if !names.is_empty() {
        let template = s
            .desired
            .templates
            .get(&group.template_id)
            .ok_or_else(|| missing("Unknown template"))?;
        s.writer_grant = Some(crate::SecretGrant {
            service: group.name.clone(),
            environment: group.environment.clone(),
            template: template.name.clone(),
            names: names.clone(),
        });
    }
    Ok(())
}

// Check all owners before the first drain. Recheck each later batch in case
// a node has restarted on an older agent in the meantime.
fn check_world_recovery(
    s: &Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    rollout: &Rollout,
    batch: &[u32],
) -> Result<(), ApiError> {
    let owners: BTreeSet<_> = if rollout.batch == 0 {
        rollout.slots.iter().map(|slot| slot.node_id).collect()
    } else {
        batch
            .iter()
            .filter_map(|&i| rollout.slots.get(i as usize))
            .map(|slot| slot.node_id)
            .collect()
    };
    for node_id in owners {
        let health = NodeHealth {
            network_id: s.desired.network.id,
            node_id,
        };
        if !health.latest_sample(env.tx)?.is_some_and(|sample| {
            sample.heartbeat.world_recovery
                && env
                    .now
                    .duration_since(sample.at)
                    .is_some_and(|age| age < crate::RUNTIME_LEASE)
        }) {
            return Err(conflict(
                "Wait for a fresh heartbeat from a node agent that supports world recovery before draining a writer",
            ));
        }
    }
    Ok(())
}

fn start_batch(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    group_id: GroupId,
    rollout: &mut Rollout,
    effects: &mut Effects,
) -> Result<(), ApiError> {
    let Some(batch) = rollout.batches.get(rollout.batch as usize).cloned() else {
        return Ok(());
    };
    match rollout.strategy {
        Strategy::Live => {
            rollout.cursor = Some(reload::next_cursor(s)?);
            rollout.switching_since = Some(env.now);
        }
        Strategy::InPlace => check_world_recovery(s, env, rollout, &batch)?,
        Strategy::Surge => {}
    }
    let mut writers = Vec::new();
    for index in batch {
        let slot = rollout
            .slots
            .get_mut(index as usize)
            .ok_or_else(|| missing("Unknown rollout slot"))?;
        if rollout.strategy != Strategy::Live {
            follow(s, slot, rollout.from);
        }
        if slot.state != SlotState::Queued {
            continue;
        }
        if exited(s, slot.old) {
            // A stopped writer still owns data. Check its final outcome in
            // step(), even if it exited before this batch was selected.
            slot.state = if rollout.strategy == Strategy::InPlace {
                SlotState::Replacing
            } else {
                SlotState::Done
            };
            continue;
        }
        match rollout.strategy {
            Strategy::Live => {
                slot.new = Some(slot.old);
                slot.state = SlotState::Replacing;
                effects
                    .events
                    .push(json!({"reload": slot.old, "revision": rollout.to}));
            }
            Strategy::Surge => {
                start_replacement(s, env, (group_id, rollout.to), slot, effects)?;
            }
            Strategy::InPlace => {
                slot.state = SlotState::Replacing;
                writers.push(slot.old);
            }
        }
    }
    if !writers.is_empty() {
        // Check the whole batch before withdrawing anyone. Each restart
        // excludes itself but must see all its peers' new startup peaks.
        group_mut(s, group_id)?.rollout = Some(rollout.clone());
        for &old in &writers {
            preflight_writer(s, env, old, rollout.to)?;
        }
        for old in writers {
            drain(s, group_id, old, Intent::Drain, env.now, effects)?;
        }
    }
    Ok(())
}

/// Evaluate the active batch: check gates, retire or drain old replicas,
/// start the next batch or finish. A failed gate rolls back automatically.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdvanceRollout {
    /// Owning network.
    pub network_id: NetworkId,
    /// Group with a running rollout.
    pub group_id: GroupId,
}

/// Find actionable steps on the installation's store worker. An idle pass
/// needs no writer, receipt or audit. The registry replans each step and
/// rechecks placement, health and generation fences during apply.
pub fn pending_rollouts(
    tx: &impl ReadTransaction,
    store: &Store,
    now: Timestamp,
) -> Result<BTreeMap<GroupId, Result<AdvanceRollout, ApiError>>, ApiError> {
    let mut pending = BTreeMap::new();
    if let Some(networks) = tx.get(crate::repository::NETWORKS, &())? {
        for &network_id in networks.value.keys() {
            // One unreadable network must not stop the rollouts of the others.
            let s = match Snapshot::load(tx, network_id) {
                Ok(s) => s,
                Err(error) => {
                    tracing::error!(network = %network_id, code = ?error.code, "deployment state unreadable, its rollouts wait");
                    continue;
                }
            };
            for group in s.desired.groups.values() {
                if !group.rollout.as_ref().is_some_and(Rollout::running) {
                    continue;
                }
                let request = AdvanceRollout {
                    network_id,
                    group_id: group.id,
                };
                let due = request
                    .preview(tx, store, Boundary::Installation, now)
                    .and_then(|p| Ok(p.impact.approvals.is_empty() && p.changes_desired_state()?));
                match due {
                    Ok(false) => continue,
                    result => {
                        pending.insert(group.id, result.map(|_| request));
                    }
                }
            }
        }
    }
    Ok(pending)
}

impl Change for AdvanceRollout {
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
        scope.network(self.network_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let group = s.desired.group(self.group_id)?.clone();
        let mut rollout = group
            .rollout
            .clone()
            .filter(Rollout::running)
            .ok_or_else(|| conflict("No running rollout for this group"))?;
        let observed = instances(tx, &s, self.group_id, now)?;
        let mut effects = Effects::new(&s, &group)?;
        let env = Env { tx, store, now };
        if rollout.strategy == Strategy::Live {
            reload::advance(&mut s, &env, &group, &observed, &mut rollout, &mut effects)?;
            let g = group_mut(&mut s, self.group_id)?;
            g.rollout = Some(rollout);
            let output = g.clone();
            s.dirty |= output != group;
            return Ok(s.prepare_group(output.clone(), effects.finish(output.rollout.as_ref())));
        }
        if rollout.status == RolloutStatus::RollingBack {
            recovery::advance(&mut s, &env, &group, &observed, &mut rollout, &mut effects)?;
            effects.reserve_maps(&mut s, &env)?;
            let mut queues = None;
            if rollout.status == RolloutStatus::RolledBack {
                group_mut(&mut s, self.group_id)?.revision = rollout.from;
                queues = arena::activate(&mut s, &env, self.group_id, &mut effects)?;
            }
            let g = group_mut(&mut s, self.group_id)?;
            g.rollout = Some(rollout);
            let output = g.clone();
            s.dirty |= output != group;
            let impact = effects.finish(output.rollout.as_ref());
            let mut prepared = s.prepare_group(output, impact);
            prepared.queues = queues;
            return Ok(prepared);
        }
        // A previous batch still serving traffic must remain healthy. Check
        // every lifetime before staging any drain, even while a peer boots.
        let mut failure = None;
        let mut waiting = false;
        for new in rollout.slots.iter().filter_map(|slot| slot.new) {
            if let Some(max) = rollout.settings.max_disconnects
                && crate::admission::disconnects(tx, self.network_id, new.instance, new.generation)?
                    > max
            {
                failure = Some((GateFailure::Disconnects, Some(new)));
                break;
            }
            match gate(
                rollout.settings.limits,
                new,
                observed.get(&new.instance),
                now,
            ) {
                Gate::Pass => {}
                Gate::Wait => waiting = true,
                Gate::Fail(reason) => {
                    failure = Some((reason, Some(new)));
                    break;
                }
            }
        }
        let batch = rollout
            .batches
            .get(rollout.batch as usize)
            .cloned()
            .unwrap_or_default();
        for index in batch {
            if waiting || failure.is_some() {
                break;
            }
            let slot = rollout
                .slots
                .get_mut(index as usize)
                .ok_or_else(|| missing("Unknown rollout slot"))?;
            follow(&s, slot, rollout.from);
            if let Some(gate) = step(
                &mut s,
                &env,
                (&group, &observed),
                (rollout.to, rollout.strategy),
                slot,
                &mut effects,
            )? {
                failure = Some(gate);
                break;
            }
        }
        if let Some((gate, lifetime)) = failure {
            // Discard this step's partial effects. Only the rollback commits.
            let mut s = Snapshot::load(tx, self.network_id)?;
            let mut effects = Effects::new(&s, &group)?;
            let summary = roll_back(tx, &mut s, self.group_id, gate, lifetime, now)?;
            effects.events.push(json!({"rollback": summary}));
            let output = s.desired.group(self.group_id)?.clone();
            let mut impact = effects.finish(output.rollout.as_ref());
            impact.warnings.push(format!(
                "Rollout stopped at the {} health gate",
                serde_json::to_value(gate)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default()
            ));
            if impact.recovery.is_empty() {
                impact.recovery.push(
                    "Plan group.reconcile after the withdrawn lifetimes exit to restore capacity"
                        .into(),
                );
            }
            return Ok(s.prepare_group(output, impact));
        }
        let done = |r: &Rollout| {
            r.batches.get(r.batch as usize).is_some_and(|b| {
                b.iter().all(|&i| {
                    r.slots
                        .get(i as usize)
                        .is_some_and(|slot| slot.state == SlotState::Done)
                })
            })
        };
        while done(&rollout) {
            rollout.batch += 1;
            effects.events.push(json!({"batch": rollout.batch}));
            start_batch(&mut s, &env, self.group_id, &mut rollout, &mut effects)?;
        }
        effects.reserve_maps(&mut s, &env)?;
        let mut queues = None;
        if rollout.batch as usize >= rollout.batches.len() {
            rollout.status = RolloutStatus::Completed;
            group_mut(&mut s, self.group_id)?.revision = rollout.to;
            queues = arena::activate(&mut s, &env, self.group_id, &mut effects)?;
            effects.events.push(json!({"completed": rollout.to}));
            effects.impact.recovery.push(if rollout.completed_irreversible() {
                "Plan group.rollout.rollback to stop the writers before restoring their checkpoints".into()
            } else {
                format!("Begin another rollout to revision {} to return", rollout.from)
            });
        }
        let output = {
            let g = group_mut(&mut s, self.group_id)?;
            if g.rollout.as_ref() != Some(&rollout) {
                g.rollout = Some(rollout);
            }
            g.clone()
        };
        if output != group {
            s.dirty = true;
        }
        let impact = effects.finish(output.rollout.as_ref());
        let mut prepared = s.prepare_group(output, impact);
        prepared.queues = queues;
        Ok(prepared)
    }
}

type Failed = Option<(GateFailure, Option<Lifetime>)>;

fn step(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    (group, observed): (&Group, &BTreeMap<InstanceId, Instance>),
    (to, strategy): (u64, Strategy),
    slot: &mut Slot,
    effects: &mut Effects,
) -> Result<Failed, ApiError> {
    let now = env.now;
    let old = observed.get(&slot.old.instance);
    if slot.state == SlotState::Replacing && strategy == Strategy::InPlace {
        if !exited(s, slot.old) {
            return Ok(None);
        }
        let outcome = s
            .observed
            .get(&slot.old.instance)
            .filter(|t| t.generation == slot.old.generation && t.phase == Phase::Stopped)
            .and_then(|t| t.outcome.clone());
        let Some(RuntimeOutcome::Saved { generation, digest }) = outcome else {
            return Ok(Some((GateFailure::Checkpoint, Some(slot.old))));
        };
        slot.checkpoint = Some(Checkpoint { generation, digest });
        restart_writer(s, env, to, slot, false, effects)?;
        return Ok(None);
    }
    if matches!(slot.state, SlotState::Replacing | SlotState::Restarting) {
        let new = slot
            .new
            .ok_or_else(|| missing("Missing replacement lifetime"))?;
        effects.events.push(json!({"passed": new}));
        slot.state = if strategy == Strategy::InPlace {
            SlotState::Done
        } else {
            SlotState::Retiring
        };
    }
    if slot.state == SlotState::Retiring {
        if exited(s, slot.old) {
            slot.state = SlotState::Done;
        } else if empty(env, s, group, old, slot.old, effects)? {
            drain(s, group.id, slot.old, Intent::Drain, now, effects)?;
            slot.state = SlotState::Draining;
        }
    }
    if slot.state == SlotState::Draining && exited(s, slot.old) {
        slot.state = SlotState::Done;
    }
    Ok(None)
}

// Keep the process running until both the seat ledger and a fresh runtime
// sample attest it is empty. The retiring flag closes admission meanwhile.
fn empty(
    env: &Env<'_, impl ReadTransaction>,
    s: &Snapshot,
    group: &Group,
    instance: Option<&Instance>,
    lifetime: Lifetime,
    effects: &mut Effects,
) -> Result<bool, ApiError> {
    let network = s.desired.network.id;
    if matches!(
        group.kind,
        GroupKind::Game | GroupKind::Arena | GroupKind::Dev
    ) && crate::queues::load(env.tx, network)?
        .dedicated(group.id)
        .any(|id| id == (lifetime.instance, lifetime.generation))
    {
        effects.events.push(json!({"match_in_progress": lifetime}));
        return Ok(false);
    }
    let replica = lifetime.instance.to_string();
    if instance.and_then(|i| i.runtime.as_ref()?.connections) != Some(0)
        || crate::admission::inspect(env.tx, network, env.now)?
            .reservations
            .iter()
            .any(|seat| {
                seat.target.replica == replica && seat.target.generation == lifetime.generation
            })
    {
        effects
            .events
            .push(json!({"waiting_for_players": lifetime}));
        return Ok(false);
    }
    if in_match(group.kind, instance)
        && !(group.kind == GroupKind::Dev
            && crate::scaling::dev_retirable(env.tx, s, group.id, lifetime.instance, env.now)?)
    {
        effects.events.push(json!({"match_in_progress": lifetime}));
        return Ok(false);
    }
    Ok(true)
}

/// Roll back a deployment. On a halted world rollout, restore the recorded
/// checkpoints and start the previous template. Later world changes are lost.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RollbackRollout {
    /// Owning network.
    pub network_id: NetworkId,
    /// Group with a running, halted or completed irreversible rollout.
    pub group_id: GroupId,
}

impl Change for RollbackRollout {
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
        scope.network(self.network_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let group = s.desired.group(self.group_id)?.clone();
        let mut effects = Effects::new(&s, &group)?;
        match group.rollout.clone() {
            Some(r) if r.status == RolloutStatus::Running || r.completed_irreversible() => {
                if r.completed_irreversible() && group.manual.is_some_and(|m| m.expires_at > now) {
                    return Err(conflict(
                        "Remove the manual override or wait for it to expire before rolling back",
                    ));
                }
                if r.strategy == Strategy::InPlace
                    && r.settings.migration == Some(Migration::RestoreRequired)
                    && effects.impact.approvals.is_empty()
                {
                    effects.impact.approvals.push("ops.production".into());
                }
                if r.needs_restore() {
                    require_writer_secrets(&mut s, self.group_id, r.from)?;
                }
                let summary =
                    roll_back(tx, &mut s, self.group_id, GateFailure::Requested, None, now)?;
                effects.events.push(json!({"rollback": summary}));
            }
            Some(mut r) if r.status == RolloutStatus::Halted && r.restoration.is_some() => {
                r.status = RolloutStatus::RollingBack;
                effects
                    .events
                    .push(json!({"retry_restoration":r.restoration.take()}));
                group_mut(&mut s, self.group_id)?.rollout = Some(r);
                s.dirty = true;
            }
            Some(r) if r.needs_game_launch() => {
                return Err(conflict(
                    "Run game.launch with a different published release",
                ));
            }
            Some(r) if r.status == RolloutStatus::Halted => {
                worlds::restore(&mut s, &Env { tx, store, now }, &group, r, &mut effects)?;
            }
            Some(r) if r.status == RolloutStatus::Restoring => {
                return Err(conflict(
                    "Wait for the current restore attempts to finish, then check group.get",
                ));
            }
            Some(r) if r.status == RolloutStatus::Completed => {
                return Err(conflict(
                    "Begin another rollout to the previous revision instead. If that pins another content release, the group stops following its Kraken environment",
                ));
            }
            Some(r) if r.strategy == Strategy::Live && r.status == RolloutStatus::RollingBack => {
                return Err(conflict(
                    "The servers are already returning to the previous release. One that cannot apply it is drained after max_startup_seconds. Plan instance.drain for it to end this sooner",
                ));
            }
            Some(r) if r.strategy == Strategy::Live && r.status == RolloutStatus::RestoreFailed => {
                return Err(conflict(
                    "This rollback has ended. Servers that could not apply the previous release are draining. Plan group.reconcile after they exit",
                ));
            }
            _ => return Err(conflict("No running rollout for this group")),
        }
        let output = s.desired.group(self.group_id)?.clone();
        let mut impact = effects.finish(output.rollout.as_ref());
        if impact.recovery.is_empty() {
            impact.recovery.push(
                "Plan group.reconcile after the withdrawn lifetimes exit to restore capacity"
                    .into(),
            );
        }
        Ok(s.prepare_group(output, impact))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::TemplateId;

    fn assignment(node: NodeId, n: u8) -> Assignment {
        Assignment {
            id: InstanceId::generate(),
            group_id: GroupId::generate(),
            node_id: node,
            generation: 1,
            restarts: 0,
            port: 27000 + u16::from(n),
            intent: Intent::Run,
            template_id: TemplateId::generate(),
            revision: 1,
        }
    }

    #[test]
    fn batches_start_with_the_canary_and_alternate_hosts() {
        let (a, b) = (NodeId::generate(), NodeId::generate());
        let list: Vec<Assignment> = (0..5)
            .map(|n| assignment(if n < 3 { a } else { b }, n))
            .collect();
        let refs: Vec<&Assignment> = list.iter().collect();
        let settings = RolloutSettings {
            canary: 1,
            batch: 2,
            max_disconnects: None,
            limits: CanaryLimits {
                max_startup_seconds: 1,
                max_tick_ns: 1,
                max_rss_bytes: 1,
                min_tps_milli: 1,
            },
            migration: None,
        };
        let (slots, batches) = schedule(&refs, settings);
        assert_eq!(batches, vec![vec![0], vec![1, 2], vec![3, 4]]);
        let hosts: Vec<NodeId> = slots.iter().map(|s| s.node_id).collect();
        assert_ne!(hosts[1], hosts[2], "a batch spans both hosts");
        assert_eq!(slots.len(), 5);
        let (_, none) = schedule(&[], settings);
        assert!(none.is_empty());
    }
}
