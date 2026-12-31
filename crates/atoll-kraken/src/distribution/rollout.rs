use std::{collections::BTreeSet, num::NonZeroU32, time::Duration};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction};
use atoll_types::{
    AccountId, ApiError, ContentId, ErrorCode, NetworkId, OperationId, ReleaseId, Timestamp,
};
use serde::{Deserialize, Serialize};

use super::{Acknowledgement, Grant, Hub, Phase, grant::denied};
use crate::{
    Candidate, DraftId, Kraken, ReleaseManifest, Result, RevisionRef, draft,
    history::{self, Attribution},
    publish,
    release::{AUDIT, GENERATIONS, conflict, environment, release},
    schema::{invalid, valid_id},
};

/// Longest time between scheduling a gate and its delivery start.
const MAX_START_DELAY: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Gate the next committed generation. A schedule and group filter can be
/// combined. Use [Hub::schedule_guarded] for automatic forward recovery.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rollout {
    /// Must be the environment's next generation when scheduled.
    pub generation: u64,
    /// Optional earliest delivery time, at most 30 days ahead.
    pub start_at: Option<Timestamp>,
    /// Any matching group may receive the candidate. Empty means everyone.
    pub groups: BTreeSet<String>,
    /// Halt on this many distinct rejecting consumers.
    pub reject_at: NonZeroU32,
}

/// What finishing a gate does to its release. Only one is possible at a time.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FinishEffect {
    /// Remove the gate of a candidate that is not published yet.
    Cancel,
    /// Take back a published release before its start time and publish the
    /// baseline again.
    Withdraw,
    /// Deliver the current release to every consumer.
    Deliver,
}

/// A staff decision restricted to this reviewed candidate and its exact parent.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Recovery {
    /// Approved deployment digest.
    pub candidate: BlobId,
    /// Draft of the candidate. Older gates may lack it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<DraftId>,
    /// Prior compatible release.
    pub baseline: ReleaseId,
    /// Account authorizing recovery when scheduling the canary.
    pub authorized_by: AccountId,
    /// Decision time for attribution retention. Older gates may lack a date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorized_at: Option<Timestamp>,
    /// New generation committed atomically with the threshold rejection.
    pub restored: Option<ReleaseId>,
}

/// Current gate and rejection evidence, durable across hub restarts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RolloutStatus {
    /// Delivery policy.
    pub plan: Rollout,
    /// Consumers rejecting this exact generation, deduplicated across retries.
    pub rejected: BTreeSet<String>,
    /// Absent for the original halt-only policy.
    #[serde(default)]
    pub recovery: Option<Recovery>,
    /// The decision time passed without success and the baseline could not be
    /// verified. Delivery is halted for a manual replacement.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
}

impl RolloutStatus {
    /// No new consumer can receive this candidate once the threshold is met.
    pub fn halted(&self) -> bool {
        self.stopped || self.rejected.len() >= self.plan.reject_at.get() as usize
    }

    fn recovered(&self) -> bool {
        self.recovery.as_ref().is_some_and(|r| r.restored.is_some())
    }
}

/// Durable data for the per-consumer deployment display. Generations advance
/// independently, so a failed update leaves the last activation visible.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConsumerStatus {
    /// Latest generation assigned for delivery.
    pub desired: u64,
    /// Most recent download.
    pub downloaded: Option<Acknowledgement>,
    /// Most recent successful compilation.
    pub staged: Option<Acknowledgement>,
    /// Last completely active release.
    pub active: Option<Acknowledgement>,
    /// Latest failure, including its generation, time and redacted reason.
    pub rejected: Option<Acknowledgement>,
    /// First generation in an ongoing replay or unacknowledged installation.
    #[serde(default)]
    pub pending_from: Option<u64>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Policy {
    pub(super) floor: u64,
    pub(crate) rollout: Option<RolloutStatus>,
    /// Evidence of the latest gate that ended by itself.
    #[serde(default)]
    pub(crate) settled: Option<super::Settled>,
    /// Drafts whose gate expired before their publication. Each one needs a
    /// new gate or an explicit decision to publish without one.
    #[serde(default)]
    pub(crate) expired: BTreeSet<DraftId>,
}

