//! A gate ends by itself when nobody decides about it. An environment without
//! consumers can neither confirm nor reject a release, and a forgotten canary
//! must not hold back every later publication. Without a decision a release
//! reaches everyone only if a consumer runs it and none rejected it. In every
//! other case the baseline is published again.

use std::{collections::BTreeMap, sync::OnceLock, time::Duration};

use atoll_store::{ReadTransaction, Storage, WriteTransaction};
use atoll_types::{NetworkId, OperationId, ReleaseId, Timestamp};
use serde::{Deserialize, Serialize};

use super::rollout::{CONSUMERS, POLICY, Policy, STATUS, Scope};
use crate::{
    DraftStatus, Kraken, ReleaseManifest, Result,
    draft::DRAFTS,
    history::{self, Attribution},
    publish,
    release::{AUDIT, GENERATIONS, conflict, environment, release},
    restore,
    schema::invalid,
};

/// Time for a first consumer to connect after publication.
pub const NO_CONSUMER_GRACE: Duration = Duration::from_secs(30);
/// Time for consumers to try a published candidate or staff to decide.
pub const DECISION_TIME: Duration = Duration::from_secs(30 * 60);
/// Time to publish the candidate that a gate was scheduled for.
pub const PUBLICATION_TIME: Duration = Duration::from_secs(24 * 60 * 60);

// Only to display when a gate ends. Decisions use a clock that cannot jump.
static STARTED: OnceLock<Timestamp> = OnceLock::new();

/// Why a gate ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettleReason {
    /// At least one consumer of the canary runs the release and none rejected
    /// it in the decision time. It is delivered to every consumer.
    Accepted,
    /// Consumers rejected the release, but fewer than the threshold. The
    /// baseline is published again.
    Rejected,
    /// No consumer of the canary activated the release in the decision time.
    /// The baseline is published again.
    NotTried,
    /// No server or proxy has ever followed this environment, so nobody tried
    /// the release. The baseline is published again.
    NoConsumer,
    /// The approved candidate was not published in time. The environment is
    /// open for others. The draft itself needs a new gate or an explicit
    /// decision to publish without one.
    NotPublished,
    /// A person cancelled the published release before its start time. The
    /// baseline is published again.
    Cancelled,
}

/// Evidence of a gate that ended without widening or halting by a decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Settled {
    /// Gated generation.
    pub generation: u64,
    /// Cause.
    pub reason: SettleReason,
    /// When the gate ended.
    pub at: Timestamp,
    /// The new content release with the baseline. Absent if the release was
    /// delivered or never published, or if the stored baseline is damaged. In
    /// that last case the gate stays halted and accepts a replacement.
    #[serde(default)]
    pub restored: Option<ReleaseId>,
}

fn alone(tx: &impl ReadTransaction, scope: &Scope) -> atoll_store::Result<bool> {
    Ok(tx
        .get(CONSUMERS, scope)?
        .is_none_or(|row| row.value.is_empty()))
}

/// What the evidence so far means for the published release of the open gate.
fn outcome(
    tx: &impl ReadTransaction,
    scope: &Scope,
    policy: &Policy,
) -> atoll_store::Result<Option<SettleReason>> {
    let Some(gate) = policy.open() else {
        return Ok(None);
    };
    if !gate.rejected.is_empty() {
        return Ok(Some(SettleReason::Rejected));
    }
    let consumers = tx
        .get(CONSUMERS, scope)?
        .map(|row| row.value)
        .unwrap_or_default();
    if consumers.is_empty() {
        return Ok(Some(SettleReason::NoConsumer));
    }
    // Only an eligible consumer can be assigned the gated generation, and an
    // acknowledgement above the assignment is refused.
    for consumer in consumers {
        let active = tx
            .get(STATUS, &(scope.clone(), consumer))?
            .and_then(|row| row.value.active);
        if active.is_some_and(|ack| ack.generation == gate.plan.generation) {
            return Ok(Some(SettleReason::Accepted));
        }
    }
    Ok(Some(SettleReason::NotTried))
}

/// When the open gate ends without a decision, and how as things stand. Halted
/// and recovered gates never block a publication and keep their evidence.
pub(crate) fn deadline(
    tx: &impl ReadTransaction,
    scope: &Scope,
    policy: &Policy,
) -> atoll_store::Result<Option<(Timestamp, SettleReason)>> {
    let Some(gate) = policy.open() else {
        return Ok(None);
    };
    let plan = &gate.plan;
    let (from, wait, reason) = if environment(tx, scope.0, &scope.1)?.generation < plan.generation {
        // The controller dates a gate from before this date was recorded.
        let Some(from) = gate.recovery.as_ref().and_then(|r| r.authorized_at) else {
            return Ok(None);
        };
        (from, PUBLICATION_TIME, SettleReason::NotPublished)
    } else {
        let key = (scope.0, scope.1.clone(), plan.generation);
        let Some(row) = tx.get(GENERATIONS, &key)? else {
            return Ok(None);
        };
        let (Some(audit), Some(reason)) = (
            tx.get(AUDIT, &(scope.0, row.value))?,
            outcome(tx, scope, policy)?,
        ) else {
            return Ok(None);
        };
        let from = STARTED
            .get()
            .map_or(audit.value.at, |start| audit.value.at.max(*start));
        // A scheduled start defers delivery only after publication.
        let from = plan.start_at.map_or(from, |start| start.max(from));
        (from, wait(alone(tx, scope)?), reason)
    };
    Ok(from.checked_add(wait).map(|at| (at, reason)))
}

