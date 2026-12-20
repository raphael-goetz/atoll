use std::{collections::BTreeSet, num::NonZeroU32, time::Duration};

use atoll_store::{ReadTransaction, Storage, Table, WriteTransaction};
use atoll_types::{NetworkId, Timestamp};
use serde::{Deserialize, Serialize};

use super::{Acknowledgement, Grant, Hub, Phase, grant::denied};
use crate::{
    Result,
    release::{conflict, environment},
    schema::invalid,
};

/// Gate the next committed generation. A schedule and group filter can be
/// combined. Later releases wait behind the gate until [Hub::finish_rollout].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Rollout {
    /// Must be the environment's next generation when scheduled.
    pub generation: u64,
    /// Optional earliest delivery time.
    pub start_at: Option<Timestamp>,
    /// Any matching group may receive the candidate. Empty means everyone.
    pub groups: BTreeSet<String>,
    /// Halt on this many distinct rejecting consumers.
    pub reject_at: NonZeroU32,
}

/// Current gate and rejection evidence, durable across hub restarts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RolloutStatus {
    /// Delivery policy.
    pub plan: Rollout,
    /// Consumers rejecting this exact generation, deduplicated across retries.
    pub rejected: BTreeSet<String>,
}

impl RolloutStatus {
    /// No new consumer can receive this candidate once the threshold is met.
    pub fn halted(&self) -> bool {
        self.rejected.len() >= self.plan.reject_at.get() as usize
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
}

#[derive(Default, Serialize, Deserialize)]
struct Policy {
    floor: u64,
    rollout: Option<RolloutStatus>,
}

type Scope = (NetworkId, String);
const POLICY: Table<Scope, Policy> = Table::new("kraken.distribution", 1);
const STATUS: Table<(Scope, String), ConsumerStatus> = Table::new("kraken.consumers", 1);

pub(super) struct Window {
    pub(super) desired: u64,
    pub(super) floor: u64,
    pub(super) tail: u64,
    pub(super) wake: Option<Duration>,
}

impl<S: Storage> Hub<S> {
    fn scope(&self) -> Scope {
        (self.cms.network, self.environment.clone())
    }

    fn policy(&self, tx: &impl ReadTransaction) -> atoll_store::Result<Policy> {
        Ok(tx
            .get(POLICY, &self.scope())?
            .map(|row| row.value)
            .unwrap_or_default())
    }

    fn save(&self, tx: &mut impl WriteTransaction, policy: Policy) -> atoll_store::Result<()> {
        tx.put(POLICY, &self.scope(), &policy, None)?;
        tx.append("kraken.distribution.changed", self.scope())?;
        Ok(())
    }

    /// Retire cursors strictly below this generation without deleting any
    /// releases, audit history or other outbox subscribers' events.
    pub fn compact(&self, floor: u64) -> Result<()> {
        Ok(self.cms.store.write(|tx| {
            let mut policy = self.policy(tx)?;
            let head = environment(tx, self.cms.network, &self.environment)?.generation;
            if floor < policy.floor || floor > head {
                return Err(invalid("invalid replay floor").into());
            }
            policy.floor = floor;
            self.save(tx, policy)
        })?)
    }

    /// Install a gate atomically with respect to concurrent publication.
    pub fn schedule(&self, plan: Rollout) -> Result<()> {
        Ok(self.cms.store.write(|tx| {
            let mut policy = self.policy(tx)?;
            let head = environment(tx, self.cms.network, &self.environment)?.generation;
            if policy.rollout.is_some() || head.checked_add(1) != Some(plan.generation) {
                return Err(conflict("schedule an ungated next generation").into());
            }
            policy.rollout = Some(RolloutStatus {
                plan,
                rejected: BTreeSet::new(),
            });
            self.save(tx, policy)
        })?)
    }

    /// Inspect the current gate.
    pub fn rollout(&self) -> Result<Option<RolloutStatus>> {
        Ok(self.cms.store.read(|tx| Ok(self.policy(tx)?.rollout))?)
    }