pub(crate) type Scope = (NetworkId, String);
pub(crate) const POLICY: Table<Scope, Policy> = Table::new("kraken.distribution", 1);
pub(crate) const STATUS: Table<(Scope, String), ConsumerStatus> = Table::new("kraken.consumers", 1);
pub(crate) const CONSUMERS: Table<Scope, BTreeSet<String>> = Table::new("kraken.consumer_index", 1);

pub(super) struct Window {
    pub(super) desired: u64,
    pub(super) floor: u64,
    pub(super) tail: u64,
    pub(super) wake: Option<Duration>,
}

impl Policy {
    pub(crate) fn load(tx: &impl ReadTransaction, scope: &Scope) -> atoll_store::Result<Self> {
        Ok(tx
            .get(POLICY, scope)?
            .map(|row| row.value)
            .unwrap_or_default())
    }

    pub(crate) fn save(
        &self,
        tx: &mut impl WriteTransaction,
        scope: &Scope,
    ) -> atoll_store::Result<()> {
        tx.put(POLICY, scope, self, None)?;
        tx.append("kraken.distribution.changed", scope)?;
        Ok(())
    }

    /// A gate with automatic recovery that still waits for a decision.
    pub(crate) fn open(&self) -> Option<&RolloutStatus> {
        self.rollout
            .as_ref()
            .filter(|gate| gate.recovery.is_some() && !gate.halted())
    }

    fn schedule(&mut self, head: u64, plan: Rollout, recovery: Option<Recovery>) -> Result<()> {
        if self.rollout.as_ref().is_some_and(|r| !r.recovered())
            || head.checked_add(1) != Some(plan.generation)
        {
            return Err(conflict("schedule an ungated next generation"));
        }
        if plan.groups.len() > 100 || plan.groups.iter().any(|g| g.len() > 128 || !valid_id(g)) {
            return Err(invalid(
                "provide up to 100 rollout groups of at most 128 bytes",
            ));
        }
        // A mistyped year must not close the environment for decades.
        let latest = Timestamp::now().checked_add(MAX_START_DELAY);
        if plan
            .start_at
            .is_some_and(|at| latest.is_none_or(|latest| at > latest))
        {
            return Err(invalid("start the rollout within the next 30 days"));
        }
        self.settled = None;
        self.rollout = Some(RolloutStatus {
            plan,
            rejected: BTreeSet::new(),
            recovery,
            stopped: false,
        });
        Ok(())
    }

    pub(crate) fn guard(
        &mut self,
        tx: &impl ReadTransaction,
        scope: &Scope,
        plan: Rollout,
        candidate: BlobId,
        actor: AccountId,
    ) -> Result<ReleaseManifest> {
        let n = scope.0;
        let env = environment(tx, n, &scope.1)?;
        let proposal = publish::candidate(tx, n, candidate)?;
        let item = draft::draft(tx, n, proposal.draft)?;
        if item.environment != scope.1 {
            return Err(conflict(
                "rollout candidate targets a different environment",
            ));
        }
        let proposal = publish::approved(tx, n, &item, candidate)?;
        let id = env
            .active
            .ok_or_else(|| invalid("automatic recovery needs a published baseline"))?;
        let baseline = release(tx, n, id)?;
        env.check(&baseline.compatibility)?;
        crate::parts::check_versions(tx, n, &baseline.content)?;
        crate::restore::compatible(tx, n, &baseline, &proposal.manifest)?;
        self.schedule(
            env.generation,
            plan,
            Some(Recovery {
                candidate,
                draft: Some(item.id),
                baseline: id,
                authorized_by: actor,
                authorized_at: Some(Timestamp::now()),
                restored: None,
            }),
        )?;
        self.expired.remove(&item.id);
        Ok(baseline)
    }

