//! A gate ends by itself when nobody decides about it. An environment without
//! consumers can neither confirm nor reject a release, and a forgotten canary
//! must not hold back every later publication.

use std::time::Duration;

use atoll_store::{ReadTransaction, Storage, WriteTransaction};
use atoll_types::{NetworkId, Timestamp};
use serde::{Deserialize, Serialize};

use super::rollout::{CONSUMERS, POLICY, Policy, Scope};
use crate::{
    Result,
    history::{self, Attribution},
    release::{AUDIT, GENERATIONS, environment},
};

/// Time for a first consumer to connect after publication.
pub const NO_CONSUMER_GRACE: Duration = Duration::from_secs(30);
/// Time for consumers to reject a published candidate or staff to decide.
pub const DECISION_TIME: Duration = Duration::from_secs(30 * 60);
/// Time to publish the candidate that a gate was scheduled for.
pub const PUBLICATION_TIME: Duration = Duration::from_secs(24 * 60 * 60);

/// Why a gate ended without a staff decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettleReason {
    /// No server or proxy has ever followed this environment.
    NoConsumer,
    /// Too few consumers rejected the release in the decision time. It is
    /// delivered to every consumer.
    TimedOut,
    /// The approved candidate was not published in time. The gate is gone and
    /// nothing was delivered.
    NotPublished,
}

/// Evidence of a gate that ended by itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Settled {
    /// Gated generation.
    pub generation: u64,
    /// Cause.
    pub reason: SettleReason,
    /// When the controller or the next publication removed the gate.
    pub at: Timestamp,
}

/// When the open gate ends without a decision. Halted and recovered gates
/// never block a publication and keep their evidence.
pub(crate) fn deadline(
    tx: &impl ReadTransaction,
    scope: &Scope,
    policy: &Policy,
) -> atoll_store::Result<Option<(Timestamp, SettleReason)>> {
    let Some(gate) = policy.rollout.as_ref().filter(|gate| !gate.halted()) else {
        return Ok(None);
    };
    let plan = &gate.plan;
    let (from, wait, reason) = if environment(tx, scope.0, &scope.1)?.generation < plan.generation {
        let Some(recovery) = &gate.recovery else {
            return Ok(None);
        };
        // Gates from before the decision date was recorded end at once.
        let from = recovery.authorized_at.unwrap_or(plan_epoch()?);
        (from, PUBLICATION_TIME, SettleReason::NotPublished)
    } else {
        let key = (scope.0, scope.1.clone(), plan.generation);
        let published = match tx.get(GENERATIONS, &key)? {
            Some(row) => tx
                .get(AUDIT, &(scope.0, row.value))?
                .map(|row| row.value.at),
            None => None,
        };
        let alone = tx
            .get(CONSUMERS, scope)?
            .is_none_or(|row| row.value.is_empty());
        let (wait, reason) = if alone {
            (NO_CONSUMER_GRACE, SettleReason::NoConsumer)
        } else {
            (DECISION_TIME, SettleReason::TimedOut)
        };
        (published.unwrap_or(plan_epoch()?), wait, reason)
    };
    let from = plan.start_at.map_or(from, |start| start.max(from));
    Ok(from.checked_add(wait).map(|at| (at, reason)))
}

fn plan_epoch() -> atoll_store::Result<Timestamp> {
    Ok("1970-01-01T00:00:00Z"
        .parse()
        .map_err(|_| crate::schema::invalid("invalid epoch"))?)
}

/// Remove an expired gate in the caller's transaction.
pub(crate) fn settle(
    tx: &mut impl WriteTransaction,
    scope: &Scope,
    policy: &mut Policy,
    now: Timestamp,
) -> atoll_store::Result<Option<Settled>> {
    let Some((_, reason)) = deadline(tx, scope, policy)?.filter(|(at, _)| *at <= now) else {
        return Ok(None);
    };
    let before = policy.clone();
    let Some(gate) = policy.rollout.take() else {
        return Ok(None);
    };
    let settled = Settled {
        generation: gate.plan.generation,
        reason,
        at: now,
    };
    policy.settled = Some(settled);
    policy.save(tx, scope)?;
    history::record(
        tx,
        scope.0,
        Attribution::system(),
        "kraken.rollout.settle",
        &scope.1,
        &before,
        policy,
    )?;
    Ok(Some(settled))
}

/// End every expired gate in the store. The host calls this regularly. A
/// publication checks its own environment as well.
pub fn settle_rollouts<S: Storage>(
    store: &S,
    now: Timestamp,
) -> Result<Vec<(NetworkId, String, Settled)>> {
    let due = store.read(|tx| {
        let mut due = Vec::new();
        for (scope, row) in tx.scan(POLICY)? {
            if deadline(tx, &scope, &row.value)?.is_some_and(|(at, _)| at <= now) {
                due.push(scope);
            }
        }
        Ok(due)
    })?;
    let mut settled = Vec::new();
    for scope in due {
        let result = store.write(|tx| {
            let mut policy = Policy::load(tx, &scope)?;
            settle(tx, &scope, &mut policy, now)
        })?;
        if let Some(result) = result {
            settled.push((scope.0, scope.1, result));
        }
    }
    Ok(settled)
}