    /// Expand a successful canary. A halted candidate can only be cleared
    /// after a superseding release, forcing a fresh snapshot past the failure.
    pub fn finish_rollout(&self, generation: u64) -> Result<()> {
        Ok(self.cms.store.write(|tx| {
            let mut policy = self.policy(tx)?;
            let gate = policy
                .rollout
                .take()
                .filter(|r| r.plan.generation == generation)
                .ok_or_else(|| conflict("rollout changed"))?;
            let head = environment(tx, self.cms.network, &self.environment)?.generation;
            if gate.halted() {
                if head <= generation {
                    return Err(conflict("supersede the halted release before resuming").into());
                }
                policy.floor = policy.floor.max(generation + 1);
            }
            self.save(tx, policy)
        })?)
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

    fn window_in(&self, tx: &impl ReadTransaction, grant: &Grant) -> atoll_store::Result<Window> {
        let policy = self.policy(tx)?;
        let head = environment(tx, self.cms.network, &self.environment)?.generation;
        let mut desired = head;
        let mut wake = None;
        if let Some(gate) = policy.rollout
            && head >= gate.plan.generation
        {
            let plan = &gate.plan;
            wake = plan
                .start_at
                .and_then(|t| t.duration_since(Timestamp::now()))
                .filter(|d| !d.is_zero());
            let eligible = plan.groups.is_empty() || !plan.groups.is_disjoint(&grant.groups);
            // After a halt, never issue this generation to an untouched consumer.
            let assigned = gate.halted()
                && tx
                    .get(STATUS, &(self.scope(), grant.consumer.clone()))?
                    .is_some_and(|s| s.value.desired >= plan.generation);
            desired = if eligible && wake.is_none() && (!gate.halted() || assigned) {
                plan.generation
            } else {
                plan.generation - 1
            };
        }
        Ok(Window {
            desired,
            floor: policy.floor.min(desired),
            tail: tx.outbox_tail()?,
            wake,
        })
    }

    pub(super) fn window(&self, grant: &Grant) -> Result<Window> {
        grant.check()?;
        Ok(self.cms.store.read(|tx| self.window_in(tx, grant))?)
    }

    // Repeat the eligibility check under the writer so a racing rejection
    // cannot admit another canary after the threshold has been reached.
    pub(super) fn assign(&self, grant: &Grant, generation: u64) -> Result<()> {
        let key = (self.scope(), grant.consumer.clone());
        self.cms.store.write(|tx| {
            grant.check()?;
            if self.window_in(tx, grant)?.desired < generation {
                return Err(denied().into());
            }
            let mut status = tx.get(STATUS, &key)?.map(|s| s.value).unwrap_or_default();
            status.desired = status.desired.max(generation);
            tx.put(STATUS, &key, &status, None)?;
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
        self.cms.store.write(|tx| {
            grant.check()?;
            let key = (self.scope(), grant.consumer.clone());
            let mut status = tx.get(STATUS, &key)?.ok_or_else(denied)?.value;
            if ack.generation > status.desired {
                return Err(denied().into());
            }
            let slot = match ack.phase {
                Phase::Downloaded => &mut status.downloaded,
                Phase::Staged => &mut status.staged,
                Phase::Activated => &mut status.active,
                Phase::Rejected(_) => {
                    let mut policy = self.policy(tx)?;
                    if let Some(gate) = &mut policy.rollout
                        && gate.plan.generation == ack.generation
                        && gate.rejected.insert(ack.consumer.clone())
                    {
                        self.save(tx, policy)?;
                    }
                    &mut status.rejected
                }
            };
            if slot.as_ref().is_none_or(|old| {
                old.generation < ack.generation
                    || (old.generation == ack.generation && old.at < ack.at)
            }) {
                *slot = Some(ack);
                tx.put(STATUS, &key, &status, None)?;
            }
            Ok(())
        })?;
        Ok(())
    }
}