    /// Remove the gate. For a withdrawal it returns the baseline instead and
    /// keeps the gate. The caller then restores that baseline with
    /// [`super::settle::revert`]. The start time decides which effect is
    /// possible, so a stated intent is refused once the other one is true.
    pub(crate) fn finish(
        &mut self,
        generation: u64,
        head: u64,
        intent: Option<FinishEffect>,
        now: Timestamp,
    ) -> Result<Option<ReleaseId>> {
        let gate = self
            .rollout
            .as_ref()
            .filter(|r| r.plan.generation == generation)
            .ok_or_else(|| conflict("rollout changed"))?;
        let effect = if head < generation {
            FinishEffect::Cancel
        } else if !gate.halted() && gate.plan.start_at.is_some_and(|at| at > now) {
            FinishEffect::Withdraw
        } else {
            FinishEffect::Deliver
        };
        // Without an intent a release never disappears before its start.
        if intent.map_or(effect == FinishEffect::Withdraw, |wanted| wanted != effect) {
            return Err(conflict(match effect {
                FinishEffect::Cancel => {
                    "the guarded release is not published yet. Only the effect cancel is possible"
                }
                FinishEffect::Withdraw => {
                    "the release has not started. Wait until the scheduled start, or set effect to withdraw to publish the baseline again"
                }
                FinishEffect::Deliver => {
                    "the release has started or was halted. Only the effect deliver is possible. Restore an earlier release to take it back"
                }
            }));
        }
        if effect == FinishEffect::Withdraw {
            let recovery = gate.recovery.as_ref().ok_or_else(|| {
                conflict("this gate has no baseline. Wait until the scheduled start")
            })?;
            return Ok(Some(recovery.baseline));
        }
        if gate.halted() {
            if head <= generation {
                return Err(conflict("supersede the halted release before resuming"));
            }
            self.floor = self.floor.max(generation + 1);
        }
        self.rollout = None;
        Ok(None)
    }
}

/// No competing draft can consume an authorized canary's generation. When
/// verification failed at the threshold, allow a reviewed manual replacement.
pub(crate) fn check_rollout(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    proposal: &Candidate,
    publisher: AccountId,
    drop_guard: bool,
) -> Result<()> {
    let scope = (network, proposal.manifest.environment.clone());
    let before = Policy::load(tx, &scope)?;
    let mut policy = before.clone();
    if super::settle::expire(tx, &scope, &mut policy, Timestamp::now())?.is_some() {
        super::settle::save(tx, &scope, &before, &policy)?;
    }
    if check_guard(&policy, proposal.draft, drop_guard)? {
        let before = policy.clone();
        policy.expired.remove(&proposal.draft);
        policy.save(tx, &scope)?;
        history::record(
            tx,
            network,
            Attribution::account(publisher),
            "kraken.rollout.drop",
            &scope.1,
            &before,
            &policy,
        )?;
    }
    if let Some(gate) = &policy.rollout
        && let Some(recovery) = &gate.recovery
    {
        if gate.recovered() {
            policy.rollout = None;
            policy.save(tx, &scope)?;
        } else if !gate.halted() && recovery.candidate != proposal.digest {
            return Err(conflict(
                "a guarded rollout is open. Finish it with kraken.rollout.finish, or wait until it ends by itself. kraken.rollout.get shows when",
            ));
        }
    }
    Ok(())
}

/// Whether this publication drops an expired guard. Without the explicit
/// decision the draft stays protected, also when it is submitted again.
pub(crate) fn check_guard(policy: &Policy, draft: DraftId, drop_guard: bool) -> Result<bool> {
    match (policy.expired.contains(&draft), drop_guard) {
        (true, false) => Err(conflict(
            "the guarded rollout of this draft expired before its publication. Schedule it again with kraken.rollout.schedule, or publish with drop_guard set to true to reach every consumer at once",
        )),
        (false, true) => Err(invalid(
            "this draft has no expired guard. Publish without drop_guard",
        )),
        (dropped, _) => Ok(dropped),
    }
}

/// A discarded draft can never be published, so its expired guard ends.
pub(crate) fn forget(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    item: &draft::Draft,
) -> atoll_store::Result<()> {
    let scope = (network, item.environment.clone());
    let mut policy = Policy::load(tx, &scope)?;
    if policy.expired.remove(&item.id) {
        policy.save(tx, &scope)?;
    }
    Ok(())
}