fn wait(alone: bool) -> Duration {
    if alone {
        NO_CONSUMER_GRACE
    } else {
        DECISION_TIME
    }
}

/// Turn a gate whose candidate was not published in time into a lasting guard
/// of only this draft, whatever candidate it submits next. The caller saves the policy.
pub(crate) fn expire(
    tx: &impl ReadTransaction,
    scope: &Scope,
    policy: &mut Policy,
    now: Timestamp,
) -> atoll_store::Result<Option<Settled>> {
    let Some((_, SettleReason::NotPublished)) =
        deadline(tx, scope, policy)?.filter(|(at, _)| *at <= now)
    else {
        return Ok(None);
    };
    let Some(gate) = policy.rollout.take() else {
        return Ok(None);
    };
    if let Some(recovery) = &gate.recovery {
        let draft = match recovery.draft {
            Some(draft) => Some(draft),
            // A gate from before drafts were recorded. Retention may have
            // collected its candidate, and then nothing is left to guard.
            None => tx
                .get(publish::CANDIDATES, &(scope.0, recovery.candidate))?
                .map(|row| row.value.draft),
        };
        if let Some(draft) = draft {
            // A draft that was discarded under its open gate needs no guard.
            let open = tx
                .get(DRAFTS, &(scope.0, draft))?
                .is_some_and(|row| row.value.status != DraftStatus::Discarded);
            if open {
                policy.expired.insert(draft);
            }
        }
    }
    let settled = Settled {
        generation: gate.plan.generation,
        reason: SettleReason::NotPublished,
        at: now,
        restored: None,
    };
    policy.settled = Some(settled);
    Ok(Some(settled))
}

pub(crate) fn save(
    tx: &mut impl WriteTransaction,
    scope: &Scope,
    before: &Policy,
    after: &Policy,
) -> atoll_store::Result<()> {
    after.save(tx, scope)?;
    history::record(
        tx,
        scope.0,
        Attribution::system(),
        "kraken.rollout.settle",
        &scope.1,
        before,
        after,
    )
}

/// Publish the verified baseline of the gated head again and remove the gate.
/// The caller saves the policy.
pub(crate) fn revert(
    tx: &mut impl WriteTransaction,
    scope: &Scope,
    policy: &mut Policy,
    base: &ReleaseManifest,
    (reason, now): (SettleReason, Timestamp),
    mut who: Attribution,
) -> Result<()> {
    let gate = policy
        .open()
        .ok_or_else(|| conflict("rollout changed"))?
        .clone();
    let recovery = gate
        .recovery
        .filter(|recovery| recovery.baseline == base.release)
        .ok_or_else(|| conflict("rollout changed"))?;
    let env = environment(tx, scope.0, &scope.1)?;
    let head = env
        .active
        .filter(|_| env.generation == gate.plan.generation)
        .ok_or_else(|| conflict("rollout generation changed"))?;
    let withdrawn = release(tx, scope.0, head)?;
    // A person who cancels takes this decision. In every other case it was
    // authorized with the gate.
    let responsible = match (reason, &who.actor) {
        (SettleReason::Cancelled, history::Subject::Account(account)) => *account,
        (SettleReason::Cancelled, _) => {
            return Err(invalid("only an account can cancel a published release"));
        }
        _ => {
            who.approvals.insert(recovery.authorized_by);
            recovery.authorized_by
        }
    };
    let rejections = (reason == SettleReason::Rejected).then_some(gate.rejected.len());
    let restored = restore::automatic(tx, scope.0, &withdrawn, base, responsible, rejections, who)?;
    // Never replay the withdrawn generation to anyone.
    policy.floor = policy.floor.max(restored.generation);
    policy.rollout = None;
    policy.settled = Some(Settled {
        generation: gate.plan.generation,
        reason,
        at: now,
        restored: Some(restored.release),
    });
    Ok(())
}

/// Network, environment and end of one gate, or why it could not end yet.
pub type Ended = (NetworkId, String, Result<Settled>);

/// Ends gates that nobody decided about. Exactly one owner in the host calls
/// [`Self::pass`] regularly. The decision time runs on the monotonic uptime of
/// this owner, so neither a stopped host nor a clock change can end a gate.
#[derive(Default)]
pub struct Controller {
    // First sight of each published gate that may deliver.
    seen: BTreeMap<Scope, (u64, Duration)>,
}

struct Open {
    scope: Scope,
    generation: u64,
    published: bool,
    dated: bool,
    due: bool,
    waiting: bool,
    alone: bool,
}