pub(crate) fn check_settings(
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: &str,
) -> Result<()> {
    let scope = (network, name.to_owned());
    let mut policy = Policy::load(tx, &scope)?;
    let expired = super::settle::expire(tx, &scope, &mut policy, Timestamp::now())?.is_some();
    if !expired && policy.open().is_some() {
        return Err(conflict(
            "finish the guarded rollout with kraken.rollout.finish before changing settings",
        ));
    }
    Ok(())
}

// Consumer identities and live deployment state stay out of editorial backups.
// An unresolved canary must not turn into a general release on import.
pub(crate) fn check_backup(
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: &str,
) -> atoll_store::Result<()> {
    let policy = Policy::load(tx, &(network, name.to_owned()))?;
    if policy.rollout.is_some_and(|gate| !gate.recovered()) {
        return Err(conflict("resolve the rollout before exporting this network").into());
    }
    // The archive carries drafts but no guards. Every draft here can still be
    // published, so an import would let it reach everyone without a warning.
    if let Some(draft) = policy.expired.first() {
        return Err(ApiError::new(ErrorCode::Conflict, format!(
            "draft {draft} has an expired rollout guard, which an export would lose. Publish or discard the draft before exporting this network"
        ))
        .into());
    }
    Ok(())
}

/// Keep the baseline, the gated candidate and every installation between the
/// last activation and the assigned head. This includes in-flight replay.
pub(crate) fn retained_generations(
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: &str,
) -> atoll_store::Result<BTreeSet<u64>> {
    let scope = (network, name.to_owned());
    let mut pins = BTreeSet::new();
    if let Some(gate) = Policy::load(tx, &scope)?.rollout {
        pins.insert(gate.plan.generation - 1);
        if gate.plan.generation <= environment(tx, network, name)?.generation {
            pins.insert(gate.plan.generation);
        }
    }
    if let Some(consumers) = tx.get(CONSUMERS, &scope)? {
        for consumer in consumers.value {
            let status = tx
                .get(STATUS, &(scope.clone(), consumer))?
                .ok_or_else(|| invalid("incomplete consumer index"))?
                .value;
            let active = status.active.map_or(0, |ack| ack.generation);
            pins.extend([active, status.desired]);
            if let Some(first) = status.pending_from {
                pins.extend(first..=status.desired);
            }
            for ack in [status.downloaded, status.staged].into_iter().flatten() {
                if ack.generation > active {
                    pins.insert(ack.generation);
                }
            }
        }
    }
    pins.remove(&0);
    Ok(pins)
}

pub(crate) fn raise_floor(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    name: &str,
    floor: u64,
) -> atoll_store::Result<()> {
    let scope = (network, name.to_owned());
    let mut policy = Policy::load(tx, &scope)?;
    if floor > policy.floor {
        policy.floor = floor;
        policy.save(tx, &scope)?;
    }
    Ok(())
}

fn window_in(
    tx: &impl ReadTransaction,
    scope: &Scope,
    grant: &Grant,
) -> atoll_store::Result<Window> {
    let policy = Policy::load(tx, scope)?;
    let head = environment(tx, scope.0, &scope.1)?.generation;
    let mut desired = head;
    let mut wake = None;
    if let Some(gate) = policy.rollout
        && head >= gate.plan.generation
    {
        let plan = &gate.plan;
        let assigned = gate.halted()
            && tx
                .get(STATUS, &(scope.clone(), grant.consumer.clone()))?
                .is_some_and(|s| s.value.desired >= plan.generation);
        if gate.recovered() {
            // Untouched consumers stay on the original baseline. Only consumers
            // that received the canary need the new recovery generation.
            if !assigned {
                desired = plan.generation - 1;
            }
        } else {
            wake = plan
                .start_at
                .and_then(|t| t.duration_since(Timestamp::now()))
                .filter(|d| !d.is_zero());
            let eligible = plan.groups.is_empty() || !plan.groups.is_disjoint(&grant.groups);
            desired = if eligible && wake.is_none() && (!gate.halted() || assigned) {
                plan.generation
            } else {
                plan.generation - 1
            };
        }
    }
    Ok(Window {
        desired,
        floor: policy.floor.min(desired),
        tail: tx.outbox_tail()?,
        wake,
    })
}

/// Grant-restricted management reads must use the same gate as subscriptions.
pub(crate) fn projected_release(
    tx: &impl ReadTransaction,
    network: NetworkId,
    grant: &Grant,
) -> Result<Option<ReleaseId>> {
    let scope = (network, grant.environment.clone());
    let desired = window_in(tx, &scope, grant)?.desired;
    let env = environment(tx, network, &scope.1)?;
    if desired == env.generation {
        return Ok(env.active);
    }
    if desired == 0 {
        return Ok(None);
    }
    Ok(Some(
        tx.get(GENERATIONS, &(network, scope.1, desired))?
            .ok_or_else(|| invalid("missing rollout generation"))?
            .value,
    ))
}

/// Whether an immutable publication can still be selected for an explicit pin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReleaseTrial {
    /// Published without a gate, or delivered after its trial.
    Available,
    /// Published under a gate that has not decided yet.
    OnTrial,
    /// Delivery stopped or the gate restored its baseline.
    Withdrawn,
}

impl ReleaseTrial {
    /// Check the exact release in the caller's transaction. The gate can be
    /// cleared or reused, but the next generation's audit survives collection
    /// and records a recovery even when the baseline bytes never changed.
    pub fn read(tx: &impl ReadTransaction, network: NetworkId, id: ReleaseId) -> Result<Self> {
        let audit = tx
            .get(AUDIT, &(network, id))?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown content release"))?
            .value;
        let scope = (network, audit.environment);
        let policy = Policy::load(tx, &scope)?;
        if let Some(gate) = policy
            .rollout
            .filter(|g| g.plan.generation == audit.generation)
        {
            return Ok(if gate.halted() {
                ReleaseTrial::Withdrawn
            } else {
                ReleaseTrial::OnTrial
            });
        }
        let head = environment(tx, scope.0, &scope.1)?;
        if audit.generation < head.generation {
            let incomplete = || conflict("Cannot verify this release's rollout history");
            let next = tx
                .get(GENERATIONS, &(scope.0, scope.1, audit.generation + 1))?
                .ok_or_else(incomplete)?
                .value;
            let next = tx
                .get(AUDIT, &(network, next))?
                .ok_or_else(incomplete)?
                .value;
            if next.guard_recovery || next.replaced_halted {
                return Ok(ReleaseTrial::Withdrawn);
            }
        }
        Ok(ReleaseTrial::Available)
    }
}

fn followed(
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: &str,
) -> atoll_store::Result<Option<ReleaseId>> {
    let env = environment(tx, network, name)?;
    let scope = (network, name.to_owned());
    let gate = Policy::load(tx, &scope)?
        .rollout
        .filter(|gate| gate.plan.generation <= env.generation);
    let Some(gate) = gate else {
        return Ok(env.active);
    };
    let baseline = gate.plan.generation - 1;
    if baseline == 0 {
        return Ok(None);
    }
    let row = tx
        .get(GENERATIONS, &(network, scope.1, baseline))?
        .ok_or_else(|| invalid("missing rollout generation"))?;
    Ok(Some(row.value))
}

impl<S: Storage> Kraken<S> {
    /// Check the trial of a publication in this network.
    pub fn release_trial(&self, tx: &impl ReadTransaction, id: ReleaseId) -> Result<ReleaseTrial> {
        ReleaseTrial::read(tx, self.network, id)
    }

    /// The release that servers following this environment should run. While a
    /// gate holds back its candidate, that is the gate's baseline. A server is
    /// never part of a canary. It gets the candidate once the gate has ended by
    /// widening, and stays on the baseline after a recovery.
    pub fn followed_release(&self, name: &str) -> Result<Option<ReleaseId>> {
        Ok(self.store.read(|tx| followed(tx, self.network, name))?)
    }