impl Controller {
    /// Start counting. Gates published earlier get the full time again.
    pub fn new() -> Self {
        STARTED.get_or_init(Timestamp::now);
        Self::default()
    }

    /// Check every open gate. `uptime` is the monotonic time since the start
    /// of this controller. A failure in one environment leaves its gate for
    /// the next pass and does not affect the others.
    pub fn pass<S: Storage>(
        &mut self,
        store: &S,
        uptime: Duration,
        now: Timestamp,
    ) -> Result<Vec<Ended>> {
        let open = store.read(|tx| {
            let mut open = Vec::new();
            for (scope, row) in tx.scan(POLICY)? {
                let policy = row.value;
                let Some(gate) = policy.open() else {
                    continue;
                };
                let head = environment(tx, scope.0, &scope.1)?.generation;
                open.push(Open {
                    generation: gate.plan.generation,
                    published: head >= gate.plan.generation,
                    dated: gate
                        .recovery
                        .as_ref()
                        .is_some_and(|recovery| recovery.authorized_at.is_some()),
                    due: deadline(tx, &scope, &policy)?.is_some_and(|(at, _)| at <= now),
                    waiting: gate.plan.start_at.is_some_and(|at| at > now),
                    alone: alone(tx, &scope)?,
                    scope,
                });
            }
            Ok(open)
        })?;
        self.seen.retain(|scope, (generation, _)| {
            open.iter().any(|gate| {
                gate.published
                    && !gate.waiting
                    && gate.scope == *scope
                    && gate.generation == *generation
            })
        });
        let mut settled = Vec::new();
        for gate in open {
            let result = if gate.published {
                if gate.waiting {
                    continue;
                }
                let (_, since) = *self
                    .seen
                    .entry(gate.scope.clone())
                    .or_insert((gate.generation, uptime));
                if uptime.saturating_sub(since) < wait(gate.alone) {
                    continue;
                }
                end(store, &gate, now)
            } else if !gate.dated {
                date(store, &gate.scope, now).map(|()| None)
            } else if gate.due {
                lapse(store, &gate.scope, now)
            } else {
                continue;
            };
            if let Some(result) = result.transpose() {
                settled.push((gate.scope.0, gate.scope.1, result));
            }
        }
        Ok(settled)
    }
}

// A gate from before the decision date was recorded counts from now on.
fn date<S: Storage>(store: &S, scope: &Scope, now: Timestamp) -> Result<()> {
    Ok(store.write(|tx| {
        let before = Policy::load(tx, scope)?;
        let mut policy = before.clone();
        if let Some(recovery) = policy.rollout.as_mut().and_then(|g| g.recovery.as_mut())
            && recovery.authorized_at.is_none()
        {
            recovery.authorized_at = Some(now);
            save(tx, scope, &before, &policy)?;
        }
        Ok(())
    })?)
}

fn lapse<S: Storage>(store: &S, scope: &Scope, now: Timestamp) -> Result<Option<Settled>> {
    Ok(store.write(|tx| {
        let before = Policy::load(tx, scope)?;
        let mut policy = before.clone();
        let settled = expire(tx, scope, &mut policy, now)?;
        if settled.is_some() {
            save(tx, scope, &before, &policy)?;
        }
        Ok(settled)
    })?)
}

fn end<S: Storage>(store: &S, gate: &Open, now: Timestamp) -> Result<Option<Settled>> {
    let scope = &gate.scope;
    let cms = Kraken::new(store.clone(), scope.0);
    // Hash the baseline outside the writer.
    let base = store.read(|tx| {
        let policy = Policy::load(tx, scope)?;
        match policy.open().and_then(|gate| gate.recovery.as_ref()) {
            Some(recovery) => Ok(Some(release(tx, scope.0, recovery.baseline)?)),
            None => Ok(None),
        }
    })?;
    let Some(base) = base else {
        return Ok(None);
    };
    let verified = cms.verify(&base).is_ok();
    Ok(store.write(|tx| {
        let before = Policy::load(tx, scope)?;
        let mut policy = before.clone();
        // A person, a rejection or a first consumer can have been faster.
        if policy
            .open()
            .is_none_or(|open| open.plan.generation != gate.generation)
            || alone(tx, scope)? != gate.alone
        {
            return Ok(None);
        }
        let Some(reason) = outcome(tx, scope, &policy)? else {
            return Ok(None);
        };
        if reason == SettleReason::Accepted {
            policy.rollout = None;
        } else if verified {
            let mut who = Attribution::system();
            who.correlation = Some(OperationId::generate());
            revert(tx, scope, &mut policy, &base, (reason, now), who)?;
        } else {
            let open = policy
                .rollout
                .as_mut()
                .ok_or_else(|| invalid("missing rollout"))?;
            open.stopped = true;
        }
        let settled = policy
            .settled
            .filter(|last| last.restored.is_some() && last.generation == gate.generation)
            .unwrap_or(Settled {
                generation: gate.generation,
                reason,
                at: now,
                restored: None,
            });
        policy.settled = Some(settled);
        save(tx, scope, &before, &policy)?;
        Ok(Some(settled))
    })?)
}