    /// The release of [Self::followed_release] in the caller's snapshot, if
    /// it has this entry with this type.
    pub fn followed_entry(
        &self,
        tx: &impl ReadTransaction,
        name: &str,
        family: &str,
        id: ContentId,
    ) -> Result<Option<(ReleaseId, RevisionRef)>> {
        let Some(current) = followed(tx, self.network, name)? else {
            return Ok(None);
        };
        let content = release(tx, self.network, current)?.content;
        let row = content
            .get(&id)
            .filter(|row| row.schema == family && !row.tombstone);
        Ok(row.map(|row| (current, row.reference())))
    }
}

impl<S: Storage> Hub<S> {
    fn scope(&self) -> Scope {
        (self.cms.network, self.environment.clone())
    }

    // The operation registry supplies its own authenticated audit context.
    // These direct administrative calls record the same changes locally.
    fn edit_policy(
        &self,
        actor: Attribution,
        action: &'static str,
        edit: impl FnOnce(&S::Writer, &mut Policy) -> Result<()>,
    ) -> Result<()> {
        let scope = self.scope();
        Ok(self.cms.store.write(|tx| {
            let before = Policy::load(tx, &scope)?;
            let mut after = before.clone();
            edit(tx, &mut after)?;
            after.save(tx, &scope)?;
            history::record(tx, scope.0, actor, action, &scope.1, &before, &after)?;
            Ok(())
        })?)
    }

    /// Retire cursors strictly below this generation without deleting any
    /// releases, audit history or other outbox subscribers' events.
    pub fn compact(&self, floor: u64) -> Result<()> {
        self.edit_policy(
            self.cms.attribution.clone(),
            "kraken.rollout.compact",
            |tx, policy| {
                let head = environment(tx, self.cms.network, &self.environment)?.generation;
                if floor < policy.floor || floor > head {
                    return Err(invalid("invalid replay floor"));
                }
                policy.floor = floor;
                Ok(())
            },
        )
    }

    /// Install a halt-only gate for the next generation.
    pub fn schedule(&self, plan: Rollout) -> Result<()> {
        self.edit_policy(
            self.cms.attribution.clone(),
            "kraken.rollout.schedule",
            |tx, policy| {
                let head = environment(tx, self.cms.network, &self.environment)?.generation;
                policy.schedule(head, plan, None)
            },
        )
    }

    /// Preauthorize recovery to the current head for one approved candidate.
    /// Publish that candidate through the ordinary review and publication path.
    pub fn schedule_guarded(
        &self,
        plan: Rollout,
        candidate: BlobId,
        actor: AccountId,
    ) -> Result<()> {
        let scope = self.scope();
        let base = self.cms.store.read(|tx| {
            let mut policy = Policy::load(tx, &scope)?;
            Ok(policy.guard(tx, &scope, plan.clone(), candidate, actor)?)
        })?;
        self.cms.accept(&self.cms.candidate(candidate)?)?;
        self.cms.verify(&base)?;
        self.edit_policy(
            self.cms.attribution.by(actor),
            "kraken.rollout.schedule",
            |tx, policy| {
                policy.guard(tx, &scope, plan, candidate, actor)?;
                Ok(())
            },
        )
    }

    /// Inspect the current gate.
    pub fn rollout(&self) -> Result<Option<RolloutStatus>> {
        Ok(self
            .cms
            .store
            .read(|tx| Ok(Policy::load(tx, &self.scope())?.rollout))?)
    }

    /// Expand a successful canary, cancel an unpublished gate or acknowledge
    /// recovery. Never replay a failed generation when widening delivery. The
    /// `kraken.rollout.finish` operation can also withdraw a published release
    /// before its start.
    pub fn finish_rollout(&self, generation: u64) -> Result<()> {
        self.edit_policy(
            self.cms.attribution.clone(),
            "kraken.rollout.finish",
            |tx, policy| {
                let head = environment(tx, self.cms.network, &self.environment)?.generation;
                policy.finish(generation, head, None, Timestamp::now())?;
                Ok(())
            },
        )
    }

    /// Look up the latest desired, downloaded, staged, active and rejected
    /// generations in this network and environment.
    pub fn status(&self, consumer: &str) -> Result<Option<ConsumerStatus>> {
        Ok(self
            .cms
            .store
            .read(|tx| tx.get(STATUS, &(self.scope(), consumer.to_owned())))?
            .map(|r| r.value))
    }

    pub(super) fn window(&self, grant: &Grant) -> Result<Window> {
        grant.check()?;
        Ok(self
            .cms
            .store
            .read(|tx| window_in(tx, &self.scope(), grant))?)
    }

    // Recheck the delivered generation under the writer so a racing recovery
    // or compaction cannot leak a skipped candidate or a reclaimed generation.
    pub(super) fn assign(&self, grant: &Grant, desired: u64, delivered: u64) -> Result<()> {
        let scope = self.scope();
        let key = (scope.clone(), grant.consumer.clone());
        self.cms.store.write(|tx| {
            grant.check()?;
            let window = window_in(tx, &scope, grant)?;
            if window.desired < desired || delivered < window.floor {
                return Err(denied().into());
            }
            let before = tx.get(STATUS, &key)?.map(|row| row.value);
            if before.is_none() {
                let mut consumers = tx
                    .get(CONSUMERS, &scope)?
                    .map(|r| r.value)
                    .unwrap_or_default();
                consumers.insert(grant.consumer.clone());
                tx.put(CONSUMERS, &scope, &consumers, None)?;
            }
            let mut status = before.clone().unwrap_or_default();
            status.desired = status.desired.max(desired);
            status.pending_from = Some(status.pending_from.map_or(delivered, |g| g.min(delivered)));
            if before.as_ref() != Some(&status) {
                tx.put(STATUS, &key, &status, None)?;
                history::record(
                    tx,
                    scope.0,
                    delivery(grant),
                    "kraken.rollout.assign",
                    &key,
                    &before,
                    &status,
                )?;
            }
            Ok(())
        })?;
        Ok(())
    }

    pub(super) fn acknowledge(&self, grant: &Grant, ack: Acknowledgement) -> Result<()> {
        if ack.consumer != grant.consumer
            || serde_json::to_vec(&ack)
                .map_err(atoll_store::Error::from)?
                .len()
                > 8192
        {
            return Err(denied());
        }
        let scope = self.scope();
        // Verify retained bytes outside the writer. A failed verification must
        // still persist the rejection and halt delivery for manual recovery.
        let verified = if matches!(ack.phase, Phase::Rejected(_)) {
            self.rollout()?
                .filter(|gate| {
                    gate.plan.generation == ack.generation
                        && !gate.halted()
                        && !gate.rejected.contains(&ack.consumer)
                })
                .and_then(|gate| gate.recovery)
                .map(|recovery| self.cms.release(recovery.baseline))
                .transpose()?
                .filter(|base| self.cms.verify(base).is_ok())
        } else {
            None
        };
        self.cms.store.write(|tx| {
            grant.check()?;
            let key = (scope.clone(), grant.consumer.clone());
            let before = tx.get(STATUS, &key)?.ok_or_else(denied)?.value;
            let mut status = before.clone();
            if ack.generation > status.desired {
                return Err(denied().into());
            }
            let correlation = OperationId::generate();
            let slot = match ack.phase {
                Phase::Downloaded => &mut status.downloaded,
                Phase::Staged => &mut status.staged,
                Phase::Activated => &mut status.active,
                Phase::Rejected(_) => {
                    reject(tx, &scope, &ack, verified.as_ref(), correlation)?;
                    &mut status.rejected
                }
            };
            if slot.as_ref().is_none_or(|old| {
                old.generation < ack.generation
                    || (old.generation == ack.generation && old.at < ack.at)
            }) {
                let activated = matches!(ack.phase, Phase::Activated);
                let generation = ack.generation;
                *slot = Some(ack);
                if activated {
                    status.pending_from = (generation < status.desired).then(|| generation + 1);
                }
                tx.put(STATUS, &key, &status, None)?;
                history::record(
                    tx,
                    scope.0,
                    Attribution {
                        correlation: Some(correlation),
                        ..delivery(grant)
                    },
                    "kraken.rollout.acknowledge",
                    &key,
                    &before,
                    &status,
                )?;
            }
            Ok(())
        })?;
        Ok(())
    }
}

fn delivery(grant: &Grant) -> Attribution {
    Attribution {
        actor: history::Subject::Consumer(BlobId::digest(grant.consumer.as_bytes())),
        reason: history::Reason::Delivery,
        ..Attribution::system()
    }
}

fn reject(
    tx: &mut impl WriteTransaction,
    scope: &Scope,
    ack: &Acknowledgement,
    verified: Option<&ReleaseManifest>,
    correlation: OperationId,
) -> atoll_store::Result<()> {
    let before = Policy::load(tx, scope)?;
    let mut policy = before.clone();
    let Some(gate) = &mut policy.rollout else {
        return Ok(());
    };
    if gate.plan.generation != ack.generation
        || gate.halted()
        || !gate.rejected.insert(ack.consumer.clone())
    {
        return Ok(());
    }
    let mut action = "kraken.rollout.reject";
    if gate.halted()
        && let Some(recovery) = &mut gate.recovery
    {
        if let Some(base) = verified.filter(|m| m.release == recovery.baseline) {
            let env = environment(tx, scope.0, &scope.1)?;
            let id = env
                .active
                .filter(|_| env.generation == ack.generation)
                .ok_or_else(|| conflict("rollout generation changed"))?;
            let failed = release(tx, scope.0, id)?;
            let rejections = gate.rejected.len();
            let restored = crate::restore::automatic(
                tx,
                scope.0,
                &failed,
                base,
                recovery.authorized_by,
                Some(rejections),
                Attribution {
                    correlation: Some(correlation),
                    reason: history::Reason::RejectionThreshold(rejections),
                    approvals: [recovery.authorized_by].into(),
                    ..Attribution::system()
                },
            )?;
            policy.floor = policy.floor.max(restored.generation);
            recovery.restored = Some(restored.release);
        } else {
            action = "kraken.rollout.recovery_blocked";
        }
    }
    policy.save(tx, scope)?;
    history::record(
        tx,
        scope.0,
        Attribution {
            correlation: Some(correlation),
            ..Attribution::system()
        },
        action,
        &scope.1,
        &before,
        &policy,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gated(start_at: Timestamp) -> Policy {
        Policy {
            rollout: Some(RolloutStatus {
                plan: Rollout {
                    generation: 2,
                    start_at: Some(start_at),
                    groups: BTreeSet::new(),
                    reject_at: NonZeroU32::MIN,
                },
                rejected: BTreeSet::new(),
                recovery: Some(Recovery {
                    candidate: BlobId::digest(b"candidate"),
                    draft: None,
                    baseline: ReleaseId::generate(),
                    authorized_by: AccountId::generate(),
                    authorized_at: Some(start_at),
                    restored: None,
                }),
                stopped: false,
            }),
            ..Policy::default()
        }
    }

    #[test]
    fn a_finish_never_does_the_opposite_of_its_intent() -> Result<()> {
        use FinishEffect::{Cancel, Deliver, Withdraw};
        let start = Timestamp::now();
        let before = start
            .checked_sub(Duration::from_millis(1))
            .ok_or_else(|| invalid("time"))?;
        let policy = gated(start);
        let finish = |head, intent, now| policy.clone().finish(2, head, intent, now);

        // Published, one moment before the start.
        assert!(finish(2, Some(Withdraw), before)?.is_some());
        for intent in [None, Some(Deliver), Some(Cancel)] {
            assert!(finish(2, intent, before).is_err(), "{intent:?}");
        }
        // Published, exactly at the start.
        for intent in [None, Some(Deliver)] {
            assert!(finish(2, intent, start)?.is_none(), "{intent:?}");
        }
        for intent in [Withdraw, Cancel] {
            assert!(finish(2, Some(intent), start).is_err(), "{intent:?}");
        }
        // Not published yet. A caller without an intent still cancels.
        for intent in [None, Some(Cancel)] {
            assert!(finish(1, intent, before)?.is_none(), "{intent:?}");
        }
        assert!(finish(1, Some(Withdraw), before).is_err());
        assert!(finish(1, Some(Deliver), before).is_err());
        Ok(())
    }
}
